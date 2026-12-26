//! Unified Layer 1 (authoritative naive `ReferenceUiModel` + 6 derived differential oracles
//! driven across 7 parallel `SwarmProfile` runners) and Layer 2 (`iced_test::Simulator`)
//! stateful property-based test suite for Folio's Iced UI.

mod actions;
mod executor;
mod executor_extended;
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
use oracles::{DocBlockIdBijection, StepCheckCtx, assert_app_matches_model};
use proptest::prelude::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use sub_driver::IcedSubscriptionDriver;
use tempfile::TempDir;

fn should_verify_render_cache(action: &UiAction, step_idx: usize, is_large_doc: bool) -> bool {
    if !is_large_doc {
        // Verify cached vs fresh uncached rendering on every settled step for standard documents
        // so no mutating action can ever slip past a whitelist.
        return true;
    }
    // On >512-block documents, verify on every viewport, setting, structural, or worker-drain step
    // plus every 4th step unconditionally.
    step_idx.is_multiple_of(4)
        || matches!(
            action,
            UiAction::DrainWorkerEvents
                | UiAction::OpenLargeFixture
                | UiAction::SplitPaneKeyboard { .. }
                | UiAction::ScrubActivePaneFromMap(_)
                | UiAction::JumpToBlock(_)
                | UiAction::MutateSetting(_)
                | UiAction::PaletteRunCommand { .. }
                | UiAction::InsertTransclusion { .. }
                | UiAction::ReplaceTransclusion { .. }
                | UiAction::MutateExternalTransclusionFile { .. }
                | UiAction::ExternalDiskModify { .. }
                | UiAction::ResolveExternalDiskConflict { .. }
                | UiAction::ToggleDocumentMapSection(_)
                | UiAction::ToggleBlockFlag { .. }
                | UiAction::ToggleSpeakerFocus { .. }
                | UiAction::TogglePageBreaks
                | UiAction::ResizeWindow { .. }
                | UiAction::SetSafeInsets(_)
                | UiAction::SetDisplayScale(_)
                | UiAction::SetSystemAppearance { .. }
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
    if profile.uses_live_motion() {
        app.set_motion_instant_mode(false);
        model.motion_instant_mode = false;
    }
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
        DocBlockIdBijection,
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
        let check_cache = settled && should_verify_render_cache(action, i + 1, is_large);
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
    24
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
swarm_profile_test!(
    pbt_l1_motion_and_live_chrome,
    SwarmProfile::MotionAndLiveChrome,
    16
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
            via_keys: false,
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
    assert_eq!(sub_driver.active_subscription_count(), 4);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 0);
    assert_eq!(sub_driver.delivered_autosave_completions(), 0);

    // Edit doc 1 (tab 0) at t = 0 -> arms one-shot deadline at 800 ms.
    let root = app.workspace.focused_pane;
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    let doc1 = app.inspect_ui_state().active_doc_id;
    app.type_in_block_at(1, 0, "first ");
    sub_driver.sync(&app);
    assert_eq!(sub_driver.active_subscription_count(), 5);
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
    assert_eq!(sub_driver.active_subscription_count(), 4);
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
    assert_eq!(sub_driver.active_subscription_count(), 5);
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

    // While I/O stays broken, advancing 200 ms retries once at 1,000 ms and exponentially backs
    // off by 400 ms (autosave_retry_backoff_ms(2)) to 1,400 ms.
    let second_backoff_ms = folio_core::autosave::autosave_retry_backoff_ms(2);
    sub_driver.advance_time_and_pump(&mut app, AUTOSAVE_IO_BUDGET_MS);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Dirty);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 2);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS + second_backoff_ms)
    );

    // Clear the I/O fault and advance 400 ms: Iced fires at 1,400 ms, writes disk, and disarms.
    app.set_autosave_io_failure_for_tests(false);
    sub_driver.advance_time_and_pump(&mut app, second_backoff_ms);
    assert_eq!(app.active_doc_save_state(), TabSaveState::Autosaved);
    assert_eq!(sub_driver.delivered_autosave_ticks(), 3);
    assert_eq!(sub_driver.delivered_autosave_completions(), 3);
    assert_eq!(app.earliest_autosave_deadline_ms(), None);
    assert_eq!(sub_driver.active_subscription_count(), 4);
    let saved = std::fs::read_to_string(&expected_file).expect("recovered autosave exists");
    assert!(saved.contains("retry "));

    // Closing the recovered autosaved tab with Don't Save must delete its autosave file.
    let _ = app.update(folio_ui::app::Message::CloseTab(root, 0));
    let _ = app.update(folio_ui::app::Message::UnsavedDialog(
        folio_ui::app::UnsavedDialogAction::Discard,
    ));
    assert!(!expected_file.exists());

    // Saving the sole overdue failed doc clears retry backoff so a non-overdue sibling keeps its
    // own earlier future deadline (base_ms + 900 ms rather than base_ms + 1,000 ms).
    let base_ms = AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS + second_backoff_ms;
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
        Some(base_ms + AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS)
    );
    let _ = app.update(folio_ui::app::Message::SelectTab(root, 0));
    let _ = app.update(folio_ui::app::Message::SaveActiveDocument);
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        Some(base_ms + 100 + AUTOSAVE_FLUSH_DELAY_MS)
    );
}

