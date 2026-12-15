//! Layer 2 (`iced_test::Simulator` real widget-tree clicks, typing, and keyboard shortcuts)
//! property-based tests for Search & Replace, Emacs smart-case, editable replacement previews,
//! focus isolation, and session ignores.
//!
//! Layer 1 stateful model checking for Search & Replace is consolidated inside the unified
//! `ReferenceUiModel` suite (`tests/ui_stateful_pbt/`), where Search runs alongside tabs,
//! split panes, block edits, bibliography reconciliation, spellcheck, and cold relaunch.

use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::FolioApp;
use folio_ui::app::{FolioBootConfig, LeftDrawer, Message, SearchPanelMode};
use iced::{Event, Rectangle, Settings as IcedSettings, Size, keyboard};
use iced_test::Simulator;
use proptest::prelude::*;
use std::fs;
use std::sync::{Arc, Once, OnceLock};
use tempfile::tempdir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: executed once before any `iced_test::Simulator` initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

#[derive(Clone, Copy)]
struct SearchPreset {
    pattern: &'static str,
    replacement: &'static str,
}

const SEARCH_PRESETS: &[SearchPreset] = &[
    SearchPreset {
        pattern: r"\bpart\b",
        replacement: "piece",
    },
    SearchPreset {
        pattern: r"\bPart\b",
        replacement: "piece",
    },
    SearchPreset {
        pattern: r"(\d+)-([a-z]+)",
        replacement: "$2(#$1)",
    },
    SearchPreset {
        pattern: "a.b",
        replacement: "$1-ok",
    },
    SearchPreset {
        pattern: "[unclosed",
        replacement: "broken",
    },
];

const PREVIEW_OVERRIDES: &[&str] = &["CustomOne", "edited_span", ""];

const DOC_A_MD: &str = "\
# Part One

Part links each part while PART holds a.b and 12-alpha.

Another part mentions 34-BETA near a.b.";

const DOC_B_MD: &str = "\
# Second Study

Part two checks part and 56-gamma without noise.";

fn boot_two_doc_app() -> (FolioApp, tempfile::TempDir) {
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("doc_a.md");
    let path_b = dir.path().join("doc_b.md");
    fs::write(&path_a, DOC_A_MD).expect("write doc_a");
    fs::write(&path_b, DOC_B_MD).expect("write doc_b");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path_a, path_b],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let root = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(root, 0));
    (app, dir)
}

// =========================================================================
// Layer 2: Pure-UI `iced_test::Simulator` Widget-Tree Clicks, Typing & Shortcuts
// =========================================================================
// Every transition below drives ONLY real `Simulator` pointer clicks, drags,
// keyboard shortcuts, and `typewrite` events (zero direct `app.update` shortcuts).

#[derive(Debug, Clone)]
enum SearchViewOp {
    ClickSearchTab,
    ShortcutOpenSearch { replace: bool },
    ClickEditorAndType(usize),
    TypeQueryPreset(usize),
    TypeReplacePreset(usize),
    ClickMode(SearchPanelMode),
    ClickToggleRegex,
    ClickToggleCase,
    StepViaF3 { forward: bool },
    ClickStepButton { forward: bool },
    TypePreviewOverride(usize),
    ClickResetPreviewIfVisible,
    ClickIgnoreIfVisible,
    ClickClearIgnoredIfVisible,
    ClickReplaceIfVisible,
    ClickReplaceAllIfVisible,
    SwitchToSpellingTab,
    SwitchToOutlineTab,
}

const EDITOR_SNIPPETS: &[&str] = &[" part", " note", " 99-zeta"];

fn arb_search_view_op() -> impl Strategy<Value = SearchViewOp> {
    prop_oneof![
        1 => Just(SearchViewOp::ClickSearchTab),
        1 => any::<bool>().prop_map(|replace| SearchViewOp::ShortcutOpenSearch { replace }),
        2 => (0usize..EDITOR_SNIPPETS.len()).prop_map(SearchViewOp::ClickEditorAndType),
        3 => (0usize..SEARCH_PRESETS.len()).prop_map(SearchViewOp::TypeQueryPreset),
        2 => (0usize..SEARCH_PRESETS.len()).prop_map(SearchViewOp::TypeReplacePreset),
        2 => prop_oneof![Just(SearchPanelMode::Find), Just(SearchPanelMode::Replace)]
            .prop_map(SearchViewOp::ClickMode),
        1 => Just(SearchViewOp::ClickToggleRegex),
        1 => Just(SearchViewOp::ClickToggleCase),
        1 => any::<bool>().prop_map(|forward| SearchViewOp::StepViaF3 { forward }),
        1 => any::<bool>().prop_map(|forward| SearchViewOp::ClickStepButton { forward }),
        2 => (0usize..PREVIEW_OVERRIDES.len()).prop_map(SearchViewOp::TypePreviewOverride),
        1 => Just(SearchViewOp::ClickResetPreviewIfVisible),
        2 => Just(SearchViewOp::ClickIgnoreIfVisible),
        1 => Just(SearchViewOp::ClickClearIgnoredIfVisible),
        2 => Just(SearchViewOp::ClickReplaceIfVisible),
        1 => Just(SearchViewOp::ClickReplaceAllIfVisible),
        1 => Just(SearchViewOp::SwitchToSpellingTab),
        1 => Just(SearchViewOp::SwitchToOutlineTab),
    ]
}

