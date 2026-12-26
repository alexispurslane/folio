//! Executes `UiAction`s identically on `FolioApp` and `ReferenceUiModel` for workspace,
//! editing, Search & Replace, Document Map, `WorkerEvent` drains, chrome, settings, and relaunch.

use crate::actions::{
    LinkActionChoice, PublishOutcomeKind, SimDropZone, TransclusionTargetChoice, TypoMutation,
    UiAction, UnsavedChoice,
};
use crate::executor_extended::execute_extended_action;
use crate::executor_interactive::{
    execute_citation_action, execute_keymap_and_kill_action, execute_markdown_and_raw_action,
    execute_spell_action,
};
use crate::executor_palette::execute_palette_action;
use crate::executor_screenplay::execute_screenwriting_action;
use crate::fixtures::{FixturePaths, PBT_TODAY_YMD, TEXT_SNIPPETS, boot_headless_app};
use crate::model::{
    ModelAtprotoAccount, ModelBlock, ModelBootState, ModelScannedPublication,
    PreCrashDocDurability, ReferenceUiModel,
};
use crate::oracles::{expected_reconciled_blocks_and_authors, verify_crash_durability_oracle};
use crate::search_model::{PREVIEW_OVERRIDES, SEARCH_PRESETS};
use crate::sub_driver::IcedSubscriptionDriver;
use folio_core::{BlockFlags, BlockType, DocPos, DocumentMetadataField, EditorCommand};
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoCredentials, LegacySessionCredentials, PathPattern,
    PublicationFormat, PublicationPublishResult, ScannedPublication,
};
use folio_integrations::firefox_sync::{FirefoxSyncCredentials, SyncEndpoints};
use folio_integrations::substack::{
    SubstackAccountConfig, SubstackPublishOutcome, SubstackPublication,
};
use folio_ui::app::{
    BlockFlagAction, FileMenuSubmenu, FocusDimmingChoice, FolioApp, FontChoice,
    HeadingAlignmentChoice, IntegrationsAction, LeftDrawer, Message, MetadataAction,
    PlacementChoice, RasterChoice, SearchPanelMode, ShortcutDispatch, StyleChoice, ThemeChoice,
    UnsavedDialogAction, map_global_shortcut,
};
use folio_ui::settings::{AppSettings, AuthorField, DocumentCitationSettings};
use folio_ui::{DocumentSignal, PaneId};
use iced::{Event, keyboard};
use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// Lightweight behavioral coverage counters verifying every action group is actively hit.
#[derive(Default)]
pub struct ActionCoverage {
    pub workspace: AtomicUsize,
    pub edit: AtomicUsize,
    pub search: AtomicUsize,
    pub keymap_kill: AtomicUsize,
    pub md_raw: AtomicUsize,
    pub spell: AtomicUsize,
    pub cite: AtomicUsize,
    pub doc_map: AtomicUsize,
    pub tick: AtomicUsize,
    pub palette: AtomicUsize,
    pub links: AtomicUsize,
    pub screenplay: AtomicUsize,
    pub chrome_relaunch: AtomicUsize,
}

impl ActionCoverage {
    pub fn summary(&self) -> String {
        format!(
            "ws={} edit={} search={} kill={} md_raw={} spell={} cite={} map={} tick={} palette={} links={} script={} chrome={}",
            self.workspace.load(Ordering::Relaxed),
            self.edit.load(Ordering::Relaxed),
            self.search.load(Ordering::Relaxed),
            self.keymap_kill.load(Ordering::Relaxed),
            self.md_raw.load(Ordering::Relaxed),
            self.spell.load(Ordering::Relaxed),
            self.cite.load(Ordering::Relaxed),
            self.doc_map.load(Ordering::Relaxed),
            self.tick.load(Ordering::Relaxed),
            self.palette.load(Ordering::Relaxed),
            self.links.load(Ordering::Relaxed),
            self.screenplay.load(Ordering::Relaxed),
            self.chrome_relaunch.load(Ordering::Relaxed),
        )
    }
}

pub struct StepHarness<'a, 'rt> {
    pub paths: &'a FixturePaths,
    pub coverage: &'a ActionCoverage,
    pub opened_external: &'a Arc<Mutex<Vec<String>>>,
    pub sub_driver: &'a RefCell<IcedSubscriptionDriver<'rt>>,
}

/// Returns `true` when this step requires settled worker state before running full oracles.
pub fn action_requires_settle(action: &UiAction, async_interleave: bool) -> bool {
    if !async_interleave {
        return true;
    }
    matches!(
        action,
        UiAction::DrainWorkerEvents
            | UiAction::SaveActiveToSlot(_)
            | UiAction::SaveActiveInPlace
            | UiAction::RecordPublishedPost { .. }
            | UiAction::RecordSubstackDraft { .. }
            | UiAction::AdvanceClockMs(_)
            | UiAction::SetAutosaveIoFailure(_)
            | UiAction::ExternalDiskModify { .. }
            | UiAction::ResolveExternalDiskConflict { .. }
            | UiAction::InsertTransclusion { .. }
            | UiAction::ReplaceTransclusion { .. }
            | UiAction::MutateExternalTransclusionFile { .. }
            | UiAction::CloseTabWithChoice { .. }
            | UiAction::RequestQuitWithChoice { .. }
            | UiAction::Relaunch { .. }
            | UiAction::OpenSearchPanel { .. }
            | UiAction::SetSearchMode(_)
            | UiAction::ApplySearchPreset(_)
            | UiAction::ToggleSearchRegex
            | UiAction::ToggleSearchExactCase
            | UiAction::StepSearchMatch { .. }
            | UiAction::FocusSearchMatchAt(_)
            | UiAction::ReplaceFocusedSearchMatch
            | UiAction::ReplaceAllSearchMatches
            | UiAction::IgnoreFocusedSearchMatch
            | UiAction::ClearIgnoredSearchMatches
            | UiAction::ApplySpellSuggestion { .. }
            | UiAction::AddWordToDictionary { .. }
            | UiAction::IgnoreWordInSession { .. }
            | UiAction::AutoCorrectFocusedIssue
            | UiAction::AutoCorrectAllIssues
            | UiAction::EditCitationModal { .. }
            | UiAction::ForgetCitationUrl(_)
            | UiAction::ForgetCitationDomain(_)
            | UiAction::SetDocCitationStyle(_)
            | UiAction::SetDocPlacement(_)
            | UiAction::ResetDocCitations
            | UiAction::PaletteRunCommand { .. }
            | UiAction::ActivateLink(_)
            | UiAction::RenameCharacter { .. }
            | UiAction::SetSearchBlockScope { .. }
            | UiAction::TogglePageBreaks
            | UiAction::EditTitlePage { .. }
            | UiAction::InsertEntityTag { .. }
            | UiAction::CreateEntityViaAutocomplete { .. }
            | UiAction::EditOrAddEntity { .. }
            | UiAction::SelectionFormatOp { .. }
            | UiAction::BlockExportOp { .. }
            | UiAction::StartAndCancelReplaceAll { .. }
            | UiAction::StartAndCancelSpellFixAll { .. }
            | UiAction::TypeSmartQuoteSnippet { .. }
            | UiAction::AppUpdateOp(_)
            | UiAction::SessionTimerOp(_)
            | UiAction::VideoFixtureOp(_)
            | UiAction::MotionOp(_)
            | UiAction::RemoveSubstackPublication(_)
            | UiAction::SubstackWizardOp(_)
            | UiAction::CorruptSidecarOnDisk { .. }
    )
}

pub fn execute_step(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    action: &UiAction,
) {
    let prev_seqs = model.doc_mutation_seqs();
    execute_step_inner(app, model, harness, action);
    if !matches!(
        action,
        UiAction::Relaunch { .. }
            | UiAction::RequestQuitWithChoice { .. }
            | UiAction::AdvanceClockMs(_)
            | UiAction::SetAutosaveIoFailure(_)
    ) {
        model.sync_edited_docs_after_step(&prev_seqs);
    }
}

fn execute_step_inner(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    action: &UiAction,
) {
    match action {
        UiAction::NewTab
        | UiAction::OpenFixtureOrSaved(_)
        | UiAction::OpenLargeFixture
        | UiAction::SelectTab { .. }
        | UiAction::CloseTab { .. }
        | UiAction::SaveActiveToSlot(_)
        | UiAction::SaveActiveInPlace
        | UiAction::RecordPublishedPost { .. }
        | UiAction::RecordSubstackDraft { .. }
        | UiAction::DragTab { .. }
        | UiAction::SplitPaneKeyboard { .. }
        | UiAction::FocusNextPane
        | UiAction::FocusPaneClick(_)
        | UiAction::NextTabKeyboard
        | UiAction::CloseTabKeyboard
        | UiAction::CloseCurrentPane(_)
        | UiAction::KeepOnlyCurrentPane(_) => {
            harness.coverage.workspace.fetch_add(1, Ordering::Relaxed);
            execute_workspace_action(app, model, harness.paths, action);
        }

        UiAction::TypeInBlock { .. }
        | UiAction::PressEnter { .. }
        | UiAction::PressBackspace { .. }
        | UiAction::ImeReplaceSurrounding { .. }
        | UiAction::InsertBlock { .. }
        | UiAction::ConvertBlock { .. }
        | UiAction::DuplicateBlock(_)
        | UiAction::DeleteBlock(_)
        | UiAction::MoveBlock { .. }
        | UiAction::MoveSelectedBlocks { .. }
        | UiAction::ConvertSelectedBlocks { .. }
        | UiAction::ConvertBlocksToMetadata { .. }
        | UiAction::ToggleBlockFlag { .. }
        | UiAction::AppendBlockComment { .. }
        | UiAction::EditBlockCommentTurn { .. }
        | UiAction::RemoveBlockComment { .. }
        | UiAction::InsertDocumentMetadata { .. }
        | UiAction::InsertTransclusion { .. }
        | UiAction::ReplaceTransclusion { .. }
        | UiAction::MutateExternalTransclusionFile { .. }
        | UiAction::EditDocumentMetadataField { .. }
        | UiAction::RefreshDocumentMetadataInferred
        | UiAction::ContextUndo
        | UiAction::ContextRedo => {
            harness.coverage.edit.fetch_add(1, Ordering::Relaxed);
            execute_editing_action(app, model, harness.paths, action);
        }

        UiAction::OpenSearchPanel { .. }
        | UiAction::SetSearchMode(_)
        | UiAction::ApplySearchPreset(_)
        | UiAction::ToggleSearchRegex
        | UiAction::ToggleSearchExactCase
        | UiAction::StepSearchMatch { .. }
        | UiAction::FocusSearchMatchAt(_)
        | UiAction::SearchPreviewOverrideChanged(_)
        | UiAction::ResetSearchPreviewOverride
        | UiAction::ReplaceFocusedSearchMatch
        | UiAction::ReplaceAllSearchMatches
        | UiAction::IgnoreFocusedSearchMatch
        | UiAction::ClearIgnoredSearchMatches => {
            harness.coverage.search.fetch_add(1, Ordering::Relaxed);
            execute_search_action(app, model, harness.sub_driver, action);
        }

        UiAction::EmacsPrefixChord(_)
        | UiAction::PositionCursorAndSelect { .. }
        | UiAction::EditorKillOp(_)
        | UiAction::UseKillRingPicker { .. }
        | UiAction::OpenUnicodePickerAndInsert { .. }
        | UiAction::ContextMenuOp(_)
        | UiAction::DeleteSelectedBlocks { .. } => {
            harness.coverage.keymap_kill.fetch_add(1, Ordering::Relaxed);
            execute_keymap_and_kill_action(app, model, action);
        }

        UiAction::TypeMarkdownPrefixShortcut { .. }
        | UiAction::TriggerEnterBlockShortcut { .. }
        | UiAction::ExitBlockNewline { .. }
        | UiAction::RawEditLifecycle { .. } => {
            harness.coverage.md_raw.fetch_add(1, Ordering::Relaxed);
            execute_markdown_and_raw_action(app, model, harness.sub_driver, action);
        }

        UiAction::ApplySpellSuggestion { .. }
        | UiAction::AddWordToDictionary { .. }
        | UiAction::IgnoreWordInSession { .. }
        | UiAction::StepSpellingIssue { .. }
        | UiAction::FocusSpellingIssueAt(_)
        | UiAction::AutoCorrectFocusedIssue
        | UiAction::AutoCorrectAllIssues
        | UiAction::TypePartialWordAndAcceptGhost { .. }
        | UiAction::StepGhostMinChars(_) => {
            harness.coverage.spell.fetch_add(1, Ordering::Relaxed);
            execute_spell_action(app, model, harness.sub_driver, action);
        }

        UiAction::TriggerCitationAutocomplete { .. }
        | UiAction::SlashConvert { .. }
        | UiAction::CtrlSlashConvert { .. }
        | UiAction::CtrlNInsertBelow { .. }
        | UiAction::CiteBookmarkKey(_)
        | UiAction::EditCitationModal { .. }
        | UiAction::ForgetCitationUrl(_)
        | UiAction::ForgetCitationDomain(_)
        | UiAction::SetDocCitationStyle(_)
        | UiAction::SetDocPlacement(_)
        | UiAction::ResetDocCitations
        | UiAction::SetDefaultCitationStyle(_)
        | UiAction::SetDefaultPlacement(_) => {
            harness.coverage.cite.fetch_add(1, Ordering::Relaxed);
            execute_citation_action(app, model, harness.sub_driver, action);
        }

        UiAction::ToggleDocumentMapSection(_)
        | UiAction::MoveDocumentMapBlocks { .. }
        | UiAction::ScrollActivePaneFromMap(_)
        | UiAction::WheelScrollActivePane(_)
        | UiAction::ScrubActivePaneFromMap(_)
        | UiAction::JumpToBlock(_) => {
            harness.coverage.doc_map.fetch_add(1, Ordering::Relaxed);
            execute_doc_map_action(app, model, action);
        }

        action if is_aux_action(action) => execute_aux_step(app, model, harness, action),

        action if is_extended_action(action) => {
            harness
                .coverage
                .chrome_relaunch
                .fetch_add(1, Ordering::Relaxed);
            execute_extended_action(app, model, harness, action);
        }

        _ => {
            harness
                .coverage
                .chrome_relaunch
                .fetch_add(1, Ordering::Relaxed);
            execute_chrome_and_relaunch_action(app, model, harness, action);
        }
    }
}

fn is_aux_action(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::DrainWorkerEvents
            | UiAction::PaletteHotkey(_)
            | UiAction::PaletteQueryAndNav { .. }
            | UiAction::PaletteRunCommand { .. }
            | UiAction::AdvancePaletteClockHours(_)
            | UiAction::HoverLink(_)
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
            | UiAction::MutateSetting(_)
    )
}

fn is_extended_action(action: &UiAction) -> bool {
    matches!(
        action,
        UiAction::TypeSmartQuoteSnippet { .. }
            | UiAction::SelectionFormatOp { .. }
            | UiAction::BlockExportOp { .. }
            | UiAction::AppUpdateOp(_)
            | UiAction::SessionTimerOp(_)
            | UiAction::VideoFixtureOp(_)
            | UiAction::MotionOp(_)
            | UiAction::RemoveSubstackPublication(_)
            | UiAction::SubstackWizardOp(_)
            | UiAction::StartAndCancelReplaceAll { .. }
            | UiAction::StartAndCancelSpellFixAll { .. }
            | UiAction::CorruptSidecarOnDisk { .. }
            | UiAction::ConcurrentEditBeforeWritebackDrain { .. }
    )
}

fn execute_aux_step(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    action: &UiAction,
) {
    match action {
        UiAction::DrainWorkerEvents => {
            harness.coverage.tick.fetch_add(1, Ordering::Relaxed);
            let _ = harness.sub_driver.borrow_mut().drain_ready(app);
        }
        UiAction::PaletteHotkey(_)
        | UiAction::PaletteQueryAndNav { .. }
        | UiAction::PaletteRunCommand { .. }
        | UiAction::AdvancePaletteClockHours(_) => {
            harness.coverage.palette.fetch_add(1, Ordering::Relaxed);
            execute_palette_action(app, model, action);
        }
        UiAction::HoverLink(choice) => {
            harness.coverage.links.fetch_add(1, Ordering::Relaxed);
            execute_hover_link_action(app, *choice);
        }
        UiAction::ActivateLink(choice) => {
            harness.coverage.links.fetch_add(1, Ordering::Relaxed);
            execute_activate_link_action(app, model, harness, *choice);
        }
        UiAction::InsertScriptBlock { .. }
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
        | UiAction::EditOrAddEntity { .. } => {
            harness.coverage.screenplay.fetch_add(1, Ordering::Relaxed);
            execute_screenwriting_action(app, model, harness.sub_driver, action);
        }
        UiAction::MutateSetting(m) => {
            harness
                .coverage
                .chrome_relaunch
                .fetch_add(1, Ordering::Relaxed);
            execute_typo_mutation(app, model, harness.sub_driver, *m);
        }
        _ => {}
    }
}