#[test]
fn regression_p1_async_replace_all_cancel_and_callout_smart_quotes() {
    use actions::{
        AppUpdateOp, AsyncCancelMode, BlockOffsetPos, MotionOp, PublishOutcomeKind,
        SelectionFormatOpKind, SessionTimerOp, TypoMutation, UpdateCheckResultKind,
        VideoFixtureOp,
    };
    use folio_core::BlockType;
    use folio_ui::app::{BlockExportKind, SessionTargetKind};

    let done = AtomicUsize::new(0);
    let acts = AtomicUsize::new(0);
    let cov = ActionCoverage::default();
    let start = Instant::now();

    // 1. Regression for real bug found by P1 PBT: editing or switching tabs while async
    //    ReplaceAll is in flight on a >512-block manuscript must clear `replace_all_in_flight`.
    let async_cancel_trace = vec![
        UiAction::StartAndCancelReplaceAll {
            cancel_mode: AsyncCancelMode::InterleavedEdit,
        },
        UiAction::StartAndCancelReplaceAll {
            cancel_mode: AsyncCancelMode::ExplicitCancel,
        },
        UiAction::StartAndCancelReplaceAll {
            cancel_mode: AsyncCancelMode::TabSwitch,
        },
    ];
    run_swarm_trace(
        SwarmProfile::DocMapAndConcurrencyHeavy,
        0,
        &async_cancel_trace,
        (&done, &acts, &cov, start, 2),
    );

    // 2. Regression for real bug found by P1 PBT: Callout blocks must apply smart quotes
    //    and en/em dashes identically to Quote and Text blocks, alongside deterministic checks
    //    for AppUpdate, SessionTimer, Video, live Motion/FocusVeil, SelectionFormat, BlockExport,
    //    and PublishWorkflow partial/full failure paths.
    let p1_lifecycle_trace = vec![
        UiAction::MutateSetting(TypoMutation::SmartQuotes(true)),
        UiAction::ConvertBlock {
            block_slot: 1,
            target: BlockType::CalloutNote,
        },
        UiAction::TypeSmartQuoteSnippet {
            block_slot: 1,
            pos_kind: BlockOffsetPos::End,
            snippet_idx: 1,
        },
        UiAction::SelectionFormatOp {
            block_slot: 1,
            op: SelectionFormatOpKind::Bold,
        },
        UiAction::SelectionFormatOp {
            block_slot: 1,
            op: SelectionFormatOpKind::ApplyLink(0),
        },
        UiAction::SelectionFormatOp {
            block_slot: 1,
            op: SelectionFormatOpKind::RemoveLink,
        },
        UiAction::AppUpdateOp(AppUpdateOp::Configure {
            enabled: true,
            writable: true,
        }),
        UiAction::AppUpdateOp(AppUpdateOp::CheckNow),
        UiAction::AppUpdateOp(AppUpdateOp::CheckFinished {
            stale_seq: false,
            manual: true,
            outcome: UpdateCheckResultKind::Available(0),
        }),
        UiAction::AppUpdateOp(AppUpdateOp::StartInstall),
        UiAction::AppUpdateOp(AppUpdateOp::InstallProgress {
            stale_seq: false,
            pct: 50,
        }),
        UiAction::AppUpdateOp(AppUpdateOp::CancelInstall),
        UiAction::AppUpdateOp(AppUpdateOp::SkipAvailableVersion),
        UiAction::SessionTimerOp(SessionTimerOp::StartPreset(25)),
        UiAction::SessionTimerOp(SessionTimerOp::SetTarget {
            kind: SessionTargetKind::Words,
            goal: 200,
        }),
        UiAction::SessionTimerOp(SessionTimerOp::Tick(3)),
        UiAction::SessionTimerOp(SessionTimerOp::ResetClock),
        UiAction::VideoFixtureOp(VideoFixtureOp::InsertVideo {
            after_slot: 1,
            clip_idx: 0,
        }),
        UiAction::VideoFixtureOp(VideoFixtureOp::TogglePlay { block_slot: 0 }),
        UiAction::VideoFixtureOp(VideoFixtureOp::ToggleMute { block_slot: 0 }),
        UiAction::VideoFixtureOp(VideoFixtureOp::Seek {
            block_slot: 0,
            tenths: 4,
        }),
        UiAction::VideoFixtureOp(VideoFixtureOp::TogglePlay { block_slot: 0 }),
        UiAction::VideoFixtureOp(VideoFixtureOp::DeleteVideo { block_slot: 0 }),
        UiAction::ToggleWorkbench,
        UiAction::MotionOp(MotionOp::StepMs(2)),
        UiAction::MotionOp(MotionOp::StepToRest),
        UiAction::ToggleWorkbench,
        UiAction::MotionOp(MotionOp::StepToRest),
        UiAction::MotionOp(MotionOp::FocusVeilTimeout),
        UiAction::MotionOp(MotionOp::FocusVeilWake),
        UiAction::BlockExportOp {
            kind: BlockExportKind::Table,
            format_slot: 0,
            close_only: false,
        },
        UiAction::BlockExportOp {
            kind: BlockExportKind::Table,
            format_slot: 1,
            close_only: false,
        },
        UiAction::SetAtprotoSession {
            signed_in: true,
            pub_set: 2,
        },
        UiAction::SetSubstackPublications { pub_set: 2 },
        UiAction::PublishWorkflow {
            toggle_mask: 0,
            override_format_slot: Some(1),
            submit: true,
            rkey_seed: 42,
            outcome_kind: PublishOutcomeKind::PartialFailure,
            edit_title_desc: true,
            set_post_url: true,
        },
        UiAction::PublishWorkflow {
            toggle_mask: 0,
            override_format_slot: None,
            submit: true,
            rkey_seed: 99,
            outcome_kind: PublishOutcomeKind::AllErr,
            edit_title_desc: false,
            set_post_url: false,
        },
        UiAction::RemoveSubstackPublication(0),
        UiAction::StartAndCancelSpellFixAll {
            cancel_mode: AsyncCancelMode::ExplicitCancel,
        },
    ];
    run_swarm_trace(
        SwarmProfile::MotionAndLiveChrome,
        0,
        &p1_lifecycle_trace,
        (&done, &acts, &cov, start, 2),
    );
}