fn drain_sim_messages(app: &mut FolioApp, msgs: Vec<Message>) {
    for m in msgs {
        let _ = app.update(m);
    }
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

/// Dispatches a real keyboard press + release (with matching modifier transitions) directly
/// through `FolioApp::view()` (`GlobalShortcutLayer` + child widgets).
fn send_key_event(app: &mut FolioApp, ev: Event) {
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
    drain_sim_messages(app, msgs);
}

/// Clicks the `text_input` identified by `id_str`, selects all via `Ctrl+A`, deletes via
/// `Backspace`, and types `text` via real `Simulator::typewrite` keyboard events.
fn replace_input_via_ui(app: &mut FolioApp, id_str: &'static str, text: &str) {
    // Frame 1: click input (focuses input + DocumentWidget blurs itself on outside click).
    let click_msgs = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(id_str))
            .unwrap_or_else(|e| panic!("click input {id_str:?} failed: {e:?}"));
        sim.into_messages().collect::<Vec<_>>()
    };
    drain_sim_messages(app, click_msgs);

    // Frame 2: click + select-all + Backspace + typewrite real text.
    let edit_msgs = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(id_str))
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
    drain_sim_messages(app, edit_msgs);
}

fn click_focused_editor_and_type(app: &mut FolioApp, step: usize, snippet: &str) {
    let pane_id = app.inspect_ui_state().focused_pane.0;
    let canvas_id = format!("workspace-pane-canvas-{pane_id}");
    // Frame 1: click a distinct point inside the focused editor canvas (avoiding artificial
    // <500 ms same-pixel triple-click detection across consecutive fast proptest steps).
    let focus_msgs = {
        let mut sim = build_sim(app);
        let bounds = sim
            .find(iced_test::selector::id(canvas_id.clone()))
            .unwrap_or_else(|e| panic!("find editor canvas {canvas_id:?} failed: {e:?}"))
            .bounds();
        let pad_x = 16.0_f32.min(bounds.width * 0.25).max(1.0);
        let pad_y = 16.0_f32.min(bounds.height * 0.25).max(1.0);
        let span_x = (bounds.width - pad_x * 2.0).clamp(1.0, 240.0) as usize;
        let span_y = (bounds.height - pad_y * 2.0).clamp(1.0, 160.0) as usize;
        let x = bounds.x + pad_x + ((step * 37) % span_x) as f32;
        let y = bounds.y + pad_y + ((step * 29) % span_y) as f32;
        sim.point_at(iced::Point::new(x, y));
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    drain_sim_messages(app, focus_msgs);

    // Frame 2: type real characters into the focused editor canvas.
    let type_msgs = {
        let mut sim = build_sim(app);
        sim.typewrite(snippet);
        sim.into_messages().collect::<Vec<_>>()
    };
    drain_sim_messages(app, type_msgs);
}

fn build_sim<'a>(app: &'a FolioApp) -> Simulator<'a, Message> {
    ensure_cpu_simulator_backend();
    Simulator::with_size(
        IcedSettings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    )
}

fn click_id(app: &mut FolioApp, id_str: &'static str) -> Result<Rectangle, String> {
    let (bounds, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(iced_test::selector::id(id_str))
            .map_err(|e| format!("id {id_str:?} missing: {e:?}"))?;
        let bounds = target.bounds();
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, sim.into_messages().collect::<Vec<_>>())
    };
    assert!(
        !msgs.is_empty(),
        "clicking {id_str:?} emitted zero Messages"
    );
    drain_sim_messages(app, msgs);
    Ok(bounds)
}