fn execute_workspace_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    action: &UiAction,
) {
    let pane_ids: Vec<PaneId> = app
        .inspect_ui_state()
        .panes
        .iter()
        .map(|p| p.pane_id)
        .collect();
    match action {
        UiAction::NewTab => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::NewTabInPane(focused));
            model.new_tab();
        }
        UiAction::OpenFixtureOrSaved(idx) => {
            let path = resolve_open_path(paths, *idx);
            let _ = app.open_file_in_focused_pane(path.clone());
            model.open_file(path);
        }
        UiAction::OpenLargeFixture => {
            if let Some(ref large) = paths.large_fixture {
                let _ = app.open_file_in_focused_pane(large.clone());
                model.open_file(large.clone());
            }
        }
        UiAction::SelectTab {
            pane_slot,
            tab_slot,
        } => {
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::SelectTab(pid, t_idx));
            model.select_tab(p_idx, t_idx);
        }
        UiAction::CloseTab {
            pane_slot,
            tab_slot,
        } => {
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::CloseTab(pid, t_idx));
            finish_possible_unsaved_close_dialog(
                app,
                model,
                paths,
                (p_idx, t_idx),
                UnsavedChoice::DontSave,
            );
        }
        UiAction::SaveActiveToSlot(slot) => {
            let path = paths.save_paths[slot % paths.save_paths.len()].clone();
            app.save_active_document_to_path(path.clone())
                .expect("save active doc to .md slot");
            model.save_active_to(path);
        }
        UiAction::SaveActiveInPlace => execute_save_active_in_place(app, model, paths),
        UiAction::RecordPublishedPost {
            pub_slot,
            rkey_seed,
        } => execute_record_published_post(app, model, *pub_slot, *rkey_seed),
        UiAction::RecordSubstackDraft {
            pub_slot,
            draft_seed,
        } => execute_record_substack_draft(app, model, *pub_slot, *draft_seed),
        UiAction::DragTab {
            from_pane_slot,
            from_tab_slot,
            to_pane_slot,
            zone,
        } => {
            execute_drag_tab_action(
                app,
                model,
                &pane_ids,
                (*from_pane_slot, *from_tab_slot, *to_pane_slot, *zone),
            );
        }
        UiAction::SplitPaneKeyboard { .. }
        | UiAction::FocusNextPane
        | UiAction::FocusPaneClick(_)
        | UiAction::NextTabKeyboard
        | UiAction::CloseTabKeyboard
        | UiAction::CloseCurrentPane(_)
        | UiAction::KeepOnlyCurrentPane(_) => {
            execute_pane_nav_action(app, model, paths, &pane_ids, action);
        }
        _ => {}
    }
}

pub(crate) fn effective_allows_pane_splitting(app: &FolioApp) -> bool {
    let sz = app.window_size();
    let safe = app.safe_insets();
    let eff_w = (sz.width - safe.horizontal_total()).max(280.0);
    let eff_h = (sz.height - safe.vertical_total()).max(220.0);
    eff_w >= 480.0 && eff_h >= 520.0
}

fn execute_pane_nav_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    pane_ids: &[PaneId],
    action: &UiAction,
) {
    match action {
        UiAction::SplitPaneKeyboard { vertical } => {
            let focused = app.workspace.focused_pane;
            let command = if *vertical {
                EditorCommand::SplitPaneRight
            } else {
                EditorCommand::SplitPaneBelow
            };
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command,
            }));
            if effective_allows_pane_splitting(app) {
                model.split_focused_keyboard(*vertical);
            }
        }
        UiAction::FocusNextPane => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::FocusNextPane,
            }));
            model.focus_next_pane();
        }
        UiAction::FocusPaneClick(slot) => {
            let p_idx = slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let _ = app.update(Message::Document(DocumentSignal::Focused {
                pane_id: pid.0,
            }));
            model.focus_pane(p_idx);
        }
        UiAction::NextTabKeyboard => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::NextTab,
            }));
            model.next_tab_in_focused_pane();
        }
        UiAction::CloseTabKeyboard => {
            let focused = app.workspace.focused_pane;
            let p_idx = model.focused_pane_dfs_idx();
            let t_idx = app
                .workspace
                .active_tab_index_of(focused)
                .unwrap_or(0);
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::CloseTab,
            }));
            finish_possible_unsaved_close_dialog(
                app,
                model,
                paths,
                (p_idx, t_idx),
                UnsavedChoice::DontSave,
            );
        }
        UiAction::CloseCurrentPane(choice) => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::ClosePane,
            }));
            finish_possible_unsaved_pane_close_dialog(
                app,
                model,
                paths,
                PaneCloseKind::ClosePane,
                *choice,
            );
        }
        UiAction::KeepOnlyCurrentPane(choice) => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::KeepOnlyPane,
            }));
            finish_possible_unsaved_pane_close_dialog(
                app,
                model,
                paths,
                PaneCloseKind::KeepOnlyPane,
                *choice,
            );
        }
        _ => {}
    }
}

fn execute_record_published_post(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    pub_slot: usize,
    rkey_seed: u32,
) {
    let link = build_test_published_post_link(pub_slot, rkey_seed);
    if let Some(app_doc_id) = app.inspect_ui_state().active_doc_id {
        app.record_published_post(app_doc_id, link.clone());
    }
    let model_doc_id = model.active_doc_id();
    model.record_published_post(model_doc_id, link);
}

fn build_test_published_post_link(
    pub_slot: usize,
    rkey_seed: u32,
) -> folio_core::PublishedPostLink {
    let (pub_rkey, format, has_greengale) = match pub_slot % 3 {
        0 => ("pub-leaflet", "leaflet", false),
        1 => ("pub-offprint", "offprint", false),
        _ => ("pub-greengale", "greengale", true),
    };
    let rkey = format!("3l{:011x}", u64::from(rkey_seed) + 1);
    let publication_uri = format!("at://did:plc:folio-pbt/site.standard.publication/{pub_rkey}");
    let document_uri = format!("at://did:plc:folio-pbt/site.standard.document/{rkey}");
    let greengale_uri =
        has_greengale.then(|| format!("at://did:plc:folio-pbt/app.greengale.document/{rkey}"));
    folio_core::PublishedPostLink {
        publication_uri,
        document_uri,
        rkey: rkey.clone(),
        path: format!("/{rkey}"),
        format: format.to_owned(),
        published_at: "2026-12-13T12:00:00Z".to_owned(),
        updated_at: format!("2026-12-13T12:00:{:02}Z", rkey_seed % 60),
        greengale_uri,
    }
}

fn execute_record_substack_draft(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    pub_slot: usize,
    draft_seed: u32,
) {
    let link = build_test_substack_draft_link(pub_slot, draft_seed);
    if let Some(app_doc_id) = app.inspect_ui_state().active_doc_id {
        app.record_substack_draft(app_doc_id, link.clone());
    }
    let model_doc_id = model.active_doc_id();
    model.record_substack_draft(model_doc_id, link);
}

fn build_test_substack_draft_link(
    pub_slot: usize,
    draft_seed: u32,
) -> folio_core::SubstackDraftLink {
    let publication_url = match pub_slot % 2 {
        0 => "https://alexis.substack.com".to_owned(),
        _ => "https://essays.example.org".to_owned(),
    };
    let draft_id = format!("{}", 100_000 + u64::from(draft_seed));
    let draft_url = format!("{publication_url}/publish/post/{draft_id}");
    folio_core::SubstackDraftLink {
        publication_url,
        draft_id,
        draft_url,
        post_url: None,
        created_at: "2026-12-13T12:00:00Z".to_owned(),
        updated_at: format!("2026-12-13T12:00:{:02}Z", draft_seed % 60),
    }
}

fn execute_save_active_in_place(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
) {
    if let Some(existing_path) = model.active_doc().path.clone() {
        let _ = app.update(Message::SaveActiveDocument);
        model.save_active_to(existing_path);
    } else {
        let path = paths.save_paths[0].clone();
        app.save_active_document_to_path(path.clone())
            .expect("save untitled doc to fallback slot");
        model.save_active_to(path);
    }
}

fn resolve_open_path(paths: &FixturePaths, idx: usize) -> std::path::PathBuf {
    if idx < paths.fixtures.len() {
        paths.fixtures[idx].clone()
    } else {
        let save_p = &paths.save_paths[(idx - paths.fixtures.len()) % paths.save_paths.len()];
        if save_p.exists() {
            save_p.clone()
        } else {
            paths.fixtures[idx % paths.fixtures.len()].clone()
        }
    }
}

fn execute_drag_tab_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    pane_ids: &[PaneId],
    drag: (usize, usize, usize, SimDropZone),
) {
    let (from_pane_slot, from_tab_slot, to_pane_slot, zone) = drag;
    let fp_idx = from_pane_slot % pane_ids.len();
    let tp_idx = to_pane_slot % pane_ids.len();
    let from_pid = pane_ids[fp_idx];
    let to_pid = pane_ids[tp_idx];
    let tabs_len = app
        .workspace
        .tabs_of(from_pid)
        .map_or(1, |t| t.len())
        .max(1);
    let ft_idx = from_tab_slot % tabs_len;
    let title = app
        .workspace
        .tabs_of(from_pid)
        .and_then(|t| t.get(ft_idx))
        .map(|t| t.title.clone())
        .unwrap_or_default();

    let _ = app.update(Message::TabDragStart(from_pid, ft_idx, title));
    let split_allowed = effective_allows_pane_splitting(app);
    if !split_allowed || (pane_ids.len() == 1 && tabs_len <= 1) {
        assert!(
            !app.inspect_ui_state().overlays.is_dragging_tab,
            "lone or phone-layout tab drag must NOT activate dragging_tab"
        );
    }
    let _ = app.update(Message::TabHoverDrop(Some((to_pid, zone.to_drop_zone()))));
    let _ = app.update(Message::TabDropOn(to_pid, zone.to_drop_zone()));
    if split_allowed {
        model.drag_tab(fp_idx, ft_idx, tp_idx, zone);
    } else {
        model.select_tab(fp_idx, ft_idx);
    }
}