#[test]
fn regression_shrunk_512_stress_smart_quote_divider_and_prefix_shortcut_search_focus() {
    use actions::{BlockOffsetPos, EmacsChord, SubstackWizardOpKind};

    let done = AtomicUsize::new(0);
    let acts = AtomicUsize::new(0);
    let cov = ActionCoverage::default();
    let start = Instant::now();

    // 1. Shrunk 512-case counterexample from pbt_l1_edit_and_kill_ring_heavy:
    //    TriggerEnterBlockShortcut("---") + ContextUndo leaves a Text block containing "---";
    //    TypeSmartQuoteSnippet starting with ' ' at End must avoid firing the "--- " divider shortcut.
    let smart_quote_after_divider_undo_trace = vec![
        UiAction::TriggerEnterBlockShortcut {
            block_slot: 0,
            trigger_idx: 0,
            via_keys: false,
        },
        UiAction::ContextUndo,
        UiAction::SelectTab {
            pane_slot: 0,
            tab_slot: 0,
        },
        UiAction::InsertEntityTag {
            name_seed: 2,
            display_seed: None,
        },
        UiAction::TypeSmartQuoteSnippet {
            block_slot: 1,
            pos_kind: BlockOffsetPos::End,
            snippet_idx: 0,
        },
    ];
    run_swarm_trace(
        SwarmProfile::EditAndKillRingHeavy,
        2,
        &smart_quote_after_divider_undo_trace,
        (&done, &acts, &cov, start, 2),
    );

    // 2. Shrunk 512-case counterexample from pbt_l1_search_heavy:
    //    Typing "1. " at offset 0 of a Text block starting with "Part" temporarily breaks the
    //    `\bpart\b` word boundary on keystroke '1', clamping focused_idx from the last match
    //    before '.' and ' ' restore the match and convert the block to NumberedItem.
    let prefix_shortcut_search_focus_trace = vec![
        UiAction::OpenSearchPanel { replace: false },
        UiAction::ApplySearchPreset(0),
        UiAction::EmacsPrefixChord(EmacsChord::SplitBelow),
        UiAction::StepSearchMatch { forward: false },
        UiAction::IgnoreWordInSession { issue_slot: 1 },
        UiAction::SubstackWizardOp(SubstackWizardOpKind::SwitchBrowser(false)),
        UiAction::TypeMarkdownPrefixShortcut {
            block_slot: 1,
            shortcut_idx: 5,
        },
    ];
    for fixture_idx in 0..FIXTURES.len() {
        run_swarm_trace(
            SwarmProfile::SearchHeavy,
            fixture_idx,
            &prefix_shortcut_search_focus_trace,
            (&done, &acts, &cov, start, (FIXTURES.len() + 3) as u32),
        );
    }

    // 3. Shrunk 512-case counterexample from pbt_l1_tiling_heavy:
    //    Inserting an em-dash via the Unicode Picker does not carry a live "---" smart-dash
    //    replacement, so pressing Enter on `(Text, "—")` splits/inserts a paragraph instead of
    //    converting the block into a Divider.
    let unicode_emdash_enter_trace = vec![
        UiAction::OpenUnicodePickerAndInsert {
            query_slot: 1,
            step_right: 0,
            accept: true,
        },
        UiAction::VideoFixtureOp(actions::VideoFixtureOp::InsertVideo {
            after_slot: 0,
            clip_idx: 0,
        }),
        UiAction::DuplicateBlock(0),
        UiAction::PressEnter {
            block_slot: 0,
            pos_kind: BlockOffsetPos::Start,
        },
    ];
    run_swarm_trace(
        SwarmProfile::TilingHeavy,
        4,
        &unicode_emdash_enter_trace,
        (&done, &acts, &cov, start, (FIXTURES.len() + 3) as u32),
    );
}

