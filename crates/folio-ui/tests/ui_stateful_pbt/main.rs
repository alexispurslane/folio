//! Unified Layer 1 (authoritative naive `ReferenceUiModel` + 6 derived differential oracles
//! driven across 7 parallel `SwarmProfile` runners) and Layer 2 (`iced_test::Simulator`)
//! stateful property-based test suite for Folio's Iced UI.

mod actions;
mod executor;
mod executor_interactive;
mod executor_palette;
mod executor_screenplay;
mod fixtures;
mod layer2;
mod model;
mod oracles;
mod search_model;
mod sub_driver;

use actions::{SwarmProfile, UiAction, arb_trace_for};
use executor::{ActionCoverage, StepHarness, action_requires_settle, execute_step};
use fixtures::{
    FIXTURES, boot_headless_app, env_cases, install_opener_recorder, setup_fixtures,
};
use folio_ui::settings::AppSettings;
use model::ReferenceUiModel;
use oracles::{StepCheckCtx, assert_app_matches_model};
use proptest::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use sub_driver::IcedSubscriptionDriver;
use tempfile::TempDir;

fn should_verify_render_cache(action: &UiAction, is_large_doc: bool) -> bool {
    if is_large_doc {
        return matches!(
            action,
            UiAction::DrainWorkerEvents
                | UiAction::OpenLargeFixture
                | UiAction::SplitPaneKeyboard { .. }
                | UiAction::ScrubActivePaneFromMap(_)
                | UiAction::JumpToBlock(_)
                | UiAction::MutateSetting(_)
                | UiAction::PaletteRunCommand { .. }
        );
    }
    matches!(
        action,
        UiAction::NewTab
            | UiAction::OpenFixtureOrSaved(_)
            | UiAction::SelectTab { .. }
            | UiAction::CloseTab { .. }
            | UiAction::DragTab { .. }
            | UiAction::SplitPaneKeyboard { .. }
            | UiAction::FocusNextPane
            | UiAction::FocusPaneClick(_)
            | UiAction::NextTabKeyboard
            | UiAction::CloseTabKeyboard
            | UiAction::CloseCurrentPane
            | UiAction::KeepOnlyCurrentPane
            | UiAction::TypeInBlock { .. }
            | UiAction::PressEnter { .. }
            | UiAction::PressBackspace { .. }
            | UiAction::InsertBlock { .. }
            | UiAction::ConvertBlock { .. }
            | UiAction::DuplicateBlock(_)
            | UiAction::DeleteBlock(_)
            | UiAction::MoveBlock { .. }
            | UiAction::MoveSelectedBlocks { .. }
            | UiAction::ConvertSelectedBlocks { .. }
            | UiAction::ConvertBlocksToMetadata { .. }
            | UiAction::MoveDocumentMapBlocks { .. }
            | UiAction::ReplaceFocusedSearchMatch
            | UiAction::ReplaceAllSearchMatches
            | UiAction::ApplySpellSuggestion { .. }
            | UiAction::AutoCorrectAllIssues
            | UiAction::CiteBookmarkKey(_)
            | UiAction::ContextUndo
            | UiAction::ContextRedo
            | UiAction::MutateSetting(_)
            | UiAction::PaletteRunCommand { .. }
            | UiAction::ActivateLink(_)
            | UiAction::InsertScriptBlock { .. }
            | UiAction::SmartTab
            | UiAction::ToggleDualDialogue { .. }
            | UiAction::AltLineCycle { .. }
            | UiAction::RenameCharacter { .. }
            | UiAction::DragOutlineSection { .. }
            | UiAction::SetSearchBlockScope { .. }
            | UiAction::TogglePageBreaks
            | UiAction::ToggleSpeakerFocus { .. }
            | UiAction::EditTitlePage { .. }
            | UiAction::InsertEntityTag { .. }
            | UiAction::CreateEntityViaAutocomplete { .. }
            | UiAction::EditOrAddEntity { .. }
            | UiAction::CloseTabWithChoice { .. }
            | UiAction::RequestQuitWithChoice { .. }
            | UiAction::Relaunch { .. }
    )
}