fn execute_editing_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    action: &UiAction,
) {
    let doc_id = model.active_doc_id();
    match action {
        UiAction::TypeInBlock {
            block_slot,
            pos_kind,
            snippet_idx,
        } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let block = &model.active_doc().blocks[b_idx];
            if !block.is_text_editable() {
                return;
            }
            let offset = pos_kind.byte_offset(&block.text);
            let snippet = TEXT_SNIPPETS[snippet_idx % TEXT_SNIPPETS.len()];
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            app.type_in_block_at(tree_idx, offset, snippet);
            if let Some((uid, range)) = model.active_doc_mut().type_in_block(b_idx, offset, snippet)
            {
                model
                    .search
                    .adjust_ignores_for_block_edit(doc_id, uid, range, snippet.len());
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::PressEnter {
            block_slot,
            pos_kind,
        } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let block = &model.active_doc().blocks[b_idx];
            if matches!(
                block.kind,
                BlockType::Table | BlockType::Image | BlockType::Video | BlockType::Transclusion
            ) {
                return;
            }
            let offset = pos_kind.byte_offset(&block.text);
            let old_uid = block.uid;
            let allows_nl = block.allows_internal_newlines();
            let before_blocks = model.active_doc().blocks.clone();
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            app.press_enter_at(tree_idx, offset);
            let _ = model.active_doc_mut().press_enter(b_idx, offset);
            if allows_nl {
                model
                    .search
                    .adjust_ignores_for_block_edit(doc_id, old_uid, offset..offset, 1);
            } else {
                sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
            }
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::PressBackspace {
            block_slot,
            pos_kind,
        } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let block = &model.active_doc().blocks[b_idx];
            if matches!(
                block.kind,
                BlockType::Table | BlockType::Image | BlockType::Video | BlockType::Transclusion
            ) {
                return;
            }
            let offset = pos_kind.byte_offset(&block.text);
            let old_uid = block.uid;
            let prev_char = if offset > 0 {
                block.text[..offset]
                    .char_indices()
                    .next_back()
                    .map_or(0, |(i, _)| i)
            } else {
                0
            };
            let before_blocks = model.active_doc().blocks.clone();
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            app.press_backspace_at(tree_idx, offset);
            if model
                .active_doc_mut()
                .press_backspace(b_idx, offset)
                .is_some()
            {
                if offset > 0 {
                    model.search.adjust_ignores_for_block_edit(
                        doc_id,
                        old_uid,
                        prev_char..offset,
                        0,
                    );
                } else {
                    sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
                }
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::ImeReplaceSurrounding {
            delete_before_chars,
            delete_after_chars,
            text,
        } => execute_ime_replace_surrounding(
            app,
            model,
            doc_id,
            (*delete_before_chars, *delete_after_chars),
            text,
        ),
        UiAction::InsertBlock { .. }
        | UiAction::ConvertBlock { .. }
        | UiAction::DuplicateBlock(_)
        | UiAction::DeleteBlock(_)
        | UiAction::MoveBlock { .. }
        | UiAction::MoveSelectedBlocks { .. }
        | UiAction::ConvertSelectedBlocks { .. }
        | UiAction::ConvertBlocksToMetadata { .. }
        | UiAction::ToggleBlockFlag { .. }
        | UiAction::AppendBlockComment { .. }
        | UiAction::EditBlockCommentTurn { .. }
        | UiAction::RemoveBlockComment { .. } => {
            execute_block_structure_action(app, model, action, doc_id)
        }
        UiAction::InsertDocumentMetadata { .. }
        | UiAction::EditDocumentMetadataField { .. }
        | UiAction::RefreshDocumentMetadataInferred => {
            execute_document_metadata_action(app, model, action);
        }
        UiAction::InsertTransclusion { .. }
        | UiAction::ReplaceTransclusion { .. }
        | UiAction::MutateExternalTransclusionFile { .. } => {
            execute_transclusion_action(app, model, paths, action);
        }
        UiAction::ContextUndo => execute_context_undo_redo(app, model, doc_id, true),
        UiAction::ContextRedo => execute_context_undo_redo(app, model, doc_id, false),
        _ => {}
    }
}

fn execute_ime_replace_surrounding(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    doc_id: usize,
    delete_chars: (usize, usize),
    text: &str,
) {
    let (delete_before_chars, delete_after_chars) = delete_chars;
    let Some((tree_cursor, tree_mark)) = app.active_tab_cursor_and_mark() else {
        return;
    };
    let Some(logical_block) = model.tree_to_logical_block_idx(tree_cursor.block) else {
        return;
    };
    if tree_mark.is_some_and(|m| m.block != tree_cursor.block) {
        return;
    }
    let sel_range = match tree_mark {
        Some(m) => {
            let lo = m.offset.min(tree_cursor.offset);
            let hi = m.offset.max(tree_cursor.offset);
            lo..hi
        }
        None => tree_cursor.offset..tree_cursor.offset,
    };
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id: app.workspace.focused_pane.0,
        event: folio_ui::doc_widget::DocumentImeEvent::ReplaceSurrounding {
            delete_before_chars,
            delete_after_chars,
            text: text.to_owned(),
        },
    }));
    if let Some((uid, replaced_range, inserted_len)) = model
        .active_doc_mut()
        .ime_replace_surrounding(logical_block, sel_range, delete_chars, text)
    {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, replaced_range, inserted_len);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn execute_context_undo_redo(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    doc_id: usize,
    is_undo: bool,
) {
    if app
        .active_tab_cursor_and_mark()
        .is_some_and(|(c, _)| model.tree_to_logical_block_idx(c.block).is_none())
    {
        return;
    }
    let before_blocks = model.active_doc().blocks.clone();
    let msg = if is_undo {
        Message::ContextUndo
    } else {
        Message::ContextRedo
    };
    let _ = app.update(msg);
    let ok = if is_undo {
        model.active_doc_mut().undo()
    } else {
        model.active_doc_mut().redo()
    };
    if ok {
        sync_model_ignores_after_block_snapshot_transition(model, doc_id, &before_blocks);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

/// Drops model search ignores for every block in `before` that was removed or whose
/// `(kind, text)` changed structurally, mirroring `DocumentBuffer`'s `BlockRemoved` contract.
pub fn sync_model_ignores_after_structural_change(
    model: &mut ReferenceUiModel,
    doc_id: usize,
    before: &[crate::model::ModelBlock],
) {
    let after = &model.active_doc().blocks;
    let after_by_uid: std::collections::HashMap<u64, (BlockType, &str)> = after
        .iter()
        .map(|b| (b.uid, (b.kind, b.text.as_str())))
        .collect();
    let pruned: Vec<u64> = before
        .iter()
        .filter_map(|b| {
            let unchanged = after_by_uid
                .get(&b.uid)
                .is_some_and(|&(k, t)| k == b.kind && t == b.text.as_str());
            (!unchanged).then_some(b.uid)
        })
        .collect();
    for uid in pruned {
        model.search.remove_ignores_for_uid(doc_id, uid);
    }
}

pub fn sync_model_ignores_after_block_snapshot_transition(
    model: &mut ReferenceUiModel,
    doc_id: usize,
    before: &[crate::model::ModelBlock],
) {
    let after = &model.active_doc().blocks;
    if before.len() != after.len() {
        sync_model_ignores_after_structural_change(model, doc_id, before);
        return;
    }
    let after_uids: std::collections::HashSet<u64> = after.iter().map(|b| b.uid).collect();
    let mut edits = Vec::new();
    let mut structural = Vec::new();
    for (a, b) in before.iter().zip(after.iter()) {
        if a.uid != b.uid {
            if !after_uids.contains(&a.uid) {
                structural.push(a.uid);
            }
            continue;
        }
        if a.kind != b.kind {
            structural.push(a.uid);
        } else if a.text != b.text {
            let (s, old_e, new_len) = minimal_byte_diff(&a.text, &b.text);
            edits.push((a.uid, s..old_e, new_len));
        }
    }
    for uid in structural {
        model.search.remove_ignores_for_uid(doc_id, uid);
    }
    for (uid, range, ins_len) in edits {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, range, ins_len);
    }
}

fn minimal_byte_diff(old: &str, new: &str) -> (usize, usize, usize) {
    let ob = old.as_bytes();
    let nb = new.as_bytes();
    let mut prefix = 0usize;
    let min_len = ob.len().min(nb.len());
    while prefix < min_len && ob[prefix] == nb[prefix] {
        prefix += 1;
    }
    while prefix > 0 && (!old.is_char_boundary(prefix) || !new.is_char_boundary(prefix)) {
        prefix -= 1;
    }
    let mut suffix = 0usize;
    let rem = min_len - prefix;
    while suffix < rem && ob[ob.len() - 1 - suffix] == nb[nb.len() - 1 - suffix] {
        suffix += 1;
    }
    while suffix > 0
        && (!old.is_char_boundary(ob.len() - suffix) || !new.is_char_boundary(nb.len() - suffix))
    {
        suffix -= 1;
    }
    (prefix, ob.len() - suffix, nb.len() - prefix - suffix)
}

fn execute_convert_selected_blocks(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    doc_id: usize,
    selection_mask: u8,
    target: BlockType,
) {
    let pane_id = app.workspace.focused_pane;
    let b_count = model.active_doc().blocks.len();
    if b_count == 0 {
        return;
    }
    let max_bits = b_count.min(8);
    let mut indices: Vec<usize> = (0..max_bits)
        .filter(|bit| (selection_mask & (1u8 << bit)) != 0)
        .collect();
    if indices.is_empty() {
        indices.push(0);
    }
    let non_trans: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|&i| model.active_doc().blocks[i].kind != BlockType::Transclusion)
        .collect();
    if non_trans.is_empty() {
        return;
    }
    let tree_indices: Vec<usize> = indices
        .iter()
        .flat_map(|&i| model.logical_to_tree_block_span(i))
        .collect();
    let before_blocks = model.active_doc().blocks.clone();
    app.select_blocks_in_active_pane(&tree_indices);
    let _ = app.update(Message::BlockMenuConvert(pane_id, tree_indices[0], target));
    model.record_block_type_usage(target);
    let _ = model.active_doc_mut().convert_blocks(&non_trans, target);
    sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_block_structure_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
    doc_id: usize,
) {
    match action {
        UiAction::InsertBlock {
            position,
            block_type,
        } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len();
            let insert_at = position.resolve(b_count);
            let tree_insert_at = model.logical_to_tree_gap_idx(insert_at);
            let _ = app.update(Message::InsertBlockType(pane_id, tree_insert_at, *block_type));
            model.record_block_type_usage(*block_type);
            let _ = model
                .active_doc_mut()
                .insert_block_at(insert_at, *block_type, "");
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::ConvertBlock { block_slot, target } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let is_trans = model.active_doc().blocks[b_idx].kind == BlockType::Transclusion;
            if is_trans {
                return;
            }
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let before_blocks = model.active_doc().blocks.clone();
            let _ = app.update(Message::BlockMenuConvert(pane_id, tree_idx, *target));
            model.record_block_type_usage(*target);
            model.active_doc_mut().convert_block(b_idx, *target);
            sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::ConvertSelectedBlocks {
            selection_mask,
            target,
        } => execute_convert_selected_blocks(app, model, doc_id, *selection_mask, *target),
        UiAction::ConvertBlocksToMetadata {
            selection_mask,
            confirm,
            toggle_count,
        } => {
            execute_convert_blocks_to_metadata(
                app,
                model,
                doc_id,
                (*selection_mask, *confirm, *toggle_count),
            );
        }
        UiAction::DuplicateBlock(slot) => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = slot % b_count;
            let is_trans = model.active_doc().blocks[b_idx].kind == BlockType::Transclusion;
            if is_trans {
                return;
            }
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let _ = app.update(Message::BlockMenuDuplicate(pane_id, tree_idx));
            model.active_doc_mut().duplicate_block(b_idx);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::DeleteBlock(slot) => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = slot % b_count;
            let span = model.logical_to_tree_block_span(b_idx);
            if span.len() > 1 {
                let full_span: Vec<usize> = span.clone().collect();
                app.select_blocks_in_active_pane(&full_span);
            }
            let _ = app.update(Message::BlockMenuDelete(pane_id, span.start));
            let _ = model.active_doc_mut().delete_blocks(&[b_idx]);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        UiAction::MoveBlock { from_slot, to_slot } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let from = from_slot % b_count;
            let to = to_slot % b_count;
            let gap = if to > from { to + 1 } else { to };
            let tree_from: Vec<usize> = model.logical_to_tree_block_span(from).collect();
            let tree_gap = model.logical_to_tree_gap_idx(gap);
            app.drag_blocks_to_gap_in_active_pane(&tree_from, tree_gap);
            if model.active_doc_mut().move_block(from, to) {
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::MoveSelectedBlocks {
            selection_mask,
            gap_slot,
        } => {
            let b_count = model.active_doc().blocks.len();
            if b_count <= 1 {
                return;
            }
            let max_bits = b_count.min(8);
            let mut indices: Vec<usize> = (0..max_bits)
                .filter(|bit| (selection_mask & (1u8 << bit)) != 0)
                .collect();
            if indices.len() < 2 {
                indices = vec![0, (b_count - 1).min(2)];
                indices.sort_unstable();
                indices.dedup();
            }
            let gap = gap_slot % (b_count + 1);
            let tree_indices: Vec<usize> = indices
                .iter()
                .flat_map(|&i| model.logical_to_tree_block_span(i))
                .collect();
            let tree_gap = model.logical_to_tree_gap_idx(gap);
            app.drag_blocks_to_gap_in_active_pane(&tree_indices, tree_gap);
            if model.active_doc_mut().move_blocks(&indices, gap) {
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::ToggleBlockFlag { .. }
        | UiAction::AppendBlockComment { .. }
        | UiAction::EditBlockCommentTurn { .. }
        | UiAction::RemoveBlockComment { .. } => {
            execute_block_flag_action(app, model, action);
        }
        _ => {}
    }
}

fn block_flag_from_toggle_idx(flag_idx: usize) -> BlockFlags {
    match flag_idx % 6 {
        0 => BlockFlags::TODO,
        1 => BlockFlags::CRITIQUE,
        2 => BlockFlags::SYNOPSIS,
        3 => BlockFlags::OMITTED,
        4 => BlockFlags::ALT,
        _ => BlockFlags::TODO.with(BlockFlags::CRITIQUE),
    }
}

fn block_flag_from_comment_idx(flag_idx: usize) -> BlockFlags {
    match flag_idx % 5 {
        0 => BlockFlags::TODO,
        1 => BlockFlags::CRITIQUE,
        2 => BlockFlags::SYNOPSIS,
        3 => BlockFlags::OMITTED,
        _ => BlockFlags::ALT,
    }
}

fn execute_block_flag_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
) {
    match *action {
        UiAction::ToggleBlockFlag {
            block_slot,
            flag_idx,
        } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let flag = block_flag_from_toggle_idx(flag_idx);
            let _ = app.update(Message::BlockFlag(BlockFlagAction::ToggleFlag {
                pane_id,
                block_idx: tree_idx,
                flag,
            }));
            let _ = model.active_doc_mut().toggle_block_flag(b_idx, flag);
        }
        UiAction::AppendBlockComment {
            block_slot,
            flag_idx,
            author_idx,
            text_idx,
        } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let flag = block_flag_from_comment_idx(flag_idx);
            // 0 = leave pre-filled Settings author untouched, 1 = explicit override,
            // 2 = explicit override, 3 = explicitly clear to anonymous.
            let author_action: Option<&str> = match author_idx % 4 {
                0 => None,
                1 => Some("Editor"),
                2 => Some("Alexis Purslane"),
                _ => Some(""),
            };
            let long_rope_note: String = "Tighten the argument across this section. ".repeat(60);
            let note: &str = match text_idx % 4 {
                0 => "Check primary source",
                1 => "Line one\nLine two --> keep",
                2 => "Clarify transition",
                _ => long_rope_note.as_str(),
            };
            let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
                pane_id,
                block_idx: tree_idx,
                comment_idx: None,
                default_flags: flag,
            }));
            if let Some(a) = author_action {
                let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentAuthorChanged(
                    a.to_owned(),
                )));
            }
            let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
                note.to_owned(),
            )));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
            let expected_author: Option<String> = match author_action {
                None => model
                    .settings
                    .author
                    .default_comment_author_opt()
                    .map(str::to_owned),
                Some(raw) => {
                    let t = raw.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                }
            };
            let _ = model.active_doc_mut().push_block_comment(
                b_idx,
                flag,
                expected_author.as_deref(),
                note,
            );
        }
        UiAction::EditBlockCommentTurn {
            block_slot,
            turn_slot,
            author_idx,
            text_idx,
        } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let c_len = model.active_doc().blocks[b_idx].annotations.comments().len();
            if c_len == 0 {
                return;
            }
            let c_idx = turn_slot % c_len;
            let flags = model.active_doc().blocks[b_idx].annotations.comments()[c_idx].flags;
            let author: Option<&str> = match author_idx % 3 {
                0 => None,
                1 => Some("Reviewer"),
                _ => Some("Dr: K"),
            };
            let note: &str = match text_idx % 4 {
                0 => "Revised turn one.",
                1 => "Updated line one\nUpdated line two.",
                2 => "Confirmed fix.",
                _ => "   ",
            };
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
                pane_id,
                block_idx: tree_idx,
                comment_idx: None,
                default_flags: flags,
            }));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::EditChainTurn(c_idx)));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentAuthorChanged(
                author.unwrap_or("").to_owned(),
            )));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
                note.to_owned(),
            )));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
            let _ = model
                .active_doc_mut()
                .replace_block_comment(b_idx, c_idx, author, note);
        }
        UiAction::RemoveBlockComment { block_slot } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            if model.active_doc().blocks[b_idx].annotations.comments().is_empty() {
                return;
            }
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let flags = model.active_doc().blocks[b_idx].annotations.comments()[0].flags;
            let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
                pane_id,
                block_idx: tree_idx,
                comment_idx: None,
                default_flags: flags,
            }));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteChainTurn(0)));
            let _ = app.update(Message::BlockFlag(BlockFlagAction::CloseCommentEditor));
            let _ = model.active_doc_mut().remove_block_comment(b_idx, 0);
        }
        _ => {}
    }
}

fn execute_convert_blocks_to_metadata(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    doc_id: usize,
    (selection_mask, confirm, toggle_count): (u8, bool, u8),
) {
    let pane_id = app.workspace.focused_pane;
    let b_count = model.active_doc().blocks.len();
    if b_count == 0 {
        return;
    }
    let max_bits = b_count.min(4);
    let mut indices: Vec<usize> = (0..max_bits)
        .filter(|bit| (selection_mask & (1u8 << bit)) != 0)
        .collect();
    if indices.is_empty() {
        indices.push(0);
    }
    let had_meta = model.active_doc().has_metadata_block();
    let before_blocks = model.active_doc().blocks.clone();
    let tree_indices: Vec<usize> = indices
        .iter()
        .map(|&i| model.logical_to_tree_block_idx(i))
        .collect();
    if tree_indices.len() > 1 {
        app.select_blocks_in_active_pane(&tree_indices);
    }
    let _ = app.update(Message::BlockMenuConvert(
        pane_id,
        tree_indices[0],
        BlockType::DocumentMetadata,
    ));
    if had_meta {
        assert!(
            !app.is_confirm_convert_to_metadata_open(),
            "ConvertBlocksToMetadata must not open popup when singleton DocumentMetadata exists"
        );
        return;
    }
    assert!(
        app.is_confirm_convert_to_metadata_open(),
        "BlockMenuConvert(..., DocumentMetadata) must open confirmation popup first"
    );
    assert_eq!(
        app.confirm_convert_to_metadata_selected_yes(),
        Some(true),
        "confirmation popup must pre-select Yes"
    );
    let mut selected_yes = true;
    for _ in 0..(toggle_count % 3) {
        let _ = app.update(Message::ToggleConvertToMetadataChoice);
        selected_yes = !selected_yes;
        assert_eq!(
            app.confirm_convert_to_metadata_selected_yes(),
            Some(selected_yes)
        );
    }
    if confirm {
        if toggle_count.is_multiple_of(2) {
            if !selected_yes {
                let _ = app.update(Message::ToggleConvertToMetadataChoice);
            }
            let _ = app.update(Message::SubmitConvertToMetadataChoice);
        } else {
            let _ = app.update(Message::ConfirmConvertToMetadata);
        }
        assert!(!app.is_confirm_convert_to_metadata_open());
        if model.active_doc_mut().replace_blocks_with_metadata(&indices) {
            model.record_block_type_usage(BlockType::DocumentMetadata);
            sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
    } else {
        if !toggle_count.is_multiple_of(2) {
            if selected_yes {
                let _ = app.update(Message::ToggleConvertToMetadataChoice);
            }
            let _ = app.update(Message::SubmitConvertToMetadataChoice);
        } else {
            let _ = app.update(Message::CancelConvertToMetadata);
        }
        assert!(!app.is_confirm_convert_to_metadata_open());
    }
}

fn resolve_transclusion_choice(
    model: &ReferenceUiModel,
    paths: &FixturePaths,
    choice: TransclusionTargetChoice,
) -> Option<std::path::PathBuf> {
    match choice {
        TransclusionTargetChoice::PlainDisk => Some(paths.transclusion_plain.clone()),
        TransclusionTargetChoice::NestedDisk => Some(paths.transclusion_nested.clone()),
        TransclusionTargetChoice::MissingDisk => Some(paths.transclusion_missing.clone()),
        TransclusionTargetChoice::OtherOpenOrFixture(slot) => {
            let active_id = model.active_doc_id();
            let other_open: Vec<std::path::PathBuf> = model
                .live_open_doc_ids()
                .into_iter()
                .filter(|&id| id != active_id)
                .filter_map(|id| model.docs.get(&id).and_then(|d| d.path.clone()))
                .collect();
            if !other_open.is_empty() {
                Some(other_open[slot % other_open.len()].clone())
            } else {
                Some(paths.fixtures[slot % paths.fixtures.len()].clone())
            }
        }
        TransclusionTargetChoice::ActiveSelf => model
            .active_doc()
            .path
            .clone()
            .or_else(|| Some(paths.transclusion_plain.clone())),
        TransclusionTargetChoice::CancelDialog => None,
    }
}

fn execute_transclusion_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    action: &UiAction,
) {
    match *action {
        UiAction::InsertTransclusion {
            insert_slot,
            target,
        } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len();
            let has_meta = model
                .active_doc()
                .blocks
                .first()
                .is_some_and(|b| b.kind == BlockType::DocumentMetadata);
            let min_idx = usize::from(has_meta);
            let insert_at = min_idx + (insert_slot % (b_count + 1 - min_idx).max(1));
            let tree_insert_at = model.logical_to_tree_gap_idx(insert_at);
            let picked = resolve_transclusion_choice(model, paths, target);
            let hook_path = picked.clone();
            app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || {
                hook_path.clone()
            })));
            let _ = app.update(Message::InsertBlockType(
                pane_id,
                tree_insert_at,
                BlockType::Transclusion,
            ));
            app.set_transclusion_picker_override_for_tests(None);

            if let Some(chosen_path) = picked {
                let parent_path = model.active_doc().path.clone();
                let rel_target = folio_core::relative_or_absolute_transclusion_target(
                    &chosen_path,
                    parent_path.as_deref(),
                );
                let formatted = folio_core::format_transclusion_markdown(&rel_target);
                model.record_block_type_usage(BlockType::Transclusion);
                let _ = model
                    .active_doc_mut()
                    .insert_block_at(insert_at, BlockType::Transclusion, &formatted);
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::ReplaceTransclusion { block_slot, target } => {
            let trans_indices: Vec<usize> = model
                .active_doc()
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(idx, b)| (b.kind == BlockType::Transclusion).then_some(idx))
                .collect();
            if trans_indices.is_empty() {
                return;
            }
            let block_idx = trans_indices[block_slot % trans_indices.len()];
            let tree_idx = model.logical_to_tree_block_idx(block_idx);
            let pane_id = app.workspace.focused_pane;
            let picked = resolve_transclusion_choice(model, paths, target);
            let hook_path = picked.clone();
            app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || {
                hook_path.clone()
            })));
            let _ = app.update(Message::ReplaceTransclusionBlock(pane_id, tree_idx));
            app.set_transclusion_picker_override_for_tests(None);

            if let Some(chosen_path) = picked {
                let parent_path = model.active_doc().path.clone();
                let rel_target = folio_core::relative_or_absolute_transclusion_target(
                    &chosen_path,
                    parent_path.as_deref(),
                );
                let _ = model
                    .active_doc_mut()
                    .set_transclusion_target(block_idx, &rel_target);
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::MutateExternalTransclusionFile { to_nested, variant } => {
            let (md, blocks) = if to_nested {
                let missing_name = paths
                    .transclusion_missing
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("missing_transclude.md");
                (
                    format!("Mutated nested {variant}\n\n![[{missing_name}]]"),
                    ModelBlock::from_pairs(&[
                        (BlockType::Text, &format!("Mutated nested {variant}")),
                        (BlockType::Transclusion, &format!("![[{missing_name}]]")),
                    ]),
                )
            } else {
                let heading = format!("Updated Note {variant}");
                let body = format!("Fresh external transcluded line {variant}.");
                (
                    format!("# {heading}\n\n{body}"),
                    ModelBlock::from_pairs(&[
                        (BlockType::Heading1, &heading),
                        (BlockType::Text, &body),
                    ]),
                )
            };
            let disk_sha = folio_core::sha256_hex(md.as_bytes());
            std::fs::write(&paths.transclusion_plain, md).expect("mutate transclusion_plain");
            model.update_disk_file(paths.transclusion_plain.clone(), blocks, disk_sha);
            app.notify_external_disk_path_changed(&paths.transclusion_plain);
        }
        _ => {}
    }
}