#[test]
fn regression_shrunk_512_stress_screenplay_entity_autocomplete_and_noop_save() {
    use actions::{BlockOffsetPos, EmacsChord};

    let done = AtomicUsize::new(0);
    let acts = AtomicUsize::new(0);
    let cov = ActionCoverage::default();
    let start = Instant::now();

    // 1. Shrunk 512-case counterexample from pbt_l1_screenplay_heavy:
    //    When an existing entity contains `name` as a prefix/substring (such as `"VALEN[@ARIST"`
    //    containing `"Valen"`), `CreateEntityViaAutocomplete` must offset past the existing entity
    //    rows to the trailing `"Create as <Category>"` rows (`insert_text == "[[Valen]]"`).
    let create_entity_substring_collision_trace = vec![
        UiAction::InsertScriptBlock {
            kind: folio_core::ScriptElementKind::Character,
            text_seed: 1,
        },
        UiAction::InsertScriptBlock {
            kind: folio_core::ScriptElementKind::SceneHeading,
            text_seed: 6,
        },
        UiAction::EditOrAddEntity {
            target_seed: 5,
            new_name_seed: 0,
            category_idx: 0,
            alias_seed: None,
            case_sensitive: true,
            include_prose: false,
        },
        UiAction::CiteBookmarkKey(0),
        UiAction::InsertEntityTag {
            name_seed: 4,
            display_seed: None,
        },
        UiAction::EditOrAddEntity {
            target_seed: 2,
            new_name_seed: 1,
            category_idx: 0,
            alias_seed: None,
            case_sensitive: false,
            include_prose: false,
        },
        UiAction::PressEnter {
            block_slot: 3,
            pos_kind: BlockOffsetPos::Middle,
        },
        UiAction::SelectTab {
            pane_slot: 3,
            tab_slot: 0,
        },
        UiAction::AltLineCycle {
            block_seed: 0,
            text_seed: 4,
            forward: false,
        },
        UiAction::ToggleDualDialogue { block_seed: 6 },
        UiAction::EmacsPrefixChord(EmacsChord::KeepOnlyPane),
        UiAction::PublishWorkflow {
            toggle_mask: 6,
            override_format_slot: Some(4),
            submit: false,
            rkey_seed: 5488,
            outcome_kind: actions::PublishOutcomeKind::AllOk,
            edit_title_desc: true,
            set_post_url: true,
        },
        UiAction::CreateEntityViaAutocomplete {
            name_seed: 4,
            category_idx: 0,
        },
    ];
    run_swarm_trace(
        SwarmProfile::ScreenplayHeavy,
        1,
        &create_entity_substring_collision_trace,
        (&done, &acts, &cov, start, 3),
    );

    // 2. Shrunk 512-case counterexample from pbt_l1_screenplay_heavy:
    //    Re-saving an unchanged entity via EditOrAddEntity after autosave must preserve
    //    TabSaveState::Autosaved instead of falsely flipping the tab back to Dirty.
    let noop_entity_save_after_autosave_trace = vec![
        UiAction::NewTab,
        UiAction::EditOrAddEntity {
            target_seed: 0,
            new_name_seed: 4,
            category_idx: 0,
            alias_seed: Some(0),
            case_sensitive: false,
            include_prose: false,
        },
        UiAction::AdvanceClockMs(800),
        UiAction::EditOrAddEntity {
            target_seed: 0,
            new_name_seed: 4,
            category_idx: 0,
            alias_seed: Some(0),
            case_sensitive: false,
            include_prose: false,
        },
    ];
    run_swarm_trace(
        SwarmProfile::ScreenplayHeavy,
        1,
        &noop_entity_save_after_autosave_trace,
        (&done, &acts, &cov, start, 4),
    );

    // 3. Shrunk 512-case counterexample from pbt_l1_edit_and_kill_ring_heavy:
    //    EditorKillOp(CopyRegion / KillRegion / Yank) in WordStar mode must dispatch WordStar's
    //    SelCopy / SelCut / EditPaste slots rather than CUA Ctrl+C / Ctrl+X / Ctrl+V.
    let wordstar_kill_ring_yank_trace = vec![
        UiAction::MutateSetting(actions::TypoMutation::Keymap(folio_core::KeymapMode::WordStar)),
        UiAction::PositionCursorAndSelect {
            block_slot: 0,
            pos_kind: BlockOffsetPos::Start,
            motion: actions::SelectMotionKind::ChordCharForward,
        },
        UiAction::EditorKillOp(actions::KillOpKind::CopyRegion),
        UiAction::TriggerEnterBlockShortcut {
            block_slot: 0,
            trigger_idx: 1,
            via_keys: true,
        },
        UiAction::PositionCursorAndSelect {
            block_slot: 1,
            pos_kind: BlockOffsetPos::Start,
            motion: actions::SelectMotionKind::CharForward,
        },
        UiAction::EditorKillOp(actions::KillOpKind::Yank),
    ];
    run_swarm_trace(
        SwarmProfile::EditAndKillRingHeavy,
        3,
        &wordstar_kill_ring_yank_trace,
        (&done, &acts, &cov, start, 5),
    );

    // 4. Shrunk 512-case counterexample from pbt_l1_screenplay_heavy:
    //    Dispatching Ctrl+Shift+K while a keyboard-blocking overlay (CommandPalette) is open must
    //    never reach EditorSession::execute or wipe redo availability via break_undo_chain().
    let blocked_overlay_link_shortcut_preserves_redo_trace = vec![
        UiAction::EmacsPrefixChord(EmacsChord::NextTab),
        UiAction::PaletteHotkey(folio_ui::PaletteHotkey::AltX),
        UiAction::InsertBlock {
            position: actions::InsertPosition::Slot(1),
            block_type: folio_core::BlockType::Heading3,
        },
        UiAction::ContextUndo,
        UiAction::SelectionFormatOp {
            block_slot: 1,
            op: actions::SelectionFormatOpKind::ApplyLinkViaShortcut(2),
        },
    ];
    run_swarm_trace(
        SwarmProfile::ScreenplayHeavy,
        0,
        &blocked_overlay_link_shortcut_preserves_redo_trace,
        (&done, &acts, &cov, start, 5),
    );
}