fn run_swarm_trace(
    profile: SwarmProfile,
    initial_fixture: usize,
    actions: &[UiAction],
    stats: (&AtomicUsize, &AtomicUsize, &ActionCoverage, Instant, u32),
) {
    let (done_cases, total_actions, coverage, start, target_cases) = stats;
    let tmp = TempDir::new().expect("tempdir");
    let (paths, disk_files, citation_library) =
        setup_fixtures(tmp.path(), profile.uses_large_fixture());

    let start_file = if profile.uses_large_fixture() && initial_fixture == 0 {
        paths
            .large_fixture
            .clone()
            .unwrap_or_else(|| paths.fixtures[0].clone())
    } else {
        paths.fixtures[initial_fixture % paths.fixtures.len()].clone()
    };

    let rt = IcedSubscriptionDriver::build_runtime();
    let sub_driver = RefCell::new(IcedSubscriptionDriver::new(&rt));

    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![start_file.clone()],
    );
    let mut model = ReferenceUiModel::boot(
        AppSettings::default(),
        disk_files,
        HashSet::new(),
        citation_library,
        Some(start_file),
    );
    app.set_palette_clock_secs(Some(model.palette_clock_secs));
    sub_driver.borrow_mut().sync(&app);
    let opened_external = install_opener_recorder(&mut app);
    let harness = StepHarness {
        paths: &paths,
        coverage,
        opened_external: &opened_external,
        sub_driver: &sub_driver,
    };

    let mut block_id_oracle: std::collections::HashMap<
        folio_ui::workspace::DocId,
        std::collections::HashMap<u64, u64>,
    > = std::collections::HashMap::new();

    assert_app_matches_model(
        &mut app,
        &model,
        &mut StepCheckCtx {
            settings_path: &paths.settings_path,
            step_idx: 0,
            action: &UiAction::OpenFixtureOrSaved(initial_fixture),
            settled: true,
            verify_render_cache: true,
            block_id_oracle: &mut block_id_oracle,
            sub_driver: &sub_driver,
        },
    );

    let async_mode = profile.async_interleave_mode();
    for (i, action) in actions.iter().enumerate() {
        execute_step(&mut app, &mut model, &harness, action);
        sub_driver.borrow_mut().sync(&app);
        if matches!(
            action,
            UiAction::Relaunch { .. } | UiAction::RequestQuitWithChoice { .. }
        ) {
            block_id_oracle.clear();
        }
        total_actions.fetch_add(1, Ordering::Relaxed);
        let settled = action_requires_settle(action, async_mode) || i + 1 == actions.len();
        let is_large = model.active_doc().blocks.len() > 512;
        let check_cache = settled && should_verify_render_cache(action, is_large);
        assert_app_matches_model(
            &mut app,
            &model,
            &mut StepCheckCtx {
                settings_path: &paths.settings_path,
                step_idx: i + 1,
                action,
                settled,
                verify_render_cache: check_cache,
                block_id_oracle: &mut block_id_oracle,
                sub_driver: &sub_driver,
            },
        );
    }

    let finished = done_cases.fetch_add(1, Ordering::Relaxed) + 1;
    if finished == target_cases as usize {
        let ms = start.elapsed().as_millis().max(1);
        let acts = total_actions.load(Ordering::Relaxed);
        eprintln!(
            "[PBT L1:{}] {finished} traces | {acts} actions in {ms} ms ({:.0} act/s) | {}",
            profile.name(),
            (acts as f64) * 1000.0 / (ms as f64),
            coverage.summary(),
        );
    }
}

macro_rules! swarm_profile_test {
    ($fn_name:ident, $profile:expr, $default_cases:expr) => {
        proptest! {
            #![proptest_config(ProptestConfig {
                cases: env_cases("FOLIO_PBT_L1_CASES", $default_cases),
                max_shrink_iters: env_cases("FOLIO_PBT_SHRINK_ITERS", 300),
                failure_persistence: None,
                ..ProptestConfig::default()
            })]

            #[test]
            fn $fn_name(
                actions in arb_trace_for($profile),
                initial_fixture in 0usize..FIXTURES.len(),
            ) {
                static DONE: AtomicUsize = AtomicUsize::new(0);
                static ACTS: AtomicUsize = AtomicUsize::new(0);
                static COV: OnceLock<ActionCoverage> = OnceLock::new();
                static START: OnceLock<Instant> = OnceLock::new();
                let target = env_cases("FOLIO_PBT_L1_CASES", $default_cases);
                let start = *START.get_or_init(Instant::now);
                let cov = COV.get_or_init(ActionCoverage::default);
                run_swarm_trace($profile, initial_fixture, &actions, (&DONE, &ACTS, cov, start, target));
            }
        }
    };
}