fn execute_document_metadata_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
) {
    match *action {
        UiAction::InsertDocumentMetadata { insert_slot } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len();
            let insert_at = insert_slot % (b_count + 1);
            let seeded = model
                .active_doc()
                .infer_metadata(&model.settings.author, PBT_TODAY_YMD);
            let _ = app.update(Message::InsertBlockType(
                pane_id,
                insert_at,
                BlockType::DocumentMetadata,
            ));
            if model
                .active_doc_mut()
                .insert_metadata_block_at(insert_at, seeded)
                .is_some()
            {
                model.record_block_type_usage(BlockType::DocumentMetadata);
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::EditDocumentMetadataField {
            field_idx,
            value_idx,
        } => {
            let Some((meta_idx, block_id, _)) = app.active_doc_metadata_snapshot() else {
                return;
            };
            let Some((_, mut next)) = model.active_doc().metadata_snapshot() else {
                return;
            };
            let pane_id = app.workspace.focused_pane;
            let fields = [
                DocumentMetadataField::Title,
                DocumentMetadataField::Subtitle,
                DocumentMetadataField::Author,
                DocumentMetadataField::Affiliation,
                DocumentMetadataField::Email,
                DocumentMetadataField::Orcid,
                DocumentMetadataField::Website,
                DocumentMetadataField::Date,
                DocumentMetadataField::Keywords,
                DocumentMetadataField::Abstract,
                DocumentMetadataField::Credit,
                DocumentMetadataField::Draft,
                DocumentMetadataField::Contact,
            ];
            let field = fields[field_idx % fields.len()];
            let val = match value_idx % 4 {
                0 => "",
                1 => "Typography: \"Living\" Craft",
                2 => "rust, knuth-plass",
                _ => "Line one\nLine two",
            };
            let _ = app.update(Message::Metadata(MetadataAction::FieldChanged {
                pane_id,
                block_id,
                block_idx: meta_idx,
                field,
                value: val.to_owned(),
            }));
            next.set_field(field, val.to_owned());
            let _ = model.active_doc_mut().update_metadata_block(next);
        }
        UiAction::RefreshDocumentMetadataInferred => {
            let Some((meta_idx, block_id, _)) = app.active_doc_metadata_snapshot() else {
                return;
            };
            let pane_id = app.workspace.focused_pane;
            let _ = app.update(Message::Metadata(MetadataAction::RefreshInferred {
                pane_id,
                block_id,
                block_idx: meta_idx,
            }));
            let inferred = model
                .active_doc()
                .infer_metadata(&model.settings.author, PBT_TODAY_YMD);
            if let Some((_, mut cur)) = model.active_doc().metadata_snapshot()
                && cur.fill_blank_from(&inferred)
            {
                let _ = model.active_doc_mut().update_metadata_block(cur);
            }
        }
        _ => {}
    }
}

/// Returns `(tree_range, logical_range)` for the ordered single-block selection on the active tab
/// when inside a non-transcluded user block.
/// Returns `(tree_range, logical_range)` for any ordered non-empty selection range (single-block
/// OR cross-block) whose blocks lie entirely inside non-transcluded user blocks.
pub fn live_any_user_selection(
    app: &FolioApp,
    model: &ReferenceUiModel,
) -> Option<(std::ops::Range<DocPos>, std::ops::Range<DocPos>)> {
    let (cur, mark) = app.active_tab_cursor_and_mark()?;
    let m = mark?;
    if cur == m {
        return None;
    }
    let (s, e) = if m < cur { (m, cur) } else { (cur, m) };
    let logical_start = model.tree_to_logical_block_idx(s.block)?;
    let logical_end = model.tree_to_logical_block_idx(e.block)?;
    if !(s.block..=e.block).all(|b| model.tree_to_logical_block_idx(b).is_some()) {
        return None;
    }
    Some((
        s..e,
        DocPos::new(logical_start, s.offset)..DocPos::new(logical_end, e.offset),
    ))
}

pub fn live_selection_search_seed(app: &FolioApp, model: &ReferenceUiModel) -> Option<String> {
    let (cur, mark) = app.active_tab_cursor_and_mark()?;
    let m = mark?;
    if cur == m || cur.block != m.block {
        return None;
    }
    let (s, e) = if m < cur { (m, cur) } else { (cur, m) };
    let (full, _) = expected_reconciled_blocks_and_authors(model);
    let (mat_blocks, _) = model.expected_active_doc_materialized(&full);
    let block = mat_blocks.get(s.block)?;
    if matches!(
        block.kind,
        BlockType::Divider
            | BlockType::DocumentMetadata
            | BlockType::Image
            | BlockType::Video
            | BlockType::Transclusion
            | BlockType::BibliographyEntry
    ) {
        return None;
    }
    let start = s.offset.min(block.text.len());
    let end = e.offset.min(block.text.len());
    let slice = block.text.get(start..end)?;
    let chars = slice.chars().count();
    (chars > 0 && chars <= 80 && !slice.contains('\n')).then(|| slice.to_owned())
}

fn execute_search_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    action: &UiAction,
) {
    // Ensure background workers have settled before reading/acting on live search matches.
    sub_driver.borrow_mut().settle_workers(app);
    match action {
        UiAction::OpenSearchPanel { replace } => {
            execute_open_search_panel(app, model, *replace);
        }
        UiAction::SetSearchMode(mode) => {
            let _ = app.update(Message::SetSearchMode(*mode));
            model.search.mode = *mode;
            let doc_id = model.active_doc_id();
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            if *mode == SearchPanelMode::Replace
                && !app.search.scanning
                && let Ok(matches) = model.search.recompute_matches_on_blocks(doc_id, &full)
                && let Some(idx) = model.search.focused_idx
                && let Some(m) = matches.get(idx)
            {
                assert_eq!(
                    app.search.preview_override, m.expected_replacement,
                    "entering Replace mode must initialize preview_override from focused match"
                );
            }
        }
        UiAction::ApplySearchPreset(slot) => {
            let idx = slot % SEARCH_PRESETS.len();
            let preset = SEARCH_PRESETS[idx];
            if app.search.regex_mode != preset.regex_mode {
                let _ = app.update(Message::ToggleSearchRegex);
            }
            if app.search.exact_case {
                let _ = app.update(Message::ToggleSearchExactCase);
            }
            let _ = app.update(Message::SearchQueryChanged(preset.pattern.to_owned()));
            let _ = app.update(Message::SearchReplacementChanged(
                preset.replacement.to_owned(),
            ));
            model.search.preset_idx = Some(idx);
            model.search.regex_mode = preset.regex_mode;
            model.search.exact_case = false;
            model.search.pattern = preset.pattern.to_owned();
            model.search.replacement = preset.replacement.to_owned();
            let doc_id = model.active_doc_id();
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            model.search.sync_focus_on_blocks(doc_id, &full, Some(0));
        }
        UiAction::ToggleSearchRegex => {
            let _ = app.update(Message::ToggleSearchRegex);
            model.search.regex_mode = !model.search.regex_mode;
            let doc_id = model.active_doc_id();
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            model.search.sync_focus_on_blocks(doc_id, &full, Some(0));
        }
        UiAction::ToggleSearchExactCase => {
            let _ = app.update(Message::ToggleSearchExactCase);
            model.search.exact_case = !model.search.exact_case;
            let doc_id = model.active_doc_id();
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            model.search.sync_focus_on_blocks(doc_id, &full, Some(0));
        }
        UiAction::StepSearchMatch { forward } => execute_step_search_match(app, model, *forward),
        UiAction::FocusSearchMatchAt(slot) => {
            let _ = app.update(Message::FocusSearchMatchAt(*slot));
            let doc_id = model.active_doc_id();
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            let matches = model
                .search
                .recompute_matches_on_blocks(doc_id, &full)
                .unwrap_or_default();
            if matches.is_empty() {
                model.search.focused_idx = None;
            } else {
                let idx = (*slot).min(matches.len() - 1);
                model.search.focused_idx = Some(idx);
                if !app.search.scanning {
                    assert_eq!(
                        app.search.preview_override, matches[idx].expected_replacement,
                        "FocusSearchMatchAt must synchronize preview_override to focused match"
                    );
                }
            }
        }
        UiAction::SearchPreviewOverrideChanged(slot) => {
            if app.search.error.is_some() || app.search.matches.is_empty() {
                return;
            }
            let text = PREVIEW_OVERRIDES[slot % PREVIEW_OVERRIDES.len()];
            let _ = app.update(Message::SearchPreviewOverrideChanged(text.to_owned()));
            assert_eq!(
                app.search.preview_override, text,
                "SearchPreviewOverrideChanged must store edited preview text"
            );
        }
        UiAction::ResetSearchPreviewOverride => {
            let _ = app.update(Message::ResetSearchPreviewOverride);
            let doc_id = model.active_doc_id();
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            if !app.search.scanning
                && let Ok(matches) = model.search.recompute_matches_on_blocks(doc_id, &full)
                && let Some(idx) = model.search.focused_idx
                && let Some(m) = matches.get(idx)
            {
                assert_eq!(
                    app.search.preview_override, m.expected_replacement,
                    "ResetSearchPreviewOverride must restore focused match replacement"
                );
            }
        }
        UiAction::ReplaceFocusedSearchMatch => execute_replace_focused(app, model),
        UiAction::ReplaceAllSearchMatches => execute_replace_all(app, model, sub_driver),
        UiAction::IgnoreFocusedSearchMatch => execute_ignore_focused(app, model),
        UiAction::ClearIgnoredSearchMatches => {
            let _ = app.update(Message::ClearIgnoredSearchMatches);
            let doc_id = model.active_doc_id();
            model.search.clear_ignored_for_active(doc_id);
            let (full, _) = expected_reconciled_blocks_and_authors(model);
            model
                .search
                .sync_focus_on_blocks(doc_id, &full, model.search.focused_idx);
        }
        _ => {}
    }
}

fn execute_open_search_panel(app: &mut FolioApp, model: &mut ReferenceUiModel, replace: bool) {
    let seed = live_selection_search_seed(app, model);
    let prev_query = app.search.query.clone();
    let _ = app.update(Message::OpenSearchPanel { replace });

    // Targeted selection-seeding property: a valid single-block <= 80-char selection seeds the
    // query (regex-escaped in regex mode); otherwise the prior query stays intact.
    if let Some(s) = seed {
        let next_q = if model.search.regex_mode {
            folio_core::escape_regex_literal(&s)
        } else {
            s
        };
        assert_eq!(
            app.search.query, next_q,
            "OpenSearchPanel must seed query from valid single-block selection"
        );
        if next_q != model.search.pattern {
            model.search.pattern = next_q;
            model.search.preset_idx = None;
            model.search.focused_idx = Some(0);
        }
    } else {
        assert_eq!(
            app.search.query, prev_query,
            "OpenSearchPanel without a single-block seed must preserve existing search query"
        );
    }
    let snap = app.inspect_ui_state();
    assert!(!snap.overlays.file_menu_open);
    assert!(!snap.overlays.settings_open);
    assert!(app.active_autocomplete_snapshot().is_none());
    model.open_search_panel(replace);
}

fn execute_step_search_match(app: &mut FolioApp, model: &mut ReferenceUiModel, forward: bool) {
    let doc_id = model.active_doc_id();
    let (full, _) = expected_reconciled_blocks_and_authors(model);
    let will_open_empty = (!model.settings.panels.outline_open
        || model.settings.left_drawer_tab != LeftDrawer::Search)
        && model.search.pattern.is_empty();
    if will_open_empty {
        let seed = live_selection_search_seed(app, model);
        let _ = app.update(Message::StepSearchMatch { forward });
        if let Some(s) = seed {
            let next_q = if model.search.regex_mode {
                folio_core::escape_regex_literal(&s)
            } else {
                s
            };
            assert_eq!(app.search.query, next_q);
            if next_q != model.search.pattern {
                model.search.pattern = next_q;
                model.search.preset_idx = None;
                model.search.focused_idx = Some(0);
            }
        }
        model.open_search_panel(false);
        return;
    }

    let _ = app.update(Message::StepSearchMatch { forward });
    if !model.settings.panels.outline_open || model.settings.left_drawer_tab != LeftDrawer::Search {
        model.settings.panels.outline_open = true;
        model.settings.left_drawer_tab = LeftDrawer::Search;
        model
            .search
            .sync_focus_on_blocks(doc_id, &full, model.search.focused_idx);
    }
    let matches = model
        .search
        .recompute_matches_on_blocks(doc_id, &full)
        .unwrap_or_default();
    if matches.is_empty() {
        model.search.focused_idx = None;
    } else {
        let next = match model.search.focused_idx {
            Some(cur) if cur < matches.len() => {
                if forward {
                    (cur + 1) % matches.len()
                } else if cur == 0 {
                    matches.len() - 1
                } else {
                    cur - 1
                }
            }
            _ => {
                if forward {
                    0
                } else {
                    matches.len() - 1
                }
            }
        };
        model.search.focused_idx = Some(next);
        if !app.search.scanning {
            assert_eq!(
                app.search.preview_override, matches[next].expected_replacement,
                "StepSearchMatch must synchronize preview_override to the newly focused match"
            );
        }
    }
}