fn execute_search_view_op(app: &mut FolioApp, step: usize, op: &SearchViewOp) {
    let snap = app.inspect_ui_state();
    let search_open = snap.panels.outline_open && snap.left_drawer_tab == LeftDrawer::Search;
    match op {
        SearchViewOp::ClickSearchTab => {
            if !snap.panels.outline_open {
                click_id(app, "titlebar-toggle-outline").expect("open left sidebar");
            }
            click_id(app, "inspector-tab-search").expect("click Search tab");
        }
        SearchViewOp::ShortcutOpenSearch { replace } => {
            let ev = if *replace {
                key_press_char("h", keyboard::Modifiers::CTRL)
            } else {
                key_press_char("f", keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT)
            };
            send_key_event(app, ev);
        }
        SearchViewOp::ClickEditorAndType(slot) => {
            let query_before = app.search.query.clone();
            let repl_before = app.search.replacement.clone();
            let blocks_before = app.inspect_ui_state().active_doc_blocks;
            click_focused_editor_and_type(app, step, EDITOR_SNIPPETS[*slot]);
            assert_eq!(
                app.search.query, query_before,
                "step {step} ({op:?}): typing in editor mutated search query"
            );
            assert_eq!(
                app.search.replacement, repl_before,
                "step {step} ({op:?}): typing in editor mutated search replacement"
            );
            assert_ne!(
                app.inspect_ui_state().active_doc_blocks,
                blocks_before,
                "step {step} ({op:?}): typing in focused editor canvas failed to update document"
            );
        }
        SearchViewOp::TypeQueryPreset(idx) if search_open => {
            let preset = SEARCH_PRESETS[*idx];
            let blocks_before = app.inspect_ui_state().active_doc_blocks;
            replace_input_via_ui(app, "search-query-input", preset.pattern);
            assert_eq!(
                app.search.query, preset.pattern,
                "step {step} ({op:?}): real UI typing in search-query-input diverged"
            );
            assert_eq!(
                app.inspect_ui_state().active_doc_blocks,
                blocks_before,
                "step {step} ({op:?}): typing in search-query-input leaked into DocumentBuffer"
            );
        }
        SearchViewOp::TypeReplacePreset(idx)
            if search_open && app.search.mode == SearchPanelMode::Replace =>
        {
            let preset = SEARCH_PRESETS[*idx];
            let blocks_before = app.inspect_ui_state().active_doc_blocks;
            replace_input_via_ui(app, "search-replace-input", preset.replacement);
            assert_eq!(
                app.search.replacement, preset.replacement,
                "step {step} ({op:?}): real UI typing in search-replace-input diverged"
            );
            assert_eq!(
                app.inspect_ui_state().active_doc_blocks,
                blocks_before,
                "step {step} ({op:?}): typing in search-replace-input leaked into DocumentBuffer"
            );
        }
        SearchViewOp::TypePreviewOverride(slot)
            if search_open
                && app.search.mode == SearchPanelMode::Replace
                && !app.search.matches.is_empty() =>
        {
            let expected = PREVIEW_OVERRIDES[*slot];
            let blocks_before = app.inspect_ui_state().active_doc_blocks;
            replace_input_via_ui(app, "search-preview-input", expected);
            assert_eq!(
                app.search.preview_override, expected,
                "step {step} ({op:?}): real UI typing in search-preview-input diverged"
            );
            assert_eq!(
                app.inspect_ui_state().active_doc_blocks,
                blocks_before,
                "step {step} ({op:?}): typing in search-preview-input leaked into DocumentBuffer"
            );
        }
        _ => execute_search_view_button_op(app, search_open, op),
    }
}