swarm_profile_test!(pbt_l1_balanced, SwarmProfile::Balanced, 24);
swarm_profile_test!(pbt_l1_search_heavy, SwarmProfile::SearchHeavy, 24);
swarm_profile_test!(
    pbt_l1_edit_and_kill_ring_heavy,
    SwarmProfile::EditAndKillRingHeavy,
    24
);
swarm_profile_test!(
    pbt_l1_cite_and_spell_heavy,
    SwarmProfile::CiteAndSpellHeavy,
    24
);
swarm_profile_test!(
    pbt_l1_doc_map_and_concurrency_heavy,
    SwarmProfile::DocMapAndConcurrencyHeavy,
    12
);
swarm_profile_test!(pbt_l1_tiling_heavy, SwarmProfile::TilingHeavy, 24);
swarm_profile_test!(
    pbt_l1_chrome_and_relaunch,
    SwarmProfile::ChromeAndRelaunch,
    24
);
swarm_profile_test!(
    pbt_l1_screenplay_heavy,
    SwarmProfile::ScreenplayHeavy,
    24
);
swarm_profile_test!(
    pbt_l1_autosave_and_durability,
    SwarmProfile::AutosaveAndDurability,
    24
);

#[test]
fn regression_press_enter_at_start_and_palette_turn_into_keep_search_ignore_oracle_in_sync() {
    use actions::{BlockOffsetPos, SimDropZone};
    use folio_cite::BibliographyPlacement;
    use folio_ui::{PaletteCommandId, PaletteHotkey};

    let done = AtomicUsize::new(0);
    let acts = AtomicUsize::new(0);
    let cov = ActionCoverage::default();
    let start = Instant::now();

    // 1. Exact shrunk trace from pbt_l1_balanced: PressEnter at offset 0 of a non-empty block
    //    inserts a blank block above without removing the target block or its ignored match.
    let enter_start_trace = vec![
        UiAction::ApplySearchPreset(0),
        UiAction::IgnoreFocusedSearchMatch,
        UiAction::PressEnter {
            block_slot: 4,
            pos_kind: BlockOffsetPos::Start,
        },
        UiAction::DeleteBlock(0),
        UiAction::TriggerEnterBlockShortcut {
            block_slot: 1,
            trigger_idx: 1,
        },
        UiAction::PressEnter {
            block_slot: 3,
            pos_kind: BlockOffsetPos::Start,
        },
        UiAction::ApplySpellSuggestion {
            issue_slot: 0,
            suggestion_slot: 0,
        },
        UiAction::SelectTab {
            pane_slot: 0,
            tab_slot: 0,
        },
        UiAction::PressEnter {
            block_slot: 7,
            pos_kind: BlockOffsetPos::Start,
        },
        UiAction::TypeInBlock {
            block_slot: 0,
            pos_kind: BlockOffsetPos::Start,
            snippet_idx: 0,
        },
        UiAction::DragTab {
            from_pane_slot: 0,
            from_tab_slot: 0,
            to_pane_slot: 0,
            zone: SimDropZone::Right,
        },
        UiAction::ContextRedo,
        UiAction::PaletteHotkey(PaletteHotkey::CtrlShiftP),
        UiAction::SearchPreviewOverrideChanged(2),
        UiAction::AppendBlockComment {
            block_slot: 2,
            flag_idx: 0,
            author_idx: 1,
            text_idx: 0,
        },
        UiAction::SetDefaultPlacement(BibliographyPlacement::Bibliography),
    ];
    run_swarm_trace(
        SwarmProfile::Balanced,
        1,
        &enter_start_trace,
        (&done, &acts, &cov, start, 2),
    );

    // 2. Converting or deleting a block with an ignored search match via the Command Palette
    //    must prune that block's ignored matches identically in app and reference model.
    let palette_turn_into_trace = vec![
        UiAction::ApplySearchPreset(0),
        UiAction::IgnoreFocusedSearchMatch,
        UiAction::PaletteRunCommand {
            cmd: PaletteCommandId::TurnIntoCalloutNote,
            via_search_submit: true,
        },
    ];
    run_swarm_trace(
        SwarmProfile::Balanced,
        0,
        &palette_turn_into_trace,
        (&done, &acts, &cov, start, 2),
    );

    // 3. Ignoring a search match inside a managed bibliography heading must stay ignored across
    //    unrelated prose edits (e.g., Unicode picker insert) and prune when the heading title
    //    changes via citation style switch.
    let managed_bib_ignore_trace = vec![
        UiAction::PositionCursorAndSelect {
            block_slot: 0,
            pos_kind: BlockOffsetPos::Middle,
            motion: actions::SelectMotionKind::CharForward,
        },
        UiAction::OpenSearchPanel { replace: false },
        UiAction::TriggerCitationAutocomplete {
            block_slot: 0,
            query_idx: 0,
            move_delta: 0,
            accept: true,
        },
        UiAction::StepSearchMatch { forward: false },
        UiAction::IgnoreFocusedSearchMatch,
        UiAction::OpenUnicodePickerAndInsert {
            query_slot: 0,
            step_right: 0,
            accept: true,
        },
        UiAction::SetDocCitationStyle(folio_cite::CitationStyle::ChicagoNotes),
    ];
    run_swarm_trace(
        SwarmProfile::CiteAndSpellHeavy,
        1,
        &managed_bib_ignore_trace,
        (&done, &acts, &cov, start, 3),
    );
}