fn execute_replace_focused(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    let repl = app.search.preview_override.clone();
    let _ = app.update(Message::ReplaceFocusedSearchMatch);
    if model.search.mode != SearchPanelMode::Replace {
        return;
    }
    let doc_id = model.active_doc_id();
    let (full, _) = expected_reconciled_blocks_and_authors(model);
    let matches = model
        .search
        .recompute_matches_on_blocks(doc_id, &full)
        .unwrap_or_default();
    if matches.is_empty() {
        return;
    }
    let idx = model
        .search
        .focused_idx
        .filter(|&i| i < matches.len())
        .unwrap_or(0);
    let target = matches[idx].clone();
    if target.block_idx >= model.active_doc().blocks.len() {
        return;
    }
    model.active_doc_mut().replace_single_block_range(
        target.block_idx,
        target.raw_range.clone(),
        &repl,
    );
    model.search.adjust_ignores_for_block_edit(
        doc_id,
        target.block_uid,
        target.raw_range,
        repl.len(),
    );
    let (full_after, _) = expected_reconciled_blocks_and_authors(model);
    model
        .search
        .sync_focus_on_blocks(doc_id, &full_after, Some(idx));
}

fn execute_replace_all(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
) {
    let _ = app.update(Message::ReplaceAllSearchMatches);
    // On > 512-block manuscripts, ReplaceAll executes asynchronously on SearchWorker and commits on tick.
    if app.search.replace_all_in_flight.is_some() {
        sub_driver.borrow_mut().settle_workers(app);
    }
    if model.search.mode != SearchPanelMode::Replace {
        return;
    }
    let doc_id = model.active_doc_id();
    let (full, _) = expected_reconciled_blocks_and_authors(model);
    let mut matches = model
        .search
        .recompute_matches_on_blocks(doc_id, &full)
        .unwrap_or_default();
    if matches.is_empty() {
        return;
    }
    matches.sort_by(|a, b| {
        b.block_idx
            .cmp(&a.block_idx)
            .then_with(|| b.raw_range.start.cmp(&a.raw_range.start))
    });
    let user_len = model.active_doc().blocks.len();
    let before = model.active_doc().blocks.clone();
    let mut any = false;
    for m in &matches {
        if m.block_idx < user_len {
            model.active_doc_mut().blocks[m.block_idx]
                .text
                .replace_range(m.raw_range.clone(), &m.expected_replacement);
            any = true;
        }
    }
    if any {
        model.active_doc_mut().record_mutation(before);
    }
    for m in &matches {
        model.search.adjust_ignores_for_block_edit(
            doc_id,
            m.block_uid,
            m.raw_range.clone(),
            m.expected_replacement.len(),
        );
    }
    let (full_after, _) = expected_reconciled_blocks_and_authors(model);
    model.search.sync_focus_on_blocks(doc_id, &full_after, None);
}

fn execute_ignore_focused(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    let _ = app.update(Message::IgnoreFocusedSearchMatch);
    let doc_id = model.active_doc_id();
    let (full, _) = expected_reconciled_blocks_and_authors(model);
    let matches = model
        .search
        .recompute_matches_on_blocks(doc_id, &full)
        .unwrap_or_default();
    if matches.is_empty() {
        return;
    }
    let idx = model
        .search
        .focused_idx
        .filter(|&i| i < matches.len())
        .unwrap_or(0);
    let target = matches[idx].clone();
    model.search.ignore_match(doc_id, &target);
    model.search.sync_focus_on_blocks(doc_id, &full, Some(idx));
}

fn execute_doc_map_action(app: &mut FolioApp, model: &mut ReferenceUiModel, action: &UiAction) {
    match action {
        UiAction::ToggleDocumentMapSection(heading_slot) => {
            let heading_indices: Vec<(usize, u64)> = model
                .active_doc()
                .blocks
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.heading_level().map(|_| (i, b.uid)))
                .collect();
            if heading_indices.is_empty() {
                return;
            }
            let (b_idx, uid) = heading_indices[heading_slot % heading_indices.len()];
            let tree_idx = model.logical_to_tree_block_idx(b_idx);
            let real_ids = app.active_doc_block_ids();
            let Some(&real_id) = real_ids.get(tree_idx) else {
                return;
            };
            let _ = app.update(Message::ToggleDocumentMapSection(real_id));
            let set = &mut model.active_doc_mut().collapsed_headings;
            if !set.remove(&uid) {
                set.insert(uid);
            }
        }
        UiAction::MoveDocumentMapBlocks {
            start_slot,
            span_len,
            target_gap_slot,
        } => {
            let user_len = model.active_doc().blocks.len();
            if user_len <= 1 {
                return;
            }
            let start = start_slot % user_len;
            let end = (start + (*span_len).max(1)).min(user_len);
            let target_gap = target_gap_slot % (user_len + 1);
            let tree_start = model.logical_to_tree_gap_idx(start);
            let tree_end = model.logical_to_tree_gap_idx(end);
            let tree_gap = model.logical_to_tree_gap_idx(target_gap);
            let _ = app.update(Message::MoveDocumentMapBlocks {
                range: tree_start..tree_end,
                target_gap: tree_gap,
            });
            assert!(app.active_autocomplete_snapshot().is_none());
            if model
                .active_doc_mut()
                .move_block_range(start..end, target_gap)
                .is_some()
            {
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        UiAction::ScrollActivePaneFromMap(delta_y) => {
            let before = app.active_tab_scroll_and_viewport();
            let _ = app.update(Message::ScrollActivePaneFromMap {
                delta_y: f64::from(*delta_y),
            });
            assert_user_scroll_suspends_typewriter(app, before);
        }
        UiAction::WheelScrollActivePane(pixels_y) => {
            let before = app.active_tab_scroll_and_viewport();
            let pane_id = app.workspace.focused_pane.0;
            let _ = app.update(Message::Document(folio_ui::DocumentSignal::WheelScrolled {
                pane_id,
                delta: iced::mouse::ScrollDelta::Pixels {
                    x: 0.0,
                    y: f32::from(*pixels_y),
                },
                viewport_height: before.map_or(600.0, |(_, vh)| vh),
            }));
            assert_user_scroll_suspends_typewriter(app, before);
        }
        UiAction::ScrubActivePaneFromMap(pct) => {
            let before = app.active_tab_scroll_and_viewport();
            let frac = f64::from(*pct) / 100.0;
            let _ = app.update(Message::ScrubActivePaneFromMap(frac));
            assert_user_scroll_suspends_typewriter(app, before);
        }
        UiAction::JumpToBlock(slot) => {
            let len = model.active_doc().blocks.len().max(1);
            let idx = slot % len;
            let _ = app.update(Message::JumpToBlock(idx));
            assert!(app.active_autocomplete_snapshot().is_none());
            assert_eq!(
                app.active_tab_cursor_and_mark(),
                Some((DocPos::new(idx, 0), None))
            );
        }
        _ => {}
    }
}

/// Single-step check for every user scroll action: with the typewriter preference on, a scroll
/// that moved the active tab's `scroll_y` (by more than 0.01 px) must leave that tab suspended.
/// `before` is `(scroll_y, viewport_height)` of the active tab before the action.
fn assert_user_scroll_suspends_typewriter(app: &FolioApp, before: Option<(f64, f32)>) {
    let (Some((scroll_before, _)), Some((scroll_after, _))) =
        (before, app.active_tab_scroll_and_viewport())
    else {
        return;
    };
    let moved = (scroll_after - scroll_before).abs() > 0.01;
    if app.settings.typewriter_scroll && moved {
        assert!(
            app.active_tab_typewriter_suspended(),
            "a user scroll that moved the view must suspend typewriter on the scrolled tab"
        );
    }
}

fn execute_typo_mutation(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    m: TypoMutation,
) {
    match m {
        TypoMutation::Theme(t) => {
            let _ = app.update(Message::SelectTheme(ThemeChoice(t)));
            model.settings.theme = t;
        }
        TypoMutation::Font(f) => {
            let _ = app.update(Message::SelectArticleFont(FontChoice(f)));
            model.settings.article_font = f;
        }
        TypoMutation::Alignment(a) => {
            let _ = app.update(Message::SetAlignment(a));
            model.settings.alignment = a;
        }
        TypoMutation::HeadingAlignment(ha) => {
            let _ = app.update(Message::SetHeadingAlignment(HeadingAlignmentChoice(ha)));
            model.settings.heading_alignment = ha;
        }
        TypoMutation::Raster(r) => {
            let _ = app.update(Message::SetRasterMode(RasterChoice(r)));
            model.settings.raster_mode = r;
        }
        TypoMutation::Ligatures(v) => {
            let _ = app.update(Message::SetLigatures(v));
            model.settings.opentype.enable_ligatures = v;
        }
        TypoMutation::Hyphenation(v) => {
            let _ = app.update(Message::SetHyphenation(v));
            model.settings.opentype.enable_hyphenation = v;
        }
        TypoMutation::HangingPunct(v) => {
            let _ = app.update(Message::SetHangingPunctuation(v));
            model.settings.opentype.enable_hanging_punctuation = v;
        }
        TypoMutation::FocusDimming(fd) => {
            let _ = app.update(Message::SetFocusDimming(FocusDimmingChoice(fd)));
            model.settings.focus_dimming = fd;
        }
        TypoMutation::Typewriter(v) => {
            let _ = app.update(Message::SetTypewriter(v));
            model.settings.typewriter_scroll = v;
        }
        TypoMutation::ShowStatusBar(v) => {
            let _ = app.update(Message::SetShowStatusBar(v));
            model.set_show_status_bar(v);
        }
        TypoMutation::HideStatusBarInFocus(v) => {
            let _ = app.update(Message::SetHideStatusBarInFocus(v));
            model.set_hide_status_bar_in_focus(v);
        }
        TypoMutation::ShowPageBreaks(v) => {
            let _ = app.update(Message::SetShowPageBreaks(v));
            model.set_show_page_breaks(v);
        }
        TypoMutation::ShowScriptPageBreaks(v) => {
            let _ = app.update(Message::SetShowScriptPageBreaks(v));
            model.set_show_script_page_breaks(v);
        }
        TypoMutation::Keymap(km) => {
            let _ = app.update(Message::SetKeymap(km));
            model.set_keymap_mode(km);
        }
        TypoMutation::Spellcheck(v) => {
            let _ = app.update(Message::SetSpellcheck(v));
            model.settings.spellcheck_enabled = v;
        }
        TypoMutation::SmartQuotes(v) => {
            let _ = app.update(Message::SetSmartQuotes(v));
            model.settings.writing.smart_quotes = v;
        }
        TypoMutation::Autosave(v) => {
            let _ = app.update(Message::SetAutosave(v));
            sub_driver.borrow_mut().sync_and_settle_autosave(app);
            model.set_autosave_enabled(v);
        }
        TypoMutation::ConfirmBlockDelete(v) => {
            let _ = app.update(Message::SetConfirmBlockDelete(v));
            model.settings.confirmations.confirm_block_delete = v;
        }
        TypoMutation::ReduceMotion(v) => {
            let _ = app.update(Message::SetReduceMotion(v));
            model.settings.writing.reduce_motion = v;
        }
        TypoMutation::StepLineHeight(steps) => {
            let delta = f32::from(steps) * 0.05;
            let _ = app.update(Message::StepLineHeight(delta));
            let next = ((model.settings.line_height_mult + delta) * 20.0).round() / 20.0;
            model.settings.line_height_mult = next.clamp(1.1, 2.4);
        }
        TypoMutation::StepMeasure(steps) => {
            let delta = f32::from(steps) * 40.0;
            let _ = app.update(Message::StepMeasure(delta));
            model.settings.measure_px = (model.settings.measure_px + delta).clamp(440.0, 960.0);
        }
        TypoMutation::AuthorProfileSlot(slot) => {
            let (name, email, affiliation, orcid, website) = match slot % 3 {
                0 => ("", "", "", "", ""),
                1 => (
                    "Alexis Purslane",
                    "alexis@example.org",
                    "Folio Lab",
                    "0000-0002-1825-0097",
                    "https://folio.example",
                ),
                _ => ("Dr. Ada", "ada@example.edu", "Analytical Press", "", ""),
            };
            for (field, val) in [
                (AuthorField::Name, name),
                (AuthorField::Email, email),
                (AuthorField::Affiliation, affiliation),
                (AuthorField::Orcid, orcid),
                (AuthorField::Website, website),
            ] {
                let _ = app.update(Message::SetAuthorField(field, val.to_owned()));
                model.settings.author.set_field(field, val.to_owned());
            }
        }
    }
}

fn execute_chrome_and_relaunch_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    action: &UiAction,
) {
    let paths = harness.paths;
    match action {
        UiAction::ResizeWindow { width, height } => {
            execute_resize_window(app, model, *width, *height);
        }
        UiAction::SetSafeInsets(insets) => execute_set_safe_insets(app, model, *insets),
        UiAction::SetDisplayScale(scale) => execute_set_display_scale(app, model, *scale),
        UiAction::SetSystemAppearance {
            appearance,
            via_worker_event,
        } => execute_set_system_appearance(app, model, *appearance, *via_worker_event),
        UiAction::ToggleWorkbench => {
            let _ = app.update(Message::ToggleWorkbench);
            model.toggle_workbench();
        }
        UiAction::ToggleOutline => {
            let _ = app.update(Message::ToggleOutline);
            model.settings.panels.outline_open = !model.settings.panels.outline_open;
            if model.settings.panels.outline_open
                && model.settings.left_drawer_tab == LeftDrawer::Search
                && model.search.focused_idx.is_none()
            {
                model.sync_search_after_context_change(None);
            }
        }
        UiAction::SelectLeftDrawer(drawer) => {
            let _ = app.update(Message::SelectLeftDrawer(*drawer));
            model.set_left_drawer(*drawer);
        }
        UiAction::ToggleRightPanel => {
            let _ = app.update(Message::ToggleRightPanel);
            model.settings.panels.right_panel_open = !model.settings.panels.right_panel_open;
        }
        UiAction::SelectRightDrawer(drawer) => {
            let _ = app.update(Message::SelectRightDrawer(*drawer));
            model.set_right_drawer(*drawer);
        }
        UiAction::SetLibraryFilter(filter) => {
            let _ = app.update(Message::SetLibraryFilter(*filter));
            model.set_library_filter(*filter);
        }
        UiAction::ToggleFileMenu => {
            let was_open = app.inspect_ui_state().overlays.file_menu_open;
            let _ = app.update(Message::ToggleFileMenu);
            let after = app.inspect_ui_state();
            assert_eq!(after.overlays.file_menu_open, !was_open);
            assert_eq!(after.file_menu_sub, FileMenuSubmenu::None);
            if after.overlays.file_menu_open {
                assert!(!after.overlays.settings_open);
                assert!(app.active_autocomplete_snapshot().is_none());
            }
        }
        UiAction::SetFileSubmenu(sub) => {
            let before = app.inspect_ui_state();
            if before.overlays.file_menu_open {
                let _ = app.update(Message::SetFileMenuSubmenu(*sub));
                let expected = if before.file_menu_sub == *sub {
                    FileMenuSubmenu::None
                } else {
                    *sub
                };
                assert_eq!(app.inspect_ui_state().file_menu_sub, expected);
            }
        }
        UiAction::ClearRecentFiles => {
            let _ = app.update(Message::ClearRecentFiles);
            model.settings.clear_recent_files();
            assert_eq!(app.inspect_ui_state().file_menu_sub, FileMenuSubmenu::None);
        }
        UiAction::OpenOrToggleSettings => {
            let was_open = app.inspect_ui_state().overlays.settings_open;
            let _ = app.update(Message::ToggleSettings);
            let after = app.inspect_ui_state();
            assert_eq!(after.overlays.settings_open, !was_open);
            assert!(!after.overlays.file_menu_open);
        }
        UiAction::SelectSettingsTab(tab) => {
            if app.inspect_ui_state().overlays.settings_open {
                let _ = app.update(Message::SelectSettingsTab(*tab));
                assert_eq!(app.inspect_ui_state().settings_tab, *tab);
            }
        }
        UiAction::ToggleLocalFirefoxArchive(_)
        | UiAction::ToggleLocalChromeArchive(_)
        | UiAction::ToggleAutoCheckUpdates(_)
        | UiAction::SetFirefoxSyncSession { .. }
        | UiAction::ToggleFirefoxSyncEnabled(_)
        | UiAction::SetAtprotoSession { .. }
        | UiAction::ToggleAtprotoPublishingEnabled(_)
        | UiAction::SetSubstackPublications { .. }
        | UiAction::ToggleSubstackPublishingEnabled(_)
        | UiAction::PublishWorkflow { .. } => {
            execute_integrations_action(app, model, harness, action);
        }
        UiAction::AdvanceClockMs(delta_ms) => {
            let _ = harness
                .sub_driver
                .borrow_mut()
                .take_delivered_session_timer_ticks();
            harness
                .sub_driver
                .borrow_mut()
                .advance_time_and_pump(app, *delta_ms);
            let ticks = harness
                .sub_driver
                .borrow_mut()
                .take_delivered_session_timer_ticks();
            for _ in 0..ticks {
                model.session_timer.tick();
            }
            model.advance_clock_ms(*delta_ms);
        }
        UiAction::SetAutosaveIoFailure(fail) => {
            app.set_autosave_io_failure_for_tests(*fail);
            model.set_autosave_io_failing(*fail);
        }
        UiAction::ExternalDiskModify { .. } | UiAction::ResolveExternalDiskConflict { .. } => {
            execute_external_disk_action(app, model, paths, action);
        }
        UiAction::CloseTabWithChoice {
            pane_slot,
            tab_slot,
            choice,
        } => {
            let pane_ids = app.workspace.pane_ids();
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::CloseTab(pid, t_idx));
            finish_possible_unsaved_close_dialog(app, model, paths, (p_idx, t_idx), *choice);
        }
        UiAction::RequestQuitWithChoice {
            choice,
            via_window_close,
        } => {
            execute_request_quit_with_choice(app, model, harness, *choice, *via_window_close);
        }
        UiAction::PressEscape => execute_press_escape(app),
        UiAction::Relaunch { cli_slot } => {
            execute_crash_and_relaunch(app, model, harness, *cli_slot);
        }
        _ => {}
    }
}