#[test]
fn regression_closing_dirty_transcluded_child_tab_with_dont_save_reverts_parent() {
    let done = AtomicUsize::new(0);
    let acts = AtomicUsize::new(0);
    let cov = ActionCoverage::default();
    let start = Instant::now();

    // Shrunk counterexample from pbt_l1_balanced (async_interleave = true):
    // Editing an open transcluded target tab and immediately closing it with "Don't Save"
    // before the UI thread drains `WorkerEvent::WritebackReady` must revert referencing open
    // parents back to the saved disk file instead of leaving the discarded in-memory blocks.
    let closing_dirty_transcluded_child_tab_with_dont_save_trace = vec![
        UiAction::InsertTransclusion {
            insert_slot: 0,
            target: actions::TransclusionTargetChoice::OtherOpenOrFixture(1),
        },
        UiAction::OpenFixtureOrSaved(6),
        UiAction::InsertScriptBlock {
            kind: folio_core::ScriptElementKind::SceneHeading,
            text_seed: 0,
        },
        UiAction::CloseTabKeyboard,
        UiAction::OpenSearchPanel { replace: false },
    ];
    run_swarm_trace(
        SwarmProfile::Balanced,
        2,
        &closing_dirty_transcluded_child_tab_with_dont_save_trace,
        (&done, &acts, &cov, start, 2),
    );

    // Shrunk 512-case counterexample from pbt_l1_screenplay_heavy:
    // Inserting a transclusion whose target document contains screenplay blocks with hygiene
    // lints (such as consecutive spaces) must skip materialized transcluded blocks in both
    // `SpellWorker` incremental patching and `compute_script_lints_uncached`.
    let transcluded_script_lint_skip_trace = vec![
        UiAction::InsertScriptBlock {
            kind: folio_core::ScriptElementKind::Action,
            text_seed: 6,
        },
        UiAction::NewTab,
        UiAction::ApplySearchPreset(1),
        UiAction::SmartTab,
        UiAction::NewTab,
        UiAction::ActivateLink(actions::LinkActionChoice::FileUriFixture(3)),
        UiAction::SearchPreviewOverrideChanged(2),
        UiAction::RawEditLifecycle {
            block_slot: 5,
            kind: actions::RawEditKind::Table,
            edit_idx: 1,
            commit: true,
        },
        UiAction::InsertScriptBlock {
            kind: folio_core::ScriptElementKind::Parenthetical,
            text_seed: 2,
        },
        UiAction::EditDocumentMetadataField {
            field_idx: 3,
            value_idx: 3,
        },
        UiAction::PaletteRunCommand {
            cmd: folio_ui::PaletteCommandId::ToggleLibrary,
            via_search_submit: true,
        },
        UiAction::HoverLink(None),
        UiAction::ApplySearchPreset(2),
        UiAction::ToggleOutline,
        UiAction::InsertTransclusion {
            insert_slot: 2,
            target: actions::TransclusionTargetChoice::OtherOpenOrFixture(0),
        },
        UiAction::InsertEntityTag {
            name_seed: 2,
            display_seed: Some(2),
        },
    ];
    run_swarm_trace(
        SwarmProfile::ScreenplayHeavy,
        4,
        &transcluded_script_lint_skip_trace,
        (&done, &acts, &cov, start, 2),
    );
}