#[test]
fn iced_subscription_driver_exercises_typing_burst_zero_churn_and_staggered_deadlines() {
    use folio_core::{AUTOSAVE_FLUSH_DELAY_MS, TabSaveState};

    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let rt = IcedSubscriptionDriver::build_runtime();
    let mut sub_driver = IcedSubscriptionDriver::new(&rt);

    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone(), paths.fixtures[1].clone()],
    );
    sub_driver.sync(&app);
    assert_eq!(sub_driver.active_subscription_count(), 3);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 0);
    assert_eq!(sub_driver.delivered_autosave_completions(), 0);

    // Edit doc 1 (tab 0) at t = 0 -> arms one-shot deadline at 800 ms.
    let root = app.workspace.focused_pane;
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    let doc1 = app.inspect_ui_state().active_doc_id;
    app.type_in_block_at(1, 0, "first ");
    sub_driver.sync(&app);
    assert_eq!(sub_driver.active_subscription_count(), 4);
    let spawns_after_first = sub_driver.spawned_count();
    let cancels_after_first = sub_driver.canceled_count();

    // Typing burst at t = 200 ms must keep the exact same subscription alive (zero churn).
    sub_driver.advance_time_and_pump(&mut app, 200);
    app.type_in_block_at(1, 6, "burst ");
    sub_driver.sync(&app);
    assert_eq!(sub_driver.spawned_count(), spawns_after_first);
    assert_eq!(sub_driver.canceled_count(), cancels_after_first);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);

    // Switch to tab 1 at t = 300 ms and edit doc 2 -> second staggered deadline at 1,100 ms,
    // while earliest deadline stays 800 ms (still zero subscription churn).
    sub_driver.advance_time_and_pump(&mut app, 100);
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 1));
    assert_ne!(app.inspect_ui_state().active_doc_id, doc1);
    app.type_in_block_at(1, 0, "second ");
    sub_driver.sync(&app);
    assert_eq!(sub_driver.spawned_count(), spawns_after_first);
    assert_eq!(sub_driver.canceled_count(), cancels_after_first);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(AUTOSAVE_FLUSH_DELAY_MS)
    );

    // One advance of 900 ms (to t = 1,200 ms) must fire doc 1 at 800 ms, re-hash the Iced
    // subscription to 1,100 ms, fire doc 2 at 1,100 ms, deliver both WorkerEvents, and disarm.
    sub_driver.advance_time_and_pump(&mut app, 900);
    assert_eq!(app.monotonic_clock_ms(), 1_200);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 2);
    assert_eq!(sub_driver.delivered_autosave_completions(), 2);
    assert_eq!(sub_driver.active_subscription_count(), 3);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert!(sub_driver.canceled_count() > cancels_after_first);
}