fn independent_expected_margin_px(viewport_w: f32) -> f32 {
    if viewport_w >= 680.0 {
        48.0
    } else if viewport_w <= 320.0 {
        16.0
    } else {
        let t = (viewport_w - 320.0) / (680.0 - 320.0);
        (16.0 + t * 32.0).floor()
    }
}

fn execute_resize_window(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    width: u16,
    height: u16,
) {
    let before = app.inspect_ui_state();
    let before_overlay = active_escape_overlay(app);
    let target = iced::Size::new(f32::from(width), f32::from(height));
    let _ = app.update(Message::WindowResized(target));

    let expected_w = f32::from(width).max(280.0);
    let expected_h = f32::from(height).max(220.0);
    assert_eq!(
        app.window_size(),
        iced::Size::new(expected_w, expected_h),
        "ResizeWindow must update app.window_size()"
    );

    let after = app.inspect_ui_state();
    assert_eq!(
        after.panels, model.settings.panels,
        "ResizeWindow must never mutate settings.panels"
    );
    assert_eq!(
        after.panels, before.panels,
        "ResizeWindow must preserve open/closed panel booleans"
    );
    assert_eq!(
        after.overlays, before.overlays,
        "ResizeWindow must preserve open overlay state"
    );
    assert_eq!(
        active_escape_overlay(app),
        before_overlay,
        "ResizeWindow must not silently close open modals or popups"
    );
    assert_eq!(
        after.focused_pane, before.focused_pane,
        "ResizeWindow must preserve focused pane"
    );

    let safe = app.safe_insets();
    let effective_w = (expected_w - safe.horizontal_total()).max(280.0);
    let effective_h = (expected_h - safe.vertical_total()).max(220.0);
    let is_phone = effective_w < 480.0 || effective_h < 520.0;
    let left_docked = if !is_phone && effective_w >= 760.0 && after.panels.outline_open {
        324.0
    } else {
        0.0
    };
    let right_docked = if !is_phone
        && after.panels.right_panel_open
        && (effective_w >= 1040.0 || (effective_w >= 760.0 && !after.panels.outline_open))
    {
        340.0
    } else {
        0.0
    };
    let center_w = (effective_w - left_docked - right_docked).max(240.0);
    let focused_rect = app
        .workspace
        .pane_rects()
        .into_iter()
        .find_map(|(pid, r)| (pid == after.focused_pane).then_some(r))
        .unwrap_or(folio_ui::PaneRect::FULL);
    let expected_pane_w = if effective_w < 640.0 {
        center_w
    } else {
        (center_w * focused_rect.width).max(200.0)
    };
    let margin = independent_expected_margin_px(expected_pane_w);
    let expected_measure = model
        .settings
        .measure_px
        .min((expected_pane_w - 2.0 * margin).max(160.0));
    let worker_typo = app.services.height_worker.typography();
    assert!(
        (worker_typo.measure_px - expected_measure).abs() <= 1.0,
        "ResizeWindow({width}x{height}) must update HeightConvergenceWorker frame measure: got {}, expected {} (pane_w={expected_pane_w})",
        worker_typo.measure_px,
        expected_measure
    );
}

fn execute_set_safe_insets(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    incoming: folio_ui::SafeInsets,
) {
    let before = app.inspect_ui_state();
    let before_overlay = active_escape_overlay(app);
    let _ = app.update(Message::PlatformSafeInsetsChanged(incoming));

    let clean = |v: f32| if v.is_finite() && v > 0.0 { v } else { 0.0 };
    let expected = folio_ui::SafeInsets {
        top: clean(incoming.top),
        right: clean(incoming.right),
        bottom: clean(incoming.bottom),
        left: clean(incoming.left),
        ime_bottom: clean(incoming.ime_bottom),
    };
    assert_eq!(
        app.safe_insets(),
        expected,
        "PlatformSafeInsetsChanged must store sanitized non-negative finite insets"
    );

    let after = app.inspect_ui_state();
    assert_eq!(
        after.panels, model.settings.panels,
        "PlatformSafeInsetsChanged must never mutate settings.panels"
    );
    assert_eq!(
        after.panels, before.panels,
        "PlatformSafeInsetsChanged must preserve open/closed panel booleans"
    );
    assert_eq!(
        after.overlays, before.overlays,
        "PlatformSafeInsetsChanged must preserve open overlay state"
    );
    assert_eq!(
        active_escape_overlay(app),
        before_overlay,
        "PlatformSafeInsetsChanged must not silently close open modals or popups"
    );
    assert_eq!(
        after.focused_pane, before.focused_pane,
        "PlatformSafeInsetsChanged must preserve focused pane"
    );
}

fn execute_set_display_scale(app: &mut FolioApp, model: &ReferenceUiModel, incoming: f32) {
    let before = app.inspect_ui_state();
    let before_overlay = active_escape_overlay(app);
    let before_scale = app.display_scale_factor();
    let before_font_px = app.typo.font_size_px;
    let _ = app.update(Message::WindowScaleFactorObserved(incoming));

    let expected_scale = if incoming.is_finite() && incoming > 0.0 {
        incoming.clamp(0.5, 4.0)
    } else {
        before_scale
    };
    assert!(
        (app.display_scale_factor() - expected_scale).abs() < 1e-5,
        "WindowScaleFactorObserved({incoming}) expected display_scale_factor={expected_scale}, got {}",
        app.display_scale_factor()
    );
    assert_eq!(
        app.typo.font_size_px, before_font_px,
        "WindowScaleFactorObserved must never alter manuscript prose font size"
    );

    let after = app.inspect_ui_state();
    assert_eq!(
        after.panels, model.settings.panels,
        "WindowScaleFactorObserved must never mutate settings.panels"
    );
    assert_eq!(
        after.panels, before.panels,
        "WindowScaleFactorObserved must preserve open/closed panel booleans"
    );
    assert_eq!(
        after.overlays, before.overlays,
        "WindowScaleFactorObserved must preserve open overlay state"
    );
    assert_eq!(
        active_escape_overlay(app),
        before_overlay,
        "WindowScaleFactorObserved must not silently close open modals or popups"
    );
    assert_eq!(
        after.focused_pane, before.focused_pane,
        "WindowScaleFactorObserved must preserve focused pane"
    );
}

fn execute_set_system_appearance(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    appearance: folio_ui::SystemAppearance,
    via_worker_event: bool,
) {
    let before = app.inspect_ui_state();
    let before_overlay = active_escape_overlay(app);
    if via_worker_event {
        let _ = app.update(Message::Worker(
            folio_ui::app::WorkerEvent::PlatformSystemAppearanceChanged(appearance),
        ));
    } else {
        let _ = app.update(Message::SystemAppearanceChanged(appearance));
    }
    model.system_appearance = appearance;

    assert_eq!(
        app.system_appearance(),
        appearance,
        "system appearance event must update app.system_appearance()"
    );
    assert_eq!(
        app.settings.theme, before.persisted_settings.theme,
        "OS appearance flip must never mutate persisted ThemePreference"
    );
    let after = app.inspect_ui_state();
    assert_eq!(
        after.panels, before.panels,
        "OS appearance flip must preserve open/closed panel booleans"
    );
    assert_eq!(
        after.overlays, before.overlays,
        "OS appearance flip must preserve open overlay state"
    );
    assert_eq!(
        active_escape_overlay(app),
        before_overlay,
        "OS appearance flip must not close open modals or popups"
    );
    assert_eq!(
        after.focused_pane, before.focused_pane,
        "OS appearance flip must preserve focused pane"
    );
}

fn execute_external_disk_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    action: &UiAction,
) {
    match action {
        UiAction::ExternalDiskModify { slot, marker } => {
            let path = paths.fixtures[slot % paths.fixtures.len()].clone();
            let heading = format!("External Update {marker}");
            let body = format!("Modified externally at revision {marker}.");
            let md = format!("# {heading}\n\n{body}");
            let disk_sha = folio_core::sha256_hex(md.as_bytes());
            folio_core::atomic_write_bytes(&path, md.as_bytes(), None)
                .or_else(|_| std::fs::write(&path, &md))
                .expect("external disk modify write");
            let blocks = vec![
                ModelBlock::with_uid(1, BlockType::Heading1, heading),
                ModelBlock::with_uid(2, BlockType::Text, body),
            ];
            model.external_disk_modify(path.clone(), blocks, disk_sha);
            app.notify_external_disk_path_changed(&path);
        }
        UiAction::ResolveExternalDiskConflict { slot, reload } => {
            let conflicts = model.expected_disk_conflict_keys();
            if conflicts.is_empty() {
                return;
            }
            let canon_path = conflicts[slot % conflicts.len()].clone();
            let _ = app.update(Message::ResolveExternalDiskConflict {
                canon_path: canon_path.clone(),
                reload: *reload,
            });
            model.resolve_disk_conflict(&canon_path, *reload);
        }
        _ => {}
    }
}

pub fn finish_possible_unsaved_close_dialog(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    (pane_dfs_idx, tab_idx): (usize, usize),
    choice: UnsavedChoice,
) {
    let expected_prompt = model.would_close_tab_prompt(pane_dfs_idx, tab_idx);
    assert_eq!(
        app.is_unsaved_changes_dialog_open(),
        expected_prompt,
        "CloseTab prompt state mismatch (pane_dfs={pane_dfs_idx}, tab={tab_idx})"
    );
    if !expected_prompt {
        model.close_tab(pane_dfs_idx, tab_idx);
        return;
    }
    let Some(doc_id) = model.tab_doc_id_at(pane_dfs_idx, tab_idx) else {
        return;
    };
    match choice {
        UnsavedChoice::Cancel => {
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
            assert!(!app.is_unsaved_changes_dialog_open());
        }
        UnsavedChoice::DontSave => {
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
            assert!(!app.is_unsaved_changes_dialog_open());
            model.discard_autosave_for_doc(doc_id);
            model.close_tab(pane_dfs_idx, tab_idx);
        }
        UnsavedChoice::Save => {
            let target_path = model
                .docs
                .get(&doc_id)
                .and_then(|d| d.path.clone())
                .unwrap_or_else(|| paths.save_paths[doc_id % paths.save_paths.len()].clone());
            let picked = target_path.clone();
            app.set_save_as_picker_override(Some(Arc::new(move |_| Some(picked.clone()))));
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
            app.set_save_as_picker_override(None);
            assert!(!app.is_unsaved_changes_dialog_open());
            model.save_doc_to(doc_id, target_path);
            model.close_tab(pane_dfs_idx, tab_idx);
        }
    }
}

pub fn finish_active_tab_close_discard(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    let p_idx = model.focused_pane_dfs_idx();
    let t_idx = model.layout.panes()[p_idx].active_tab;
    let expected_prompt = model.would_close_tab_prompt(p_idx, t_idx);
    assert_eq!(
        app.is_unsaved_changes_dialog_open(),
        expected_prompt,
        "CloseTab shortcut/palette prompt mismatch"
    );
    if expected_prompt {
        let doc_id = model.tab_doc_id_at(p_idx, t_idx);
        let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
        assert!(!app.is_unsaved_changes_dialog_open());
        if let Some(id) = doc_id {
            model.discard_autosave_for_doc(id);
        }
    }
    model.close_tab(p_idx, t_idx);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneCloseKind {
    ClosePane,
    KeepOnlyPane,
}

impl PaneCloseKind {
    fn dirty_docs(self, model: &ReferenceUiModel) -> Vec<usize> {
        match self {
            Self::ClosePane => model.dirty_docs_closed_by_close_pane(),
            Self::KeepOnlyPane => model.dirty_docs_closed_by_keep_only_pane(),
        }
    }

    fn apply_model(self, model: &mut ReferenceUiModel) {
        match self {
            Self::ClosePane => model.close_current_pane(),
            Self::KeepOnlyPane => model.keep_only_current_pane(),
        }
    }
}

pub fn finish_possible_unsaved_pane_close_dialog(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    paths: &FixturePaths,
    kind: PaneCloseKind,
    choice: UnsavedChoice,
) {
    let expected_dirty = kind.dirty_docs(model);
    let expected_prompt = !expected_dirty.is_empty();
    assert_eq!(
        app.is_unsaved_changes_dialog_open(),
        expected_prompt,
        "{kind:?} prompt mismatch (expected {} dirty docs)",
        expected_dirty.len()
    );
    if !expected_prompt {
        kind.apply_model(model);
        return;
    }
    assert_eq!(
        app.unsaved_changes_dialog_docs().len(),
        expected_dirty.len(),
        "{kind:?} dialog doc count mismatch"
    );
    match choice {
        UnsavedChoice::Cancel => {
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
            assert!(!app.is_unsaved_changes_dialog_open());
        }
        UnsavedChoice::DontSave => {
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
            assert!(!app.is_unsaved_changes_dialog_open());
            for doc_id in expected_dirty {
                model.discard_autosave_for_doc(doc_id);
            }
            kind.apply_model(model);
        }
        UnsavedChoice::Save => {
            let assigned = save_unsaved_dialog_docs_in_app(app, model, paths, &expected_dirty);
            assert!(!app.is_unsaved_changes_dialog_open());
            for (doc_id, path) in assigned {
                model.save_doc_to(doc_id, path);
            }
            kind.apply_model(model);
        }
    }
}

pub fn finish_pane_close_discard(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    kind: PaneCloseKind,
) {
    let expected_dirty = kind.dirty_docs(model);
    let expected_prompt = !expected_dirty.is_empty();
    assert_eq!(
        app.is_unsaved_changes_dialog_open(),
        expected_prompt,
        "{kind:?} shortcut/palette prompt mismatch"
    );
    if expected_prompt {
        assert_eq!(app.unsaved_changes_dialog_docs().len(), expected_dirty.len());
        let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
        assert!(!app.is_unsaved_changes_dialog_open());
        for doc_id in expected_dirty {
            model.discard_autosave_for_doc(doc_id);
        }
    }
    kind.apply_model(model);
}

fn save_unsaved_dialog_docs_in_app(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    paths: &FixturePaths,
    dirty_docs: &[usize],
) -> Vec<(usize, std::path::PathBuf)> {
    let mut live_paths: std::collections::HashMap<usize, Option<std::path::PathBuf>> = model
        .docs
        .iter()
        .map(|(&id, d)| (id, d.path.clone()))
        .collect();
    let mut claimed: std::collections::HashSet<std::path::PathBuf> = live_paths
        .values()
        .filter_map(|p| {
            p.as_ref()
                .map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
        })
        .collect();
    let mut assigned: Vec<(usize, std::path::PathBuf)> = Vec::new();
    let mut untitled_picks: Vec<std::path::PathBuf> = Vec::new();
    let mut slot_cursor = 0usize;
    for &doc_id in dirty_docs {
        let target = if let Some(existing) = live_paths.get(&doc_id).cloned().flatten() {
            existing
        } else {
            let picked = paths
                .save_paths
                .iter()
                .find(|p| {
                    let c = std::fs::canonicalize(p).unwrap_or_else(|_| (*p).clone());
                    !claimed.contains(&c)
                })
                .cloned()
                .unwrap_or_else(|| {
                    let p = paths.save_paths[slot_cursor % paths.save_paths.len()].clone();
                    slot_cursor += 1;
                    p
                });
            untitled_picks.push(picked.clone());
            picked
        };
        let target_canon = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
        claimed.insert(target_canon.clone());
        for (&other_id, other_path) in &mut live_paths {
            if other_id != doc_id
                && other_path.as_ref().is_some_and(|p| {
                    std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == target_canon
                })
            {
                *other_path = None;
            }
        }
        assigned.push((doc_id, target));
    }
    let pick_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(untitled_picks)));
    app.set_save_as_picker_override(Some(Arc::new(move |_| {
        pick_queue.lock().expect("pick queue").pop_front()
    })));
    let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
    app.set_save_as_picker_override(None);
    assigned
}