fn execute_search_view_button_op(app: &mut FolioApp, search_open: bool, op: &SearchViewOp) {
    match op {
        SearchViewOp::ClickMode(mode) if search_open => {
            let id = match mode {
                SearchPanelMode::Find => "search-mode-find",
                SearchPanelMode::Replace => "search-mode-replace",
            };
            click_id(app, id).expect("click search mode");
        }
        SearchViewOp::ClickToggleRegex if search_open => {
            click_id(app, "search-toggle-regex").expect("click regex toggle");
        }
        SearchViewOp::ClickToggleCase if search_open => {
            click_id(app, "search-toggle-case").expect("click case toggle");
        }
        SearchViewOp::StepViaF3 { forward } if search_open => {
            let mods = if *forward {
                keyboard::Modifiers::empty()
            } else {
                keyboard::Modifiers::SHIFT
            };
            send_key_event(app, key_press_named(keyboard::key::Named::F3, mods));
        }
        SearchViewOp::ClickStepButton { forward }
            if search_open && !app.search.matches.is_empty() =>
        {
            let id = if *forward {
                "match-step-next"
            } else {
                "match-step-prev"
            };
            click_id(app, id).expect("click match stepper");
        }
        SearchViewOp::ClickResetPreviewIfVisible
            if search_open
                && app.search.mode == SearchPanelMode::Replace
                && app
                    .search
                    .focused_match()
                    .is_some_and(|m| app.search.preview_override != m.expanded_replacement) =>
        {
            click_id(app, "search-preview-reset").expect("click Reset preview");
        }
        SearchViewOp::ClickIgnoreIfVisible
            if search_open
                && app.search.mode == SearchPanelMode::Replace
                && !app.search.matches.is_empty() =>
        {
            click_id(app, "search-ignore-focused").expect("click Ignore");
        }
        SearchViewOp::ClickClearIgnoredIfVisible
            if search_open
                && app
                    .search
                    .ignored_count_for(app.inspect_ui_state().active_doc_id)
                    > 0 =>
        {
            click_id(app, "search-clear-ignored").expect("click Clear ignored");
        }
        SearchViewOp::ClickReplaceIfVisible
            if search_open
                && app.search.mode == SearchPanelMode::Replace
                && !app.search.matches.is_empty() =>
        {
            click_id(app, "search-card-replace").expect("click Replace");
        }
        SearchViewOp::ClickReplaceAllIfVisible
            if search_open && app.search.mode == SearchPanelMode::Replace =>
        {
            click_id(app, "search-replace-all").expect("click Replace All");
        }
        SearchViewOp::SwitchToSpellingTab => {
            if !app.inspect_ui_state().panels.outline_open {
                click_id(app, "titlebar-toggle-outline").expect("open left sidebar");
            }
            click_id(app, "inspector-tab-spelling").expect("click Spelling tab");
        }
        SearchViewOp::SwitchToOutlineTab => {
            if !app.inspect_ui_state().panels.outline_open {
                click_id(app, "titlebar-toggle-outline").expect("open left sidebar");
            }
            click_id(app, "left-tab-outline").expect("click Outline tab");
        }
        _ => {}
    }
}

fn assert_search_view_matches_state(app: &FolioApp, step: usize, op: &SearchViewOp) {
    let snap = app.inspect_ui_state();
    let mut sim = build_sim(app);
    let search_open = snap.panels.outline_open && snap.left_drawer_tab == LeftDrawer::Search;
    if !search_open {
        assert!(
            sim.find(iced_test::selector::id("search-query-input"))
                .is_err(),
            "step {step} ({op:?}): search input must not appear when Search tab is inactive"
        );
        return;
    }

    assert!(
        sim.find(iced_test::selector::id("search-query-input"))
            .is_ok()
    );
    let is_replace = app.search.mode == SearchPanelMode::Replace;
    assert_eq!(
        sim.find(iced_test::selector::id("search-replace-input"))
            .is_ok(),
        is_replace,
        "step {step} ({op:?}): replace input presence diverged from mode"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("search-replace-all"))
            .is_ok(),
        is_replace,
        "step {step} ({op:?}): Replace All button presence diverged from mode"
    );

    let expect_card = is_replace && !app.search.matches.is_empty();
    assert_eq!(
        sim.find(iced_test::selector::id("search-preview-input"))
            .is_ok(),
        expect_card,
        "step {step} ({op:?}): editable preview card presence diverged from state"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("search-ignore-focused"))
            .is_ok(),
        expect_card,
        "step {step} ({op:?}): Ignore button presence diverged from state"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("search-card-replace"))
            .is_ok(),
        expect_card,
        "step {step} ({op:?}): Replace button presence diverged from state"
    );

    let expect_clear = app.search.ignored_count_for(snap.active_doc_id) > 0;
    assert_eq!(
        sim.find(iced_test::selector::id("search-clear-ignored"))
            .is_ok(),
        expect_clear,
        "step {step} ({op:?}): ignored reset pill presence diverged from ignored_count"
    );

    let expect_reset = expect_card
        && app
            .search
            .focused_match()
            .is_some_and(|m| app.search.preview_override != m.expanded_replacement);
    assert_eq!(
        sim.find(iced_test::selector::id("search-preview-reset"))
            .is_ok(),
        expect_reset,
        "step {step} ({op:?}): preview Reset button presence diverged from override diff"
    );
}

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_L2_CASES", 20),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 100),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn simulator_view_tree_pbt_verifies_search_and_replace_real_clicks(
        ops in prop::collection::vec(arb_search_view_op(), 8..20),
    ) {
        let (mut app, _dir) = boot_two_doc_app();
        // Open Search strictly via the real Ctrl+Shift+F keyboard shortcut!
        send_key_event(
            &mut app,
            key_press_char("f", keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT),
        );
        assert!(app.inspect_ui_state().panels.outline_open);
        assert_eq!(app.inspect_ui_state().left_drawer_tab, LeftDrawer::Search);

        for (step, op) in ops.iter().enumerate() {
            execute_search_view_op(&mut app, step, op);
            assert_search_view_matches_state(&app, step, op);
        }
    }
}