#[test]
fn iced_subscription_driver_retries_failing_autosave_with_backoff_and_recovers() {
    use folio_core::{
        AUTOSAVE_FLUSH_DELAY_MS, AUTOSAVE_IO_BUDGET_MS, TabSaveState, autosave_filename_for_path,
    };

    let tmp = TempDir::new().expect("tempdir");
    let (paths, _, _) = setup_fixtures(tmp.path(), false);
    let rt = IcedSubscriptionDriver::build_runtime();
    let mut sub_driver = IcedSubscriptionDriver::new(&rt);

    let mut app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        vec![paths.fixtures[0].clone(), paths.fixtures[1].clone()],
    );
    let root = app.workspace.focused_pane;
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    sub_driver.sync(&app);

    // Inject failing autosave I/O and edit tab 0 at t = 0.
    app.set_autosave_io_failure_for_tests(true);
    app.type_in_block_at(1, 0, "retry ");
    sub_driver.sync(&app);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(AUTOSAVE_FLUSH_DELAY_MS)
    );

    // At t = 800 ms, Iced fires AutosaveTick, worker fails, tab stays Dirty, and Iced re-arms
    // the one-shot subscription at 800 + 200 = 1,000 ms (no spin loop, no autosave file created).
    sub_driver.advance_time_and_pump(&mut app, AUTOSAVE_FLUSH_DELAY_MS);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 1);
    assert_eq!(sub_driver.delivered_autosave_completions(), 1);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS)
    );
    assert_eq!(sub_driver.active_subscription_count(), 4);
    let expected_file = app
        .autosave_dir()
        .join(autosave_filename_for_path(&paths.fixtures[0]));
    assert!(!expected_file.exists());

    // Saving a clean sibling tab while tab 0 is overdue must NOT wipe tab 0's retry backoff.
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 1));
    let _ = app.update(folio_ui::app::Message::SaveActiveDocument);
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS)
    );

    // While I/O stays broken, advancing 200 ms retries once at 1,000 ms and backs off to 1,200 ms.
    sub_driver.advance_time_and_pump(&mut app, AUTOSAVE_IO_BUDGET_MS);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 2);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(AUTOSAVE_FLUSH_DELAY_MS + 2 * AUTOSAVE_IO_BUDGET_MS)
    );

    // Clear the I/O fault and advance 200 ms: Iced fires at 1,200 ms, writes disk, and disarms.
    app.set_autosave_io_failure_for_tests(false);
    sub_driver.advance_time_and_pump(&mut app, AUTOSAVE_IO_BUDGET_MS);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 3);
    assert_eq!(sub_driver.delivered_autosave_completions(), 3);
    assert_eq!(app.earliest_autosave_deadline_ms(), None);
    assert_eq!(sub_driver.active_subscription_count(), 3);
    let saved = std::fs::read_to_string(&expected_file).expect("recovered autosave exists");
    assert!(saved.contains("retry "));

    // Closing the recovered autosaved tab with Don't Save must delete its autosave file.
    let _ = app.update(folio_ui::app::Message::CloseTab(root, 0));
    let _ = app.update(folio_ui::app::Message::UnsavedDialog(
        folio_ui::app::UnsavedDialogAction::Discard,
    ));
    assert!(!expected_file.exists());

    // Saving the sole overdue failed doc clears retry backoff so a non-overdue sibling keeps its
    // own earlier future deadline (2,100 ms rather than 2,200 ms).
    let _ = app.open_file_in_focused_pane(paths.fixtures[0].clone());
    app.set_autosave_io_failure_for_tests(true);
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    app.type_in_block_at(1, 0, "overdue ");
    sub_driver.sync(&app);
    sub_driver.advance_time_and_pump(&mut app, 100);
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 1));
    app.type_in_block_at(1, 0, "future ");
    sub_driver.sync(&app);
    sub_driver.advance_time_and_pump(&mut app, AUTOSAVE_FLUSH_DELAY_MS - 100);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(1_200 + AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS)
    );
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    let _ = app.update(folio_ui::app::Message::SaveActiveDocument);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(1_200 + 100 + AUTOSAVE_FLUSH_DELAY_MS)
    );
}