fn execute_request_quit_with_choice(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    choice: UnsavedChoice,
    via_window_close: bool,
) {
    let paths = harness.paths;
    let dirty_docs = model.open_dirty_doc_ids();
    let msg = if via_window_close {
        Message::WindowClose
    } else {
        Message::RequestQuit
    };
    let _ = app.update(msg);

    if dirty_docs.is_empty() {
        assert!(!app.is_unsaved_changes_dialog_open());
        assert!(app.has_committed_quit());
        reboot_app_and_model_after_quit(app, model, harness, None);
        return;
    }

    assert!(
        app.is_unsaved_changes_dialog_open(),
        "RequestQuit/WindowClose with {} dirty docs must open Save? dialog",
        dirty_docs.len()
    );
    assert_eq!(app.unsaved_changes_dialog_docs().len(), dirty_docs.len());

    match choice {
        UnsavedChoice::Cancel => {
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Cancel));
            assert!(!app.is_unsaved_changes_dialog_open());
            assert!(!app.has_committed_quit());
        }
        UnsavedChoice::DontSave => {
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Discard));
            assert!(!app.is_unsaved_changes_dialog_open());
            assert!(app.has_committed_quit());
            for doc_id in dirty_docs {
                model.discard_autosave_for_doc(doc_id);
            }
            reboot_app_and_model_after_quit(app, model, harness, None);
        }
        UnsavedChoice::Save => {
            let mut live_paths: std::collections::HashMap<usize, Option<std::path::PathBuf>> =
                dirty_docs
                    .iter()
                    .map(|&id| (id, model.docs.get(&id).and_then(|d| d.path.clone())))
                    .collect();
            let mut claimed: std::collections::HashSet<std::path::PathBuf> = live_paths
                .values()
                .filter_map(|p| p.as_ref().map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.clone())))
                .collect();
            let mut assigned: Vec<(usize, std::path::PathBuf)> = Vec::new();
            let mut untitled_picks: Vec<std::path::PathBuf> = Vec::new();
            let mut slot_cursor = 0usize;
            for &doc_id in &dirty_docs {
                let target = if let Some(existing) = live_paths.get(&doc_id).cloned().flatten() {
                    existing
                } else {
                    let picked = paths
                        .save_paths
                        .iter()
                        .find(|p| {
                            let c = std::fs::canonicalize(p).unwrap_or_else(|_| (*p).clone());
                            !claimed.contains(&c)
                        })
                        .cloned()
                        .unwrap_or_else(|| {
                            let p = paths.save_paths[slot_cursor % paths.save_paths.len()].clone();
                            slot_cursor += 1;
                            p
                        });
                    untitled_picks.push(picked.clone());
                    picked
                };
                let target_canon =
                    std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
                claimed.insert(target_canon.clone());
                for (&other_id, other_path) in &mut live_paths {
                    if other_id != doc_id
                        && other_path.as_ref().is_some_and(|p| {
                            std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()) == target_canon
                        })
                    {
                        *other_path = None;
                    }
                }
                assigned.push((doc_id, target));
            }
            let pick_queue = Arc::new(Mutex::new(std::collections::VecDeque::from(untitled_picks)));
            app.set_save_as_picker_override(Some(Arc::new(move |_| {
                pick_queue.lock().expect("pick queue").pop_front()
            })));
            let _ = app.update(Message::UnsavedDialog(UnsavedDialogAction::Save));
            app.set_save_as_picker_override(None);
            assert!(!app.is_unsaved_changes_dialog_open());
            assert!(app.has_committed_quit());
            for (doc_id, path) in assigned {
                model.save_doc_to(doc_id, path);
            }
            reboot_app_and_model_after_quit(app, model, harness, None);
        }
    }
}

fn reboot_app_and_model_after_quit(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    cli_path: Option<std::path::PathBuf>,
) {
    let paths = harness.paths;
    app.flush_store_writer_sync();
    harness
        .sub_driver
        .borrow_mut()
        .sync_and_settle_autosave(app);
    harness.sub_driver.borrow_mut().reset();
    let prev_palette_clock = model.palette_clock_secs;
    let prev_next_disk_rev = model.next_disk_rev;
    let prev_motion_instant = model.motion_instant_mode;
    let cli_vec = cli_path.clone().into_iter().collect();
    *app = boot_headless_app(
        paths.settings_path.clone(),
        paths.personal_dict_path.clone(),
        paths.citations_db_path.clone(),
        cli_vec,
    );
    app.set_palette_clock_secs(Some(prev_palette_clock));
    if !prev_motion_instant {
        app.set_motion_instant_mode(false);
    }
    harness.sub_driver.borrow_mut().sync(app);
    let sink = Arc::clone(harness.opened_external);
    app.set_external_opener(Arc::new(move |target: &str| {
        sink.lock().expect("opener lock").push(target.to_owned());
    }));
    let persisted = if paths.settings_path.exists() {
        AppSettings::load_from_path(&paths.settings_path)
    } else {
        AppSettings::default()
    };
    let disk = model.disk_files.clone();
    let autosaves = model.autosave_files.clone();
    let sidecars = model.sidecar_files.clone();
    let personal = model.personal_words.clone();
    let library = model.citation_library.clone();
    let firefox_sync_signed_in = model.firefox_sync_signed_in;
    let atproto_session = model.atproto_session.clone();
    let substack_publications = model.substack_publications.clone();
    let boot_clock_ms = app.monotonic_clock_ms();
    *model = ReferenceUiModel::boot_with_autosaves(ModelBootState {
        settings: persisted,
        disk_files: disk,
        autosave_files: autosaves,
        sidecar_files: sidecars,
        clock_ms: boot_clock_ms,
        next_disk_rev: prev_next_disk_rev,
        personal_words: personal,
        citation_library: library,
        firefox_sync_signed_in,
        atproto_session,
        substack_publications,
        cli_path,
    });
    model.palette_clock_secs = prev_palette_clock;
    model.motion_instant_mode = prev_motion_instant;
}

fn execute_crash_and_relaunch(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    cli_slot: Option<usize>,
) {
    let pre_crash: Vec<PreCrashDocDurability> = model.pre_crash_durability_snapshot();
    let crash_ms = model.clock_ms;
    let autosave_enabled = model.settings.writing.autosave_enabled;
    let cli_path = cli_slot.map(|i| resolve_open_path(harness.paths, i));
    reboot_app_and_model_after_quit(app, model, harness, cli_path);
    verify_crash_durability_oracle(app, model, &pre_crash, crash_ms, autosave_enabled);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EscapeOverlayKind {
    FileMenu,
    CitationEditor,
    EditEntity,
    SessionTimer,
    CommandPalette,
    KillRing,
    Settings,
    Publish,
    UpdatePopover,
    SubstackWizard,
    BlockExport,
    Autocomplete,
}

fn active_escape_overlay(app: &FolioApp) -> Option<EscapeOverlayKind> {
    let before = app.inspect_ui_state();
    let checks = [
        (before.overlays.file_menu_open, EscapeOverlayKind::FileMenu),
        (app.is_citation_editor_open(), EscapeOverlayKind::CitationEditor),
        (app.is_edit_entity_modal_open(), EscapeOverlayKind::EditEntity),
        (app.is_session_timer_popover_open(), EscapeOverlayKind::SessionTimer),
        (app.is_command_palette_open(), EscapeOverlayKind::CommandPalette),
        (app.is_kill_ring_picker_open(), EscapeOverlayKind::KillRing),
        (before.overlays.settings_open, EscapeOverlayKind::Settings),
        (app.is_publish_dialog_open(), EscapeOverlayKind::Publish),
        (app.is_update_popover_open(), EscapeOverlayKind::UpdatePopover),
        (app.is_substack_wizard_open(), EscapeOverlayKind::SubstackWizard),
        (app.is_block_export_menu_open(), EscapeOverlayKind::BlockExport),
        (
            app.active_autocomplete_snapshot().is_some(),
            EscapeOverlayKind::Autocomplete,
        ),
    ];
    checks.into_iter().find_map(|(open, kind)| open.then_some(kind))
}

fn execute_press_escape(app: &mut FolioApp) {
    let open_before = active_escape_overlay(app);
    let compact_detail_before = app.responsive_metrics().settings_compact_nav()
        && app.is_settings_compact_detail_open();
    let ev = Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::Escape),
        modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::default(),
        text: None,
        repeat: false,
    });
    match map_global_shortcut(&ev, app.shortcut_context()) {
        ShortcutDispatch::Intercept(msg) => {
            assert!(
                open_before.is_some() || app.shortcut_context().has_dismissable_overlay(),
                "Escape should only intercept when an overlay or popup is open"
            );
            let _ = app.update(msg);
        }
        ShortcutDispatch::PassThrough => {
            assert!(
                open_before.is_none(),
                "Escape must intercept when an overlay or popup is open ({open_before:?})"
            );
        }
        other => panic!("unexpected Escape dispatch: {other:?}"),
    }
    if let Some(kind) = open_before {
        let after = app.inspect_ui_state();
        if kind == EscapeOverlayKind::Settings && compact_detail_before {
            assert_eq!(
                active_escape_overlay(app),
                Some(EscapeOverlayKind::Settings),
                "first Escape in compact Settings detail must return to Settings root list"
            );
            assert!(
                !app.is_settings_compact_detail_open(),
                "first Escape in compact Settings detail must clear compact_detail_open"
            );
        } else {
            assert_ne!(
                active_escape_overlay(app),
                Some(kind),
                "Escape must dismiss active overlay {kind:?}"
            );
        }
        if kind == EscapeOverlayKind::FileMenu {
            assert_eq!(after.file_menu_sub, FileMenuSubmenu::None);
        }
    }
}

pub fn apply_doc_citation_settings(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    style: Option<folio_cite::CitationStyle>,
    placement: Option<folio_cite::BibliographyPlacement>,
) {
    if let Some(s) = style {
        let _ = app.update(Message::SelectDocumentCitationStyle(StyleChoice(s)));
    }
    if let Some(p) = placement {
        let _ = app.update(Message::SelectDocumentPlacement(PlacementChoice(p)));
    }
    let path_and_cfg = {
        let doc = model.active_doc_mut();
        if let Some(s) = style {
            doc.citation_style = s;
        }
        if let Some(p) = placement {
            doc.placement = p;
        }
        doc.has_custom_citations = true;
        doc.path.clone().map(|p| {
            (
                p,
                DocumentCitationSettings {
                    citation_style: doc.citation_style,
                    placement: doc.placement,
                },
            )
        })
    };
    if let Some((p, cfg)) = path_and_cfg {
        model.settings.set_document_citation_settings(p, cfg);
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

const LINK_HOVER_TARGETS: &[&str] = &[
    "https://folio.dev/docs",
    "./beta.md",
    "mailto:desk@folio.dev",
];

const EXTERNAL_LINK_TARGETS: &[&str] = &["https://folio.dev/docs", "mailto:desk@folio.dev"];

fn execute_hover_link_action(app: &mut FolioApp, choice: Option<usize>) {
    let focused = app.workspace.focused_pane;
    let target = choice.map(|i| LINK_HOVER_TARGETS[i % LINK_HOVER_TARGETS.len()].to_owned());
    let _ = app.update(Message::Document(DocumentSignal::LinkHoverChanged {
        pane_id: focused.0,
        target: target.clone(),
    }));
    let snap = app.inspect_ui_state();
    let blocked = snap.overlays.settings_open
        || snap.overlays.file_menu_open
        || app.is_citation_editor_open()
        || app.is_edit_entity_modal_open()
        || app.is_session_timer_popover_open()
        || app.is_kill_ring_picker_open()
        || app.is_command_palette_open()
        || app.is_confirm_convert_to_metadata_open()
        || app.is_delete_blocks_confirm_open()
        || app.is_unsaved_changes_dialog_open()
        || app.is_publish_dialog_open()
        || app.is_update_popover_open()
        || app.is_substack_wizard_open()
        || app.is_block_export_menu_open()
        || app.is_context_menu_open()
        || app.active_autocomplete_snapshot().is_some();
    if blocked {
        assert_eq!(app.hovered_link(), None);
    } else {
        assert_eq!(
            app.hovered_link(),
            target.as_deref().map(|t| (focused, t))
        );
    }
}

fn execute_activate_link_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    choice: LinkActionChoice,
) {
    let focused = app.workspace.focused_pane;
    let before_ext = harness.opened_external.lock().expect("opener lock").len();
    let has_path = model.active_doc().path.is_some();
    match choice {
        LinkActionChoice::ExternalUrl(slot) => {
            let url = EXTERNAL_LINK_TARGETS[slot % EXTERNAL_LINK_TARGETS.len()];
            let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
                pane_id: focused.0,
                target: url.to_owned(),
            }));
            let opened = harness.opened_external.lock().expect("opener lock");
            assert_eq!(opened.len(), before_ext + 1);
            assert_eq!(opened.last().map(String::as_str), Some(url));
        }
        LinkActionChoice::RelativeFixture(slot) => {
            let fx = &harness.paths.fixtures[slot % harness.paths.fixtures.len()];
            let name = fx.file_name().and_then(|n| n.to_str()).unwrap_or("alpha.md");
            let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
                pane_id: focused.0,
                target: format!("./{name}"),
            }));
            assert_eq!(
                harness.opened_external.lock().expect("opener lock").len(),
                before_ext
            );
            if has_path {
                model.open_or_focus_local_link(fx.clone());
            } else {
                assert!(
                    app.inspect_ui_state()
                        .status_toast
                        .starts_with("Save this document first")
                );
            }
        }
        LinkActionChoice::AbsoluteFixture(slot) => {
            let fx = &harness.paths.fixtures[slot % harness.paths.fixtures.len()];
            let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
                pane_id: focused.0,
                target: fx.to_string_lossy().into_owned(),
            }));
            assert_eq!(
                harness.opened_external.lock().expect("opener lock").len(),
                before_ext
            );
            model.open_or_focus_local_link(fx.clone());
        }
        LinkActionChoice::FileUriFixture(slot) => {
            let fx = &harness.paths.fixtures[slot % harness.paths.fixtures.len()];
            let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
                pane_id: focused.0,
                target: format!("file://{}", fx.display()),
            }));
            assert_eq!(
                harness.opened_external.lock().expect("opener lock").len(),
                before_ext
            );
            model.open_or_focus_local_link(fx.clone());
        }
        LinkActionChoice::BinaryPdf => {
            let target = if has_path {
                "./spec.pdf".to_owned()
            } else {
                harness.paths.pdf_fixture.to_string_lossy().into_owned()
            };
            let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
                pane_id: focused.0,
                target,
            }));
            let opened = harness.opened_external.lock().expect("opener lock");
            assert_eq!(opened.len(), before_ext + 1);
            assert_eq!(
                opened.last().map(String::as_str),
                Some(harness.paths.pdf_fixture.to_string_lossy().as_ref())
            );
        }
        LinkActionChoice::MissingRelative => {
            let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
                pane_id: focused.0,
                target: "./no-such-link-target.md".to_owned(),
            }));
            assert_eq!(
                harness.opened_external.lock().expect("opener lock").len(),
                before_ext
            );
            let toast = app.inspect_ui_state().status_toast;
            if has_path {
                assert!(toast.starts_with("File not found:"));
            } else {
                assert!(toast.starts_with("Save this document first"));
            }
        }
    }
}

fn build_test_firefox_sync_creds() -> FirefoxSyncCredentials {
    FirefoxSyncCredentials {
        email: Some("writer@example.org".to_owned()),
        refresh_token: "pbt-fx-refresh-token".to_owned(),
        kid: "pbt-kid".to_owned(),
        k_b64: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_owned(),
        last_history_modified: None,
        last_bookmarks_modified: None,
        endpoints: SyncEndpoints::default(),
    }
}

fn build_test_atproto_session(pub_set: u8) -> (AtprotoAccountSession, ModelAtprotoAccount) {
    let did = "did:plc:folio-pbt".to_owned();
    let handle = "writer.bsky.social".to_owned();
    let leaflet_pub = ScannedPublication {
        at_uri: "at://did:plc:folio-pbt/site.standard.publication/pub-leaflet".to_owned(),
        rkey: "pub-leaflet".to_owned(),
        name: "Field Notes".to_owned(),
        url: "https://writer.leaflet.pub".to_owned(),
        description: Some("Essays on tools for thought".to_owned()),
        detected_format: PublicationFormat::Leaflet,
        format_inferred_by_fallback: false,
        path_pattern: PathPattern::RkeyOnly,
        icon_bytes: None,
        format_override: None,
    };
    let custom_pub = ScannedPublication {
        at_uri: "at://did:plc:folio-pbt/site.standard.publication/pub-custom".to_owned(),
        rkey: "pub-custom".to_owned(),
        name: "Custom Journal".to_owned(),
        url: "https://notes.example.org".to_owned(),
        description: None,
        detected_format: PublicationFormat::Markpub,
        format_inferred_by_fallback: true,
        path_pattern: PathPattern::RootSlug,
        icon_bytes: None,
        format_override: None,
    };
    let publications = match pub_set % 3 {
        0 => Vec::new(),
        1 => vec![leaflet_pub],
        _ => vec![leaflet_pub, custom_pub],
    };
    let model_pubs = publications
        .iter()
        .map(|p| ModelScannedPublication {
            at_uri: p.at_uri.clone(),
            name: p.name.clone(),
            url: p.url.clone(),
            detected_format: p.detected_format,
            format_inferred_by_fallback: p.format_inferred_by_fallback,
            format_override: p.format_override,
        })
        .collect();
    let session = AtprotoAccountSession {
        did: did.clone(),
        handle: handle.clone(),
        pds_url: "https://pds.example.org".to_owned(),
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "pbt-access".to_owned(),
            refresh_jwt: "pbt-refresh".to_owned(),
        }),
        publications,
    };
    let model_acct = ModelAtprotoAccount {
        did,
        handle,
        publications: model_pubs,
    };
    (session, model_acct)
}

fn build_test_substack_publications(pub_set: u8) -> Vec<SubstackPublication> {
    match pub_set % 3 {
        0 => Vec::new(),
        1 => vec![
            SubstackPublication::from_url("https://alpha.substack.com", Some("Alpha Notes"))
                .expect("valid alpha substack"),
        ],
        _ => vec![
            SubstackPublication::from_url("https://alpha.substack.com", Some("Alpha Notes"))
                .expect("valid alpha substack"),
            SubstackPublication::from_url("https://notes.example.org", Some("Custom Notes"))
                .expect("valid custom substack"),
        ],
    }
}

struct PublishWorkflowArgs {
    toggle_mask: u8,
    override_format_slot: Option<u8>,
    submit: bool,
    rkey_seed: u32,
    outcome_kind: PublishOutcomeKind,
    edit_title_desc: bool,
    set_post_url: bool,
}

fn execute_integrations_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    action: &UiAction,
) {
    match action {
        UiAction::ToggleLocalFirefoxArchive(enabled) => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetLocalFirefoxArchiveEnabled(*enabled),
            ));
            model.set_local_firefox_archive_enabled(*enabled);
            assert!(
                !app.has_firefox_watcher_running(),
                "headless test app booted with enable_firefox_watcher=false must never spawn host browser watcher"
            );
        }
        UiAction::ToggleLocalChromeArchive(enabled) => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetLocalChromeArchiveEnabled(*enabled),
            ));
            model.set_local_chrome_archive_enabled(*enabled);
            assert!(
                !app.has_firefox_watcher_running(),
                "headless test app booted with enable_firefox_watcher=false must never spawn host browser watcher"
            );
        }
        UiAction::ToggleAutoCheckUpdates(enabled) => {
            let _ = app.update(Message::Update(
                folio_ui::app::UpdateAction::SetAutoCheckEnabled(*enabled),
            ));
            model.set_auto_check_updates(*enabled);
        }
        UiAction::SetFirefoxSyncSession { signed_in } => {
            if *signed_in {
                app.set_firefox_sync_session_for_tests(Some(build_test_firefox_sync_creds()));
                model.firefox_sync_signed_in = true;
            } else {
                let _ = app.update(Message::DisconnectFirefoxSync);
                model.firefox_sync_signed_in = false;
            }
            harness.sub_driver.borrow_mut().sync(app);
        }
        UiAction::ToggleFirefoxSyncEnabled(enabled) => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetFirefoxSyncEnabled(*enabled),
            ));
            model.set_firefox_sync_enabled(*enabled);
            harness.sub_driver.borrow_mut().sync(app);
        }
        UiAction::SetAtprotoSession { signed_in, pub_set } => {
            if *signed_in {
                let (session, model_acct) = build_test_atproto_session(*pub_set);
                app.set_atproto_session_for_tests(Some(session));
                model.atproto_session = Some(model_acct);
            } else {
                let _ = app.update(Message::Integrations(IntegrationsAction::DisconnectAtproto));
                model.atproto_session = None;
                if !model.is_publish_available() {
                    assert!(
                        !app.is_publish_dialog_open(),
                        "disconnecting ATProto when no other publisher is available must close an open Publish dialog"
                    );
                }
                if let Some(p) = app.atproto_account_path() {
                    assert!(
                        !p.exists(),
                        "disconnecting ATProto must remove persisted atproto_account.json"
                    );
                }
            }
        }
        UiAction::ToggleAtprotoPublishingEnabled(enabled) => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetAtprotoPublishingEnabled(*enabled),
            ));
            model.set_atproto_publishing_enabled(*enabled);
            if !*enabled && !model.is_publish_available() {
                assert!(
                    !app.is_publish_dialog_open(),
                    "disabling ATProto publishing when no other publisher is available must close an open Publish dialog"
                );
            }
        }
        UiAction::SetSubstackPublications { pub_set } => {
            let pubs = build_test_substack_publications(*pub_set);
            if pubs.is_empty() {
                let _ = app.update(Message::Integrations(
                    IntegrationsAction::DisconnectSubstack,
                ));
                model.substack_publications.clear();
                if !model.is_publish_available() {
                    assert!(
                        !app.is_publish_dialog_open(),
                        "disconnecting Substack when no other publisher is available must close an open Publish dialog"
                    );
                }
                if let Some(p) = app.substack_config_path() {
                    assert!(
                        !p.exists(),
                        "disconnecting Substack must remove persisted substack_config.json"
                    );
                }
            } else {
                app.set_substack_config_for_tests(SubstackAccountConfig {
                    publications: pubs.clone(),
                });
                model.substack_publications = pubs;
            }
        }
        UiAction::ToggleSubstackPublishingEnabled(enabled) => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetSubstackPublishingEnabled(*enabled),
            ));
            model.set_substack_publishing_enabled(*enabled);
            if !*enabled && !model.is_publish_available() {
                assert!(
                    !app.is_publish_dialog_open(),
                    "disabling Substack publishing when no other publisher is available must close an open Publish dialog"
                );
            }
        }
        UiAction::PublishWorkflow {
            toggle_mask,
            override_format_slot,
            submit,
            rkey_seed,
            outcome_kind,
            edit_title_desc,
            set_post_url,
        } => {
            execute_publish_workflow(
                app,
                model,
                PublishWorkflowArgs {
                    toggle_mask: *toggle_mask,
                    override_format_slot: *override_format_slot,
                    submit: *submit,
                    rkey_seed: *rkey_seed,
                    outcome_kind: *outcome_kind,
                    edit_title_desc: *edit_title_desc,
                    set_post_url: *set_post_url,
                },
            );
        }
        _ => {}
    }
}

fn execute_publish_workflow(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    args: PublishWorkflowArgs,
) {
    let PublishWorkflowArgs {
        toggle_mask,
        override_format_slot,
        submit,
        rkey_seed,
        outcome_kind,
        edit_title_desc,
        set_post_url,
    } = args;
    let _ = app.update(Message::Integrations(IntegrationsAction::OpenPublishDialog));
    if !model.is_publish_available() {
        assert!(
            !app.is_publish_dialog_open(),
            "OpenPublishDialog must stay closed when publishing is unavailable"
        );
        return;
    }
    assert!(
        app.is_publish_dialog_open(),
        "OpenPublishDialog must open ActiveOverlay::Publish when publishing is available"
    );
    let snap = app
        .publish_dialog_snapshot()
        .expect("publish dialog snapshot present");
    let expected_initial = model.expected_initial_checked_publications();
    assert_eq!(
        snap.checked_uris, expected_initial,
        "Publish dialog initial checked publications diverged from intersection-or-all rule"
    );

    if edit_title_desc {
        let custom_title = format!("Edited Publish Title {rkey_seed}");
        let custom_desc = format!("Edited summary for seed {rkey_seed}.");
        let _ = app.update(Message::Integrations(
            IntegrationsAction::PublishTitleChanged(custom_title.clone()),
        ));
        let _ = app.update(Message::Integrations(
            IntegrationsAction::PublishDescriptionChanged(custom_desc.clone()),
        ));
        let edited = app
            .publish_dialog_snapshot()
            .expect("publish dialog open after title/desc edit");
        assert_eq!(edited.title, custom_title);
        assert_eq!(edited.description, custom_desc);
    }

    let atproto_pubs = if model.is_atproto_publish_available() {
        model
            .atproto_session
            .as_ref()
            .map(|s| s.publications.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let substack_pubs = if model.is_substack_publish_available() {
        model.substack_publications.clone()
    } else {
        Vec::new()
    };
    let mut all_ids: Vec<String> = atproto_pubs.iter().map(|p| p.at_uri.clone()).collect();
    all_ids.extend(substack_pubs.iter().map(|p| p.id.clone()));

    let mut expected_checked = expected_initial;
    for (idx, target_id) in all_ids.iter().enumerate() {
        if (toggle_mask & (1u8 << (idx.min(7)))) != 0 {
            let next_checked = !expected_checked.contains(target_id);
            let _ = app.update(Message::Integrations(
                IntegrationsAction::TogglePublishPublication {
                    uri: target_id.clone(),
                    checked: next_checked,
                },
            ));
            if next_checked {
                expected_checked.insert(target_id.clone());
            } else {
                expected_checked.remove(target_id);
            }
        }
    }
    if let Some(slot) = override_format_slot
        && let Some(fallback_pub) = atproto_pubs.iter().find(|p| p.format_inferred_by_fallback)
    {
        let all = PublicationFormat::all();
        let chosen = all[usize::from(slot) % all.len()];
        let _ = app.update(Message::Integrations(
            IntegrationsAction::SetPublicationFormatOverride {
                uri: fallback_pub.at_uri.clone(),
                format: chosen,
            },
        ));
        model.set_publication_format_override(&fallback_pub.at_uri, chosen);
    }

    let snap_after = app
        .publish_dialog_snapshot()
        .expect("publish dialog still open");
    assert_eq!(snap_after.checked_uris, expected_checked);

    if submit && !expected_checked.is_empty() {
        let _ = app.update(Message::Integrations(IntegrationsAction::SubmitPublish));
        let ordered_checked: Vec<String> = all_ids
            .iter()
            .filter(|id| expected_checked.contains(*id))
            .cloned()
            .collect();
        model.set_default_publish_publications(ordered_checked.clone());

        let (atproto_results, substack_results, err_count) = build_mock_unified_publish_results(
            model,
            &atproto_pubs,
            &substack_pubs,
            &ordered_checked,
            MockPublishSpec {
                rkey_seed,
                outcome_kind,
                set_post_url,
            },
        );
        app.complete_unified_publish_for_tests(atproto_results, substack_results);
        let done_snap = app
            .publish_dialog_snapshot()
            .expect("publish dialog stays open to display outcomes");
        assert!(!done_snap.in_flight);
        assert_eq!(
            done_snap.is_error,
            err_count > 0,
            "Publish dialog is_error flag must reflect partial or full failure"
        );
        let _ = app.update(Message::Integrations(IntegrationsAction::ClosePublishDialog));
        assert!(!app.is_publish_dialog_open());
    }
}

struct MockPublishSpec {
    rkey_seed: u32,
    outcome_kind: PublishOutcomeKind,
    set_post_url: bool,
}

fn build_mock_unified_publish_results(
    model: &mut ReferenceUiModel,
    atproto_pubs: &[ModelScannedPublication],
    substack_pubs: &[SubstackPublication],
    ordered_checked: &[String],
    spec: MockPublishSpec,
) -> (Vec<PublicationPublishResult>, Vec<SubstackPublishOutcome>, usize) {
    let model_doc_id = model.active_doc_id();
    let mut atproto_results = Vec::new();
    let mut substack_results = Vec::new();
    let mut err_count = 0usize;
    for (i, target_id) in ordered_checked.iter().enumerate() {
        let should_fail = match spec.outcome_kind {
            PublishOutcomeKind::AllOk => false,
            PublishOutcomeKind::AllErr => true,
            PublishOutcomeKind::PartialFailure => !i.is_multiple_of(2),
        };
        if let Some(pub_rec) = atproto_pubs.iter().find(|p| &p.at_uri == target_id) {
            if should_fail {
                err_count += 1;
                atproto_results.push(PublicationPublishResult {
                    publication_uri: target_id.clone(),
                    publication_name: pub_rec.name.clone(),
                    outcome: Err(format!("mock atproto failure for {}", pub_rec.name)),
                });
                continue;
            }
            let eff_fmt = pub_rec.format_override.unwrap_or(pub_rec.detected_format);
            let existing = model.active_doc().published_posts.get(target_id).cloned();
            let rkey = existing
                .as_ref()
                .map(|e| e.rkey.clone())
                .unwrap_or_else(|| format!("3p{:011x}", u64::from(spec.rkey_seed) + i as u64 + 1));
            let path = existing
                .as_ref()
                .map(|e| e.path.clone())
                .unwrap_or_else(|| format!("/{rkey}"));
            let link = folio_core::PublishedPostLink {
                publication_uri: target_id.clone(),
                document_uri: format!("at://did:plc:folio-pbt/site.standard.document/{rkey}"),
                rkey: rkey.clone(),
                path,
                format: eff_fmt.as_str().to_owned(),
                published_at: existing
                    .as_ref()
                    .map(|e| e.published_at.clone())
                    .unwrap_or_else(|| "2026-12-13T12:00:00Z".to_owned()),
                updated_at: format!("2026-12-13T12:01:{:02}Z", spec.rkey_seed % 60),
                greengale_uri: (eff_fmt == PublicationFormat::GreenGale).then(|| {
                    format!("at://did:plc:folio-pbt/app.greengale.document/{rkey}")
                }),
            };
            atproto_results.push(PublicationPublishResult {
                publication_uri: target_id.clone(),
                publication_name: pub_rec.name.clone(),
                outcome: Ok(link.clone()),
            });
            model.record_published_post(model_doc_id, link);
        } else if let Some(sub_pub) = substack_pubs.iter().find(|p| &p.id == target_id) {
            if should_fail {
                err_count += 1;
                substack_results.push(SubstackPublishOutcome {
                    target_id: sub_pub.id.clone(),
                    publication_url: sub_pub.url.clone(),
                    publication_name: sub_pub.name.clone(),
                    outcome: Err(format!("mock substack failure for {}", sub_pub.name)),
                });
                continue;
            }
            let existing = model.active_doc().substack_drafts.get(&sub_pub.url).cloned();
            let draft_id = existing
                .as_ref()
                .map(|e| e.draft_id.clone())
                .unwrap_or_else(|| format!("{}", 900_000 + u64::from(spec.rkey_seed) + i as u64));
            let post_url = if spec.set_post_url {
                Some(format!("{}/p/post-{draft_id}", sub_pub.url))
            } else {
                existing.as_ref().and_then(|e| e.post_url.clone())
            };
            let link = folio_core::SubstackDraftLink {
                publication_url: sub_pub.url.clone(),
                draft_id: draft_id.clone(),
                draft_url: format!("{}/publish/post/{draft_id}", sub_pub.url),
                post_url,
                created_at: existing
                    .as_ref()
                    .map(|e| e.created_at.clone())
                    .unwrap_or_else(|| "2026-12-13T12:00:00Z".to_owned()),
                updated_at: format!("2026-12-13T12:02:{:02}Z", spec.rkey_seed % 60),
            };
            substack_results.push(SubstackPublishOutcome {
                target_id: sub_pub.id.clone(),
                publication_url: sub_pub.url.clone(),
                publication_name: sub_pub.name.clone(),
                outcome: Ok(link.clone()),
            });
            model.record_substack_draft(model_doc_id, link);
        }
    }
    (atproto_results, substack_results, err_count)
}
