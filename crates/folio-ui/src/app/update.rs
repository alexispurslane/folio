//! Top-level `FolioApp::update` router and workspace, window, file-menu, preference, panel,
//! and diagnostic capture handlers.

use super::{
    ActiveDrag, ActiveOverlay, CitationIndexPatch, DraggedTab, ExportFormat, FileMenuSubmenu,
    FocusDimmingChoice, FolioApp, FontChoice, HeadingAlignmentChoice, LeftDrawer, Message,
    PlacementChoice, RasterChoice, RightDrawer, StyleChoice, ThemeChoice, WorkerEvent,
};
use crate::doc_widget::LiveTabModel;
use crate::render_list::FocusDimmingMode;
use crate::settings::DocumentCitationSettings;
use crate::theme::ThemePreference;
use crate::workspace::{DocId, DropZone, TabId};
use folio_core::{DocumentBuffer, KeymapMode};
use folio_typo::ArticleFont;
use iced::widget::image;
use iced::{Task, window};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

type ScrollAnchorList = Vec<(TabId, usize, f64)>;

fn capture_doc_scroll_anchors(
    doc_tabs: &[(TabId, f64)],
    buf: &DocumentBuffer,
) -> ScrollAnchorList {
    let mut anchors = Vec::new();
    let count = buf.block_count();
    if count == 0 {
        return anchors;
    }
    for &(tab_id, scroll_y) in doc_tabs {
        let anchor_blk = buf
            .block_at_y(
                (scroll_y - f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)).max(0.0),
            )
            .min(count - 1);
        anchors.push((tab_id, anchor_blk, buf.block_y_offset(anchor_blk)));
    }
    anchors
}

fn restore_doc_scroll_anchors(
    tab_models: &mut HashMap<TabId, LiveTabModel>,
    buf: &DocumentBuffer,
    anchors: ScrollAnchorList,
) {
    let total_h = buf.total_height();
    let count = buf.block_count();
    for (tab_id, anchor_blk, old_y) in anchors {
        if anchor_blk >= count {
            continue;
        }
        let Some(tab) = tab_models.get_mut(&tab_id) else {
            continue;
        };
        let new_y = buf.block_y_offset(anchor_blk);
        let vh = f64::from(tab.last_viewport_height.max(160.0));
        let max_scroll = (total_h - vh + 200.0).max(0.0);
        tab.scroll_y = (tab.scroll_y + (new_y - old_y)).clamp(0.0, max_scroll);
    }
}

fn clear_tab_overlay_caches_for_doc(
    tab_models: &mut HashMap<TabId, LiveTabModel>,
    doc_id: DocId,
) {
    for tab in tab_models.values_mut() {
        if tab.doc_id == doc_id.0 {
            tab.visible_images = Arc::from([]);
            tab.visible_videos = Arc::from([]);
            tab.visible_metadata = None;
        }
    }
}

impl FolioApp {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let was_overlay_open = !matches!(self.overlay, ActiveOverlay::None);
        let is_hot_scroll_or_motion = matches!(
            message,
            Message::MotionFrame(_)
                | Message::FocusVeilTimeout
                | Message::FocusVeilWake
                | Message::Document(crate::doc_widget::DocumentSignal::WheelScrolled { .. })
        );
        let task = self.dispatch_update(message);
        if !is_hot_scroll_or_motion {
            self.sync_motion_targets(was_overlay_open);
            self.sync_platform_shell_state();
        }
        task
    }

    pub(super) fn dispatch_update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Worker(event) => self.update_worker_event(event),
            Message::Document(sig) => self.handle_document_signal(sig),

            Message::NewTabInPane(_)
            | Message::SelectTab(_, _)
            | Message::CloseTab(_, _)
            | Message::TabDragStart(_, _, _)
            | Message::TabHoverDrop(_)
            | Message::TabExitDrop(_, _)
            | Message::TabDropOn(_, _)
            | Message::TabDragCancel => self.update_workspace(message),

            Message::TitlebarDrag
            | Message::WindowDragResize(_)
            | Message::WindowMinimize
            | Message::WindowToggleMaximize
            | Message::WindowMaximizedQueried(_, _)
            | Message::WindowOpened(_, _)
            | Message::WindowResized(_)
            | Message::WindowFocused
            | Message::ClipboardFocusProbeReady(_, _)
            | Message::PlatformSafeInsetsChanged(_)
            | Message::WindowScaleFactorObserved(_)
            | Message::WindowSystemMenu | Message::WindowClose => self.update_window(message),

            Message::DiagnosticCaptureStage(_) | Message::DiagnosticScreenshotReady(_) => {
                self.update_diagnostic_capture(message)
            }

            Message::ToggleFileMenu
            | Message::CloseFileMenu
            | Message::SetFileMenuSubmenu(_)
            | Message::HoverFileMenuSubmenu(_)
            | Message::HoverBlockMenuSubmenu(_)
            | Message::OpenFileDialog
            | Message::OpenRecentFile(_)
            | Message::FileDropped(_)
            | Message::ClearRecentFiles
            | Message::SaveActiveDocument
            | Message::SaveAsActiveDocument
            | Message::ImportFountain
            | Message::ImportFadeIn
            | Message::ImportFdx
            | Message::ExportMarkdown
            | Message::ExportBibtex
            | Message::ExportCslJson
            | Message::ExportHayagrivaYaml
            | Message::ExportHtml
            | Message::ExportFountain
            | Message::ExportFdx
            | Message::ExportScreenplayPdf
            | Message::OpenOrInsertDocumentMetadata => self.update_file_menu(message),

            Message::SelectArticleFont(_)
            | Message::SelectTheme(_) | Message::SystemAppearanceChanged(_)
            | Message::SelectDefaultCitationStyle(_)
            | Message::SelectDefaultPlacement(_)
            | Message::SelectDocumentCitationStyle(_)
            | Message::SelectDocumentPlacement(_)
            | Message::ResetDocumentCitationsToDefault
            | Message::SetAlignment(_)
            | Message::SetHeadingAlignment(_)
            | Message::SetRasterMode(_)
            | Message::SetLigatures(_)
            | Message::SetHyphenation(_)
            | Message::SetHangingPunctuation(_)
            | Message::SetFocusDimming(_)
            | Message::CycleFocusDimming
            | Message::SetTypewriter(_)
            | Message::ToggleTypewriter
            | Message::SetShowPageBreaks(_)
            | Message::TogglePageBreaks
            | Message::SetShowScriptPageBreaks(_)
            | Message::SetShowStatusBar(_)
            | Message::SetHideStatusBarInFocus(_)
            | Message::SetKeymap(_)
            | Message::SetWordStarRing(_)
            | Message::WordStarCtrlChanged(_)
            | Message::WordStarDwellTimeout(_)
            | Message::WordStarSlot { .. }
            | Message::SetSpellcheck(_)
            | Message::SetSmartQuotes(_)
            | Message::SetAutosave(_) | Message::SetConfirmBlockDelete(_)
            | Message::SetReduceMotion(_)
            | Message::StepGhostMinChars(_)
            | Message::SetAuthorField(_, _)
            | Message::StepFontSize(_)
            | Message::StepLineHeight(_)
            | Message::StepMeasure(_) => self.update_preferences(message),

            Message::ToggleChrome
            | Message::ToggleSettings
            | Message::SelectSettingsTab(_)
            | Message::OpenSettingsTab(_)
            | Message::SettingsNavigateBack
            | Message::CloseSettings
            | Message::DismissOverlay
            | Message::ToggleWorkbench
            | Message::ToggleOutline
            | Message::SelectLeftDrawer(_)
            | Message::ToggleLeftDrawer(_)
            | Message::ToggleDocumentMapSection(_)
            | Message::MoveDocumentMapBlocks { .. }
            | Message::ScrollActivePaneFromMap { .. }
            | Message::ScrubActivePaneFromMap(_)
            | Message::ToggleRightPanel
            | Message::SelectRightDrawer(_)
            | Message::ToggleDrawer(_)
            | Message::DismissOverlaySidebars
            | Message::JumpToBlock(_)
            | Message::BookmarksQueryChanged(_)
            | Message::BookmarksPageStep(_)
            | Message::SetLibraryFilter(_)
            | Message::CiteBookmarkKey(_)
            | Message::ForgetUrl(_)
            | Message::ForgetDomain(_) => self.update_panels(message),

            Message::StartFirefoxSyncSignIn
            | Message::FxaRedirectInputChanged(_)
            | Message::CompleteFirefoxSyncSignIn
            | Message::CancelFirefoxSyncSignIn
            | Message::CopyFirefoxAuthUrl
            | Message::FirefoxSignInFinished(_)
            | Message::TriggerCloudSync
            | Message::CloudSyncFinished(_)
            | Message::DisconnectFirefoxSync
            | Message::FaviconFetched(_, _) => self.update_firefox_sync(message),

            Message::OpenInsertPicker(_, _, _, _)
            | Message::OpenInsertBelowPickerFocused
            | Message::OpenConvertPickerFocused
            | Message::InsertBlockType(_, _, _) | Message::InsertPickerClipboardLoaded(_) | Message::InsertPickerPasteBlocks(_, _) | Message::PasteBlocksBelow(_, _) | Message::PasteBlocksBelowReady(_, _, _)
            | Message::BlockPickerQueryChanged(_)
            | Message::BlockPickerGridStep(_)
            | Message::BlockPickerSubmit
            | Message::ReplaceImageBlock(_, _)
            | Message::ReplaceTransclusionBlock(_, _)
            | Message::RefreshTransclusions
            | Message::BlockGripperPress(_, _, _, _)
            | Message::BlockDragMove(_) | Message::TouchBlockDragMove(_)
            | Message::BlockDragRelease
            | Message::ShiftHeldChanged(_)
            | Message::DeleteSelectedBlocks
            | Message::BlockMenuConvert(_, _, _)
            | Message::ConfirmConvertToMetadata
            | Message::CancelConvertToMetadata
            | Message::ToggleConvertToMetadataChoice
            | Message::SubmitConvertToMetadataChoice
            | Message::BlockMenuCopy(_, _) | Message::BlockMenuCut(_, _)
            | Message::BlockMenuDuplicate(_, _)
            | Message::BlockMenuDelete(_, _) | Message::RequestDeleteBlocks(_, _)
            | Message::ToggleDeleteBlocksDontAskAgain(_) | Message::ConfirmDeleteBlocks | Message::CancelDeleteBlocks
            | Message::ToggleDualDialogue(_) => self.update_block_actions(message),

            other => self.update_editing_and_tools(other),
        }
    }

    fn update_editing_and_tools(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ContextCut
            | Message::ContextCopy
            | Message::ContextPaste
            | Message::ContextPasteReady(_)
            | Message::ContextSelectAll
            | Message::ContextUndo
            | Message::ContextRedo
            | Message::ContextInsertCitation
            | Message::ContextOpenLink(_, _) => self.update_context_menu(message),

            Message::SetFocusFilter(_)
            | Message::StepFocusFilter(_)
            | Message::ClearFocusFilter
            | Message::FocusEntityAtCaret => self.update_focus_filter(message),

            Message::SelectionFormat(action) => self.update_selection_format(action),
            Message::BlockExport(action) => self.update_block_export(action),
            Message::VideoPlayer(action) => self.update_video_player(action),
            Message::UnicodePicker(action) => self.update_unicode_picker(action),
            Message::BlockFlag(action) => self.handle_block_flag_action(action),
            Message::Metadata(action) => self.update_metadata_action(action),
            Message::EntitiesInspector(action) => self.update_entities_inspector(action),
            Message::SessionTimer(action) => self.update_session_timer(action),
            Message::SessionTimerTick => self.handle_session_timer_tick(),
            Message::Integrations(action) => self.update_integrations(action),
            Message::Update(action) => self.update_app_updater(action),
            Message::AutosaveTick => self.handle_autosave_tick(),
            Message::MotionFrame(now) => self.handle_motion_frame(now),
            Message::FocusVeilTimeout => self.handle_focus_veil_timeout(),
            Message::FocusVeilWake => self.handle_focus_veil_wake(),
            Message::TouchLongPressTick { pane_id, seq } => {
                self.handle_touch_long_press_tick(pane_id, seq)
            }
            Message::RequestQuit => self.handle_request_quit(),
            Message::UnsavedDialog(action) => self.handle_unsaved_dialog_action(action),
            Message::AddAltLine(block_idx) => self.handle_add_alt_line(block_idx),
            Message::CycleAltLine { block_idx, forward } => {
                self.handle_cycle_alt_line(block_idx, forward)
            }
            Message::ResolveExternalDiskConflict { canon_path, reload } => {
                self.resolve_external_disk_conflict(canon_path, reload)
            }

            Message::AcceptAutocompleteIndex(_)
            | Message::AcceptSlashBlockType(_)
            | Message::CloseAutocomplete
            | Message::TriggerEnrich(_)
            | Message::EnrichmentFinished { .. }
            | Message::OpenCitationEditor(_)
            | Message::CloseCitationEditor
            | Message::EditorTitleChanged(_)
            | Message::EditorAuthorsChanged(_)
            | Message::EditorDateChanged(_)
            | Message::EditorAccessedChanged(_)
            | Message::EditorEntryTypeSelected(_)
            | Message::EditorContainerChanged(_)
            | Message::EditorPublisherChanged(_)
            | Message::EditorVolumeChanged(_)
            | Message::EditorIssueChanged(_)
            | Message::EditorPagesChanged(_)
            | Message::EditorDoiChanged(_)
            | Message::EnrichFromEditor
            | Message::SaveCitationEditor
            | Message::LibraryReloaded { .. } => self.update_citations(message),

            Message::KillRingQueryChanged(_)
            | Message::KillRingPick(_)
            | Message::CloseKillRingPicker => self.update_kill_ring(message),

            Message::ToggleSpellcheck
            | Message::ApplySpellSuggestion { .. }
            | Message::AddWordToDictionary(_)
            | Message::IgnoreWordInSession(_)
            | Message::StepSpellingIssue { .. }
            | Message::FocusSpellingIssueAt(_)
            | Message::AutoCorrectFocusedIssue
            | Message::AutoCorrectAllIssues
            | Message::CancelSpellFixAll => self.update_spellcheck(message),

            Message::OpenSearchPanel { .. }
            | Message::SetSearchMode(_)
            | Message::SearchQueryChanged(_)
            | Message::SearchReplacementChanged(_)
            | Message::SearchPreviewOverrideChanged(_)
            | Message::ResetSearchPreviewOverride
            | Message::ToggleSearchRegex
            | Message::ToggleSearchExactCase
            | Message::SetSearchBlockScope(_)
            | Message::StepSearchMatch { .. }
            | Message::FocusSearchMatchAt(_)
            | Message::ReplaceFocusedSearchMatch
            | Message::ReplaceAllSearchMatches
            | Message::CancelReplaceAll
            | Message::IgnoreFocusedSearchMatch
            | Message::ClearIgnoredSearchMatches => self.update_search(message),

            Message::Palette(msg) => self.update_command_palette(msg),

            _ => Task::none(),
        }
    }

    fn drain_index_hub_writebacks(&mut self) {
        const WRITEBACK_DRAIN_BUDGET: usize = 16;
        let open_docs = &self.documents;
        let writebacks = self
            .services
            .index_hub
            .drain_writebacks_matching(WRITEBACK_DRAIN_BUDGET, |wb| {
                open_docs.contains_key(&DocId(wb.doc_id))
            });
        for wb in writebacks {
            let doc_id = DocId(wb.doc_id);
            let reload_meta = match &wb.patch {
                folio_core::TreePatch::ReloadFromDisk {
                    disk_sha256,
                    force_overwrite,
                    ..
                } => Some((disk_sha256.clone(), *force_overwrite)),
                _ => None,
            };
            if let Some((ref disk_sha256, force_overwrite)) = reload_meta
                && !force_overwrite
                && self.documents.get(&doc_id).is_some_and(|open| open.dirty)
            {
                self.record_concurrent_reload_conflict(doc_id, disk_sha256.clone());
                continue;
            }
            let Some(doc_handle) = self.documents.get(&doc_id).map(|open| open.doc.clone()) else {
                continue;
            };
            let doc_tabs: Vec<(TabId, f64)> = self
                .tab_models
                .iter()
                .filter(|(_, tab)| tab.doc_id == doc_id.0)
                .map(|(&tab_id, tab)| (tab_id, tab.scroll_y))
                .collect();
            let tab_models = &mut self.tab_models;
            let outcome = doc_handle.apply_writeback_observed(
                wb,
                |buf| capture_doc_scroll_anchors(&doc_tabs, buf),
                |buf, anchors| restore_doc_scroll_anchors(tab_models, buf, anchors),
            );

            if let Some((disk_sha256, force_overwrite)) = reload_meta {
                if outcome.changed {
                    self.on_external_disk_reload_committed(doc_id, disk_sha256);
                } else if !force_overwrite {
                    self.record_concurrent_reload_conflict(doc_id, disk_sha256);
                }
                continue;
            }

            if outcome.changed && outcome.origin == folio_core::EditOrigin::DerivedLayout {
                clear_tab_overlay_caches_for_doc(&mut self.tab_models, doc_id);
                let (h, ver) = doc_handle.read(|buf| {
                    (
                        buf.non_omitted_height_between(0, buf.block_count()),
                        buf.version(),
                    )
                });
                self.session_timer.sync_unmodified_baseline(doc_id, h, ver);
            }

            if outcome.changed
                && matches!(
                    outcome.origin,
                    folio_core::EditOrigin::DerivedBibliography
                        | folio_core::EditOrigin::DerivedTransclusion
                )
            {
                let (words, paragraphs, block_count) = doc_handle.read(|buf| {
                    (
                        buf.total_words(),
                        buf.non_empty_block_count(),
                        buf.block_count(),
                    )
                });
                if let Some(open) = self.documents.get_mut(&doc_id) {
                    open.word_count = words;
                    open.paragraph_count = paragraphs;
                }
                self.clamp_tab_models_for_doc(doc_id, block_count);
                if outcome.origin == folio_core::EditOrigin::DerivedTransclusion {
                    self.bump_doc_layout_epochs(doc_id);
                }
                if self.settings.panels.outline_open && self.active_doc_id() == Some(doc_id) {
                    self.refresh_active_outline();
                }
            }
        }
        // If the budget capped this turn after burst coalescing, re-arm the push event so the
        // remaining writebacks drain on the next update turn without polling timers.
        if self.services.index_hub.has_pending_writebacks() {
            let _ = self.worker_events_tx.send(WorkerEvent::WritebackReady);
        }
    }

    fn bump_doc_layout_epochs(&mut self, doc_id: DocId) {
        for tab in self.tab_models.values_mut().filter(|t| t.doc_id == doc_id.0) {
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        }
    }

    fn update_worker_event(&mut self, event: WorkerEvent) -> Task<Message> {
        match event {
            WorkerEvent::WritebackReady => {
                self.drain_index_hub_writebacks();
                Task::none()
            }
            WorkerEvent::CitationsUpdated {
                doc_id,
                labels_changed: _,
            } => {
                if self.settings.panels.outline_open
                    && self.active_doc_id().is_some_and(|id| id.0 == doc_id)
                {
                    self.refresh_active_outline();
                }
                Task::none()
            }
            WorkerEvent::CitationIndexUpdated(patch) => self.handle_citation_index_updated(patch),
            WorkerEvent::SpellUpdated { doc_id, .. } => {
                if self.active_doc_id() != Some(DocId(doc_id)) {
                    return Task::none();
                }
                self.reconcile_focused_spell_issue();
                if self.settings.panels.outline_open {
                    self.refresh_active_doc_map();
                    self.refresh_active_outline();
                }
                Task::none()
            }
            WorkerEvent::SpellFixAllProgress {
                job_id,
                completed,
                total,
            } => self.handle_spell_fix_all_progress(job_id, completed, total),
            WorkerEvent::SpellFixAllReady {
                job_id,
                doc_id,
                doc_version,
                replacements,
            } => self.handle_spell_fix_all_ready(job_id, doc_id, doc_version, replacements),
            WorkerEvent::EntityIndexUpdated { doc_id, .. } => {
                self.refresh_open_script_autocomplete(doc_id);
                if self.active_doc_id() == Some(DocId(doc_id)) {
                    if self.is_right_drawer_open(RightDrawer::Entities) {
                        self.refresh_entity_occurrences_cache();
                    }
                    self.refresh_active_focus_filter_cache();
                }
                Task::none()
            }
            WorkerEvent::ScreenplayPageBreaksUpdated {
                doc_id,
                doc_version,
                paper_size: _,
                map,
            } => {
                if let Some(open) = self.documents.get_mut(&DocId(doc_id))
                    && open
                        .screenplay_page_breaks
                        .as_ref()
                        .is_none_or(|(prev_ver, _)| doc_version >= *prev_ver)
                {
                    open.screenplay_page_breaks = Some((doc_version, map));
                }
                Task::none()
            }
            WorkerEvent::SearchUpdated { .. } => {
                let task = self.handle_search_worker_update();
                if self.settings.panels.outline_open {
                    self.refresh_active_outline();
                }
                task
            }
            WorkerEvent::FaviconReady { domain, bytes } => {
                self.citations_ui
                    .insert_favicon_handle(domain, image::Handle::from_bytes(bytes));
                Task::none()
            }
            WorkerEvent::ImageLoaded { key, loaded } => self.handle_image_loaded(key, loaded),
            WorkerEvent::VideoPosterReady { key, loaded } => {
                self.handle_video_poster_ready(key, loaded)
            }
            WorkerEvent::FocusFilterTurnsReady {
                seq,
                doc_id,
                doc_version,
                mask_bits,
                turns,
            } => self.handle_focus_filter_turns_ready(
                super::focus_filter::FocusFilterTurnsReadyPayload {
                    seq,
                    doc_id,
                    doc_version,
                    mask_bits,
                    turns,
                },
            ),
            WorkerEvent::DocumentLoaded {
                pane_id,
                path,
                payload,
            } => self.handle_document_loaded(crate::workspace::PaneId(pane_id), path, payload),
            WorkerEvent::FrameGeometryReady(geom) => self.handle_frame_geometry_ready(*geom),
            WorkerEvent::PaneViewportSized {
                tab_id,
                width,
                height,
            } => {
                if let Some(tab) = self.tab_models.get_mut(&TabId(tab_id)) {
                    tab.last_viewport_width = width;
                    tab.last_viewport_height = height;
                }
                self.sync_height_worker_typography_if_active_tab(TabId(tab_id));
                Task::none()
            }
            WorkerEvent::AutosaveCompleted {
                job_id,
                doc_id,
                doc_version,
                ok,
                completed_at_ms,
            } => self.handle_autosave_completed(super::autosave_ops::AutosaveCompletion {
                job_id,
                doc_id,
                doc_version,
                ok,
                completed_at_ms,
            }),
            WorkerEvent::SystemFontsReady => {
                if let Ok(mut layout) = self.services.layout.lock() {
                    layout.clear_caches();
                }
                self.services.block_cache.clear();
                if let Ok(mut cpu) = self.services.cpu_doc_cache.lock() {
                    cpu.retain_panes(|_| false);
                }
                Task::none()
            }
            WorkerEvent::ExternalDiskConflict(c) => self.handle_external_disk_conflict(*c),
            ev @ (WorkerEvent::PlatformSurroundingEditsReady
            | WorkerEvent::PlatformBackPressed
            | WorkerEvent::PlatformUndo
            | WorkerEvent::PlatformRedo
            | WorkerEvent::PlatformSafeInsetsChanged(_) | WorkerEvent::PlatformSystemAppearanceChanged(_)
            | WorkerEvent::PlatformClipboardMetaChanged { .. }
            | WorkerEvent::PlatformOAuthCallback(_)
            | WorkerEvent::PlatformOAuthAuthSheetCancelled
            | WorkerEvent::PlatformLifecycleSuspended
            | WorkerEvent::PlatformHostSaveCompleted { .. }
            | WorkerEvent::ExternalBytesOpened { .. }) => self.handle_platform_worker_event(ev),
        }
    }

    fn handle_citation_index_updated(&mut self, patch: CitationIndexPatch) -> Task<Message> {
        let is_replace = matches!(patch, CitationIndexPatch::Replace(_));
        match patch {
            CitationIndexPatch::Replace(fresh) => {
                self.citations_ui.search_index.store(fresh);
            }
            CitationIndexPatch::DocUsages(batches) => {
                self.citations_ui.search_index.rcu(|current| {
                    super::citations_ops::apply_doc_usage_batches(current, &batches)
                });
            }
        }
        if is_replace {
            self.services.citation_worker.notify_library_updated();
        }
        if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
            return self.refresh_bookmarks_drawer_cache();
        }
        Task::none()
    }

    fn handle_frame_geometry_ready(
        &mut self,
        geom: crate::doc_widget::FrameGeometryUpdate,
    ) -> Task<Message> {
        let tab_id = TabId(geom.tab_id);
        let new_epoch = self
            .tab_models
            .get_mut(&tab_id)
            .and_then(|tab| tab.apply_frame_geometry(geom).then_some(tab.images_layout_epoch));
        self.sync_height_worker_typography_if_active_tab(tab_id);
        self.sync_selection_toolbar_on_change();
        self.refresh_unresolved_visible_transclusions(tab_id);
        if let Some(epoch) = new_epoch
            && epoch != self.media.last_images_epoch
        {
            self.media.last_images_epoch = epoch;
            if self.settings.panels.outline_open {
                self.refresh_active_doc_map();
            }
        }
        Task::none()
    }

    fn update_workspace(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::NewTabInPane(pane_id) => {
                self.dismiss_all_modals_and_popups();
                let doc_id = self.create_untitled_document();
                let title = self.documents[&doc_id].title.clone();
                let doc_handle = self.documents[&doc_id].doc.clone();
                if let Some(tab_id) = self.workspace.open_tab_in_pane(pane_id, doc_id, title) {
                    self.tab_models.insert(
                        tab_id,
                        LiveTabModel::new(doc_id.0, doc_handle, self.settings.keymap_mode),
                    );
                }
                self.workspace.focus_pane(pane_id);
                self.on_active_document_changed();
                self.focus_editor()
            }
            Message::SelectTab(pane_id, idx) => {
                self.workspace.select_tab(pane_id, idx);
                self.workspace.focus_pane(pane_id);
                self.on_active_document_changed();
                self.focus_editor()
            }
            Message::CloseTab(pane_id, idx) => self.request_close_tab(pane_id, idx),
            Message::TabDragStart(pane_id, tab_idx, title) => {
                let from_was_focused = self.workspace.focused_pane == pane_id;
                self.workspace.select_tab(pane_id, tab_idx);
                self.on_active_document_changed();
                let sole_tab = self.workspace.is_single_pane()
                    && self
                        .workspace
                        .tabs_of(pane_id)
                        .is_some_and(|t| t.len() <= 1);
                if !self.responsive_metrics().allows_pane_splitting() || sole_tab {
                    self.drag.clear_tab();
                } else {
                    self.drag = ActiveDrag::Tab(DraggedTab {
                        from_pane: pane_id,
                        from_tab_idx: tab_idx,
                        title,
                        from_was_focused,
                    });
                }
                self.hover.drop = None;
                Task::none()
            }
            Message::TabHoverDrop(target) => {
                if !self.responsive_metrics().allows_pane_splitting() {
                    self.hover.drop = None;
                } else if self.drag.is_tab() {
                    self.hover.drop = target;
                }
                Task::none()
            }
            Message::TabExitDrop(pane_id, zone) => {
                if self.hover.drop == Some((pane_id, zone)) {
                    self.hover.drop = None;
                }
                Task::none()
            }
            Message::TabDropOn(to_pane, zone) => {
                let dragged = match std::mem::take(&mut self.drag) {
                    ActiveDrag::Tab(drag) => Some(drag),
                    other => {
                        self.drag = other;
                        None
                    }
                };
                if (self.responsive_metrics().allows_pane_splitting()
                    || matches!(zone, DropZone::TabSlot(_)))
                    && let Some(drag) = dragged
                    && self
                        .workspace
                        .drop_tab(drag.from_pane, drag.from_tab_idx, to_pane, zone)
                {
                    self.reconcile_closed_tabs_and_docs();
                    self.on_active_document_changed();
                }
                self.hover.drop = None;
                self.focus_editor()
            }
            Message::TabDragCancel => {
                self.drag.clear_tab();
                self.hover.drop = None;
                self.focus_editor()
            }
            _ => Task::none(),
        }
    }

    pub(super) fn query_initial_window_scale_task() -> Task<Message> {
        window::oldest().then(|id| {
            id.map(|w| {
                Task::batch([
                    window::scale_factor(w).map(Message::WindowScaleFactorObserved),
                    window::size(w).map(Message::WindowResized),
                ])
            })
            .unwrap_or_else(Task::none)
        })
    }

    fn update_window(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TitlebarDrag => {
                self.overlay.close_file_menu();
                window::oldest().then(|id| id.map(window::drag).unwrap_or_else(Task::none))
            }
            Message::WindowDragResize(dir) => {
                self.overlay.close_file_menu();
                window::oldest().then(move |id| {
                    id.map(|w| window::drag_resize(w, dir))
                        .unwrap_or_else(Task::none)
                })
            }
            Message::WindowMinimize => {
                self.overlay.close_file_menu();
                window::oldest().then(|id| {
                    id.map(|w| window::minimize(w, true))
                        .unwrap_or_else(Task::none)
                })
            }
            Message::WindowToggleMaximize => {
                self.overlay.close_file_menu();
                window::oldest().then(|id| {
                    id.map(|w| {
                        window::is_maximized(w).map(move |m| Message::WindowMaximizedQueried(w, m))
                    })
                    .unwrap_or_else(Task::none)
                })
            }
            Message::WindowMaximizedQueried(id, is_max) => {
                let target = !is_max;
                self.chrome.window_maximized = target;
                window::maximize(id, target)
            }
            Message::WindowOpened(id, size) => Task::batch([
                self.handle_window_resized(size),
                self.handle_window_focused(),
                window::scale_factor(id).map(Message::WindowScaleFactorObserved),
                window::size(id).map(Message::WindowResized),
            ]),
            Message::WindowResized(size) => self.handle_window_resized(size),
            Message::WindowFocused => self.handle_window_focused(),
            Message::ClipboardFocusProbeReady(seq, text) => {
                self.handle_clipboard_focus_probe_ready(seq, text)
            }
            Message::PlatformSafeInsetsChanged(insets) => self.handle_safe_insets_changed(insets),
            Message::WindowScaleFactorObserved(scale) => {
                self.handle_window_scale_factor_observed(scale)
            }
            Message::WindowSystemMenu => {
                self.overlay.close_file_menu();
                window::oldest()
                    .then(|id| id.map(window::show_system_menu).unwrap_or_else(Task::none))
            }
            Message::WindowClose => self.handle_request_quit(),
            _ => Task::none(),
        }
    }

    fn update_diagnostic_capture(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::DiagnosticCaptureStage(0) => {
                let scene = std::env::var("FOLIO_SCREENSHOT_SCENE").unwrap_or_default();
                let mut tasks = Vec::new();
                match scene.as_str() {
                    "sidebars" => {
                        tasks.push(self.dispatch_update(Message::ToggleOutline));
                        tasks.push(
                            self.dispatch_update(Message::SelectLeftDrawer(LeftDrawer::Spelling)),
                        );
                        tasks.push(self.dispatch_update(Message::ToggleRightPanel));
                    }
                    "settings_dark" => {
                        tasks.push(
                            self.dispatch_update(Message::SelectTheme(ThemeChoice(
                                ThemePreference::DarkInk,
                            ))),
                        );
                        tasks.push(self.dispatch_update(Message::SelectArticleFont(FontChoice(
                            ArticleFont::StixTwoText,
                        ))));
                        tasks.push(self.dispatch_update(Message::ToggleSettings));
                    }
                    "split" => {
                        let pane_id = self.workspace.focused_pane;
                        let tab_count = self
                            .workspace
                            .tabs_of(pane_id)
                            .map(|tabs| tabs.len())
                            .unwrap_or(0);
                        if tab_count >= 2 {
                            tasks.push(self.dispatch_update(Message::TabDragStart(
                                pane_id,
                                tab_count - 1,
                                String::from("split"),
                            )));
                            tasks.push(
                                self.dispatch_update(Message::TabDropOn(pane_id, DropZone::Right)),
                            );
                        }
                    }
                    _ => {}
                }
                tasks.push(Task::perform(
                    crate::platform::sleep(crate::platform::Duration::from_millis(500)),
                    |_| Message::DiagnosticCaptureStage(1),
                ));
                Task::batch(tasks)
            }
            Message::DiagnosticCaptureStage(_) => window::oldest().then(|id| {
                id.map(|w| window::screenshot(w).map(Message::DiagnosticScreenshotReady))
                    .unwrap_or_else(Task::none)
            }),
            Message::DiagnosticScreenshotReady(shot) => {
                if let Ok(path) = std::env::var("FOLIO_SCREENSHOT_OUT")
                    && !path.is_empty()
                {
                    if let Err(err) = ::image::save_buffer(
                        &path,
                        &shot.rgba,
                        shot.size.width,
                        shot.size.height,
                        ::image::ColorType::Rgba8,
                    ) {
                        eprintln!("FOLIO_SCREENSHOT_ERR {err}");
                    } else {
                        eprintln!(
                            "FOLIO_SCREENSHOT_OK {}x{} scale={} path={}",
                            shot.size.width, shot.size.height, shot.scale_factor, path
                        );
                    }
                }
                iced::exit()
            }
            _ => Task::none(),
        }
    }

    fn update_file_menu(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleFileMenu => {
                if self.overlay.is_file_menu() {
                    self.overlay.close_file_menu();
                    return self.focus_editor();
                }
                self.open_overlay(ActiveOverlay::FileMenu(FileMenuSubmenu::None));
                self.blur_all_inputs()
            }
            Message::CloseFileMenu => {
                self.overlay.close_file_menu();
                self.focus_editor()
            }
            Message::SetFileMenuSubmenu(sub) => {
                if let ActiveOverlay::FileMenu(ref mut current) = self.overlay {
                    *current = if *current == sub {
                        FileMenuSubmenu::None
                    } else {
                        sub
                    };
                }
                Task::none()
            }
            Message::HoverFileMenuSubmenu(sub) => {
                if let ActiveOverlay::FileMenu(ref mut current) = self.overlay {
                    *current = sub;
                }
                Task::none()
            }
            Message::HoverBlockMenuSubmenu(sub) => {
                if let Some(menu) = self.overlay.as_block_menu_mut() {
                    menu.open_submenu = sub;
                }
                Task::none()
            }
            Message::OpenFileDialog => {
                self.overlay.close_chrome_overlay();
                self.open_file_dialog_action()
            }
            Message::OpenRecentFile(path) | Message::FileDropped(path) => {
                self.overlay.close_chrome_overlay();
                let pane = self.workspace.focused_pane;
                self.open_path_in_pane(pane, path)
            }
            Message::ClearRecentFiles => {
                self.settings.recent_files.clear();
                if let ActiveOverlay::FileMenu(ref mut sub) = self.overlay {
                    *sub = FileMenuSubmenu::None;
                }
                self.persist_settings();
                self.status_toast = "Cleared recent files".into();
                Task::none()
            }
            Message::SaveActiveDocument => {
                self.overlay.close_chrome_overlay();
                self.save_active_document(false);
                Task::none()
            }
            Message::SaveAsActiveDocument => {
                self.overlay.close_chrome_overlay();
                self.save_active_document(true);
                Task::none()
            }
            Message::ImportFountain => {
                self.run_import_menu_action("Fountain Screenplay", &["fountain"])
            }
            Message::ImportFadeIn => {
                self.run_import_menu_action("Fade In Screenplay", &["fadein", "osf"])
            }
            Message::ImportFdx => self.run_import_menu_action("Final Draft", &["fdx"]),
            Message::ExportMarkdown => self.run_export_menu_action("Markdown", "md"),
            Message::ExportBibtex => self.run_export_menu_action("BibTeX", "bib"),
            Message::ExportCslJson => self.run_export_menu_action("CSL-JSON", "json"),
            Message::ExportHayagrivaYaml => self.run_export_menu_action("Hayagriva YAML", "yaml"),
            Message::ExportHtml => self.run_export_menu_action("HTML Essay", "html"),
            Message::ExportFountain => self.run_export_menu_action("Fountain", "fountain"),
            Message::ExportFdx => self.run_export_menu_action("Final Draft", "fdx"),
            Message::ExportScreenplayPdf => self.run_export_menu_action("Screenplay PDF", "pdf"),
            Message::OpenOrInsertDocumentMetadata => self.open_or_insert_document_metadata(),
            _ => Task::none(),
        }
    }

    fn run_export_menu_action(&mut self, label: &'static str, ext: &'static str) -> Task<Message> {
        self.overlay.close_chrome_overlay();
        self.export_active(ExportFormat { label, ext });
        Task::none()
    }

    fn set_show_page_breaks(&mut self, enabled: bool, notify: bool) -> Task<Message> {
        self.settings.canvas_guides.show_page_breaks = enabled;
        self.persist_settings();
        if notify {
            self.status_toast = if enabled {
                "Soft page breaks shown".into()
            } else {
                "Soft page breaks hidden".into()
            };
        }
        Task::none()
    }

    fn apply_typography_change(&mut self) {
        self.sync_typography_from_settings();
        self.persist_settings();
        self.notify_typography_changed();
        if self.settings.panels.outline_open {
            self.refresh_active_doc_map();
        }
        if self.overlay.is_settings() {
            self.ensure_font_preview_fresh();
        }
    }

    fn update_preferences(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectArticleFont(FontChoice(font)) => {
                self.settings.article_font = font;
                self.apply_typography_change();
                Task::none()
            }
            Message::SelectTheme(ThemeChoice(theme)) => {
                self.settings.theme = theme;
                self.persist_settings();
                self.sync_platform_theme();
                if self.overlay.is_settings() {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }
            Message::SystemAppearanceChanged(a) => self.handle_system_appearance_changed(a),
            Message::SelectDefaultCitationStyle(StyleChoice(style)) => {
                self.settings.citation_style = style;
                self.services
                    .citation_worker
                    .set_default_config(folio_cite::CitationDocConfig {
                        style: self.settings.citation_style,
                        placement: self.settings.placement,
                    });
                self.persist_settings();
                self.status_toast =
                    format!("Default citation style set to {}", style.display_name());
                Task::none()
            }
            Message::SelectDefaultPlacement(placement) => {
                self.settings.placement = placement;
                self.services
                    .citation_worker
                    .set_default_config(folio_cite::CitationDocConfig {
                        style: self.settings.citation_style,
                        placement: self.settings.placement,
                    });
                self.persist_settings();
                self.status_toast =
                    format!("Default placement set to {}", placement.display_name());
                Task::none()
            }
            Message::SelectDocumentCitationStyle(StyleChoice(style)) => {
                self.update_active_doc_citation_settings(Some(style), None)
            }
            Message::SelectDocumentPlacement(PlacementChoice(placement)) => {
                self.update_active_doc_citation_settings(None, Some(placement))
            }
            Message::ResetDocumentCitationsToDefault => self.reset_active_doc_citation_settings(),
            Message::SetAlignment(mode) => {
                if self.settings.alignment != mode {
                    self.settings.alignment = mode;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetHeadingAlignment(HeadingAlignmentChoice(mode)) => {
                if self.settings.heading_alignment != mode {
                    self.settings.heading_alignment = mode;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetRasterMode(RasterChoice(mode)) => {
                if self.settings.raster_mode != mode {
                    self.settings.raster_mode = mode;
                    self.persist_settings();
                }
                Task::none()
            }
            Message::SetLigatures(enabled) => {
                if self.settings.opentype.enable_ligatures != enabled {
                    self.settings.opentype.enable_ligatures = enabled;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetHyphenation(enabled) => {
                if self.settings.opentype.enable_hyphenation != enabled {
                    self.settings.opentype.enable_hyphenation = enabled;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetHangingPunctuation(enabled) => {
                if self.settings.opentype.enable_hanging_punctuation != enabled {
                    self.settings.opentype.enable_hanging_punctuation = enabled;
                    self.apply_typography_change();
                }
                Task::none()
            }
            other => self.update_writing_preferences(other),
        }
    }

    fn update_writing_preferences(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SetFocusDimming(FocusDimmingChoice(mode)) => self.set_focus_dimming(mode),
            Message::CycleFocusDimming => {
                let next = match self.settings.focus_dimming {
                    FocusDimmingMode::Off => FocusDimmingMode::Paragraph,
                    FocusDimmingMode::Paragraph => FocusDimmingMode::Sentence,
                    FocusDimmingMode::Sentence => FocusDimmingMode::Off,
                };
                self.set_focus_dimming(next)
            }
            Message::SetTypewriter(enabled) => self.set_typewriter_scroll(enabled),
            Message::ToggleTypewriter => self.set_typewriter_scroll(!self.settings.typewriter_scroll),
            Message::SetShowPageBreaks(enabled) => self.set_show_page_breaks(enabled, false),
            Message::TogglePageBreaks => {
                self.set_show_page_breaks(!self.settings.canvas_guides.show_page_breaks, true)
            }
            Message::SetShowScriptPageBreaks(enabled) => {
                self.settings.canvas_guides.show_script_page_breaks = enabled;
                self.persist_settings();
                Task::none()
            }
            Message::SetShowStatusBar(enabled) => self.set_show_status_bar(enabled),
            Message::SetHideStatusBarInFocus(enabled) => {
                self.set_hide_status_bar_in_focus(enabled)
            }
            Message::SetKeymap(mode) => self.apply_keymap_mode(mode),
            Message::SetWordStarRing(ring) => self.set_wordstar_ring(ring),
            Message::WordStarCtrlChanged(held) => self.handle_wordstar_ctrl_changed(held),
            Message::WordStarDwellTimeout(epoch) => self.handle_wordstar_dwell_timeout(epoch),
            Message::WordStarSlot {
                slot,
                select,
                from_mouse,
            } => self.handle_wordstar_slot(slot, select, from_mouse),
            Message::SetSpellcheck(enabled) => self.apply_spellcheck_enabled(enabled),
            Message::SetSmartQuotes(enabled) => {
                self.settings.writing.smart_quotes = enabled;
                self.persist_settings();
                Task::none()
            }
            Message::SetAutosave(enabled) => self.set_autosave_enabled(enabled),
            Message::SetConfirmBlockDelete(enabled) => self.set_confirm_block_delete(enabled),
            Message::SetReduceMotion(enabled) => self.set_reduce_motion(enabled),
            Message::SetAuthorField(field, value) => {
                self.settings.author.set_field(field, value);
                self.persist_settings();
                Task::none()
            }
            Message::StepGhostMinChars(delta) => {
                let next = (i16::from(self.settings.ghost_min_chars) + i16::from(delta)).clamp(
                    folio_spell::MIN_GHOST_MIN_CHARS as i16,
                    folio_spell::MAX_GHOST_MIN_CHARS as i16,
                ) as u8;
                if self.settings.ghost_min_chars != next {
                    self.settings.ghost_min_chars = next;
                    self.services.ghost_min_chars.store(next, Ordering::Release);
                    self.refresh_active_word_ghost();
                    self.persist_settings();
                }
                Task::none()
            }
            Message::StepFontSize(delta) => {
                self.settings.font_size_px = (self.settings.font_size_px + delta).clamp(12.0, 28.0);
                self.apply_typography_change();
                Task::none()
            }
            Message::StepLineHeight(delta) => {
                let next = ((self.settings.line_height_mult + delta) * 20.0).round() / 20.0;
                self.settings.line_height_mult = next.clamp(1.1, 2.4);
                self.apply_typography_change();
                Task::none()
            }
            Message::StepMeasure(delta) => {
                self.settings.measure_px = (self.settings.measure_px + delta).clamp(440.0, 960.0);
                self.apply_typography_change();
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn update_active_doc_citation_settings(
        &mut self,
        style: Option<folio_cite::CitationStyle>,
        placement: Option<folio_cite::BibliographyPlacement>,
    ) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let (saved_path, next_cfg) = {
            let Some(open) = self.documents.get_mut(&doc_id) else {
                return Task::none();
            };
            if let Some(s) = style {
                open.citation_style = s;
            }
            if let Some(p) = placement {
                open.placement = p;
            }
            open.has_custom_citation_settings = true;
            let cfg = folio_cite::CitationDocConfig {
                style: open.citation_style,
                placement: open.placement,
            };
            let saved = open.path.clone().map(|p| {
                (
                    p,
                    DocumentCitationSettings {
                        citation_style: open.citation_style,
                        placement: open.placement,
                    },
                )
            });
            (saved, cfg)
        };
        if let Some((path, cfg)) = saved_path {
            self.settings.document_citations.insert(path, cfg);
            self.persist_settings();
        }
        self.services
            .citation_worker
            .set_doc_config(doc_id.0, next_cfg);
        Task::none()
    }

    fn reset_active_doc_citation_settings(&mut self) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let default_style = self.settings.citation_style;
        let default_placement = self.settings.placement;
        let saved_path = self.documents.get_mut(&doc_id).and_then(|open| {
            open.citation_style = default_style;
            open.placement = default_placement;
            open.has_custom_citation_settings = false;
            open.path.clone()
        });
        if let Some(path) = saved_path {
            self.settings.document_citations.remove(&path);
            self.persist_settings();
        }
        self.services.citation_worker.set_doc_config(
            doc_id.0,
            folio_cite::CitationDocConfig {
                style: default_style,
                placement: default_placement,
            },
        );
        Task::none()
    }

    fn set_focus_dimming(&mut self, mode: FocusDimmingMode) -> Task<Message> {
        if self.settings.focus_dimming != mode {
            self.settings.focus_dimming = mode;
            self.persist_settings();
        }
        Task::none()
    }

    fn set_typewriter_scroll(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.typewriter_scroll != enabled {
            self.settings.typewriter_scroll = enabled;
            self.persist_settings();
        }
        for tab in self.tab_models.values_mut() {
            tab.resume_typewriter();
        }
        Task::none()
    }

    fn set_show_status_bar(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.show_status_bar != enabled {
            self.settings.show_status_bar = enabled;
            self.persist_settings();
        }
        Task::none()
    }

    fn set_hide_status_bar_in_focus(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.focus_chrome.hide_status_bar_in_focus != enabled {
            self.settings.focus_chrome.hide_status_bar_in_focus = enabled;
            self.persist_settings();
        }
        Task::none()
    }

    fn apply_keymap_mode(&mut self, mode: KeymapMode) -> Task<Message> {
        if self.settings.keymap_mode != mode {
            self.settings.keymap_mode = mode;
            self.input.wordstar_hud.dismiss();
            self.sync_wordstar_rail_motion();
            for tab in self.tab_models.values_mut() {
                tab.keymap.set_mode(self.settings.keymap_mode);
            }
            self.persist_settings();
            self.status_toast = match self.settings.keymap_mode {
                KeymapMode::Emacs => "Switched to Emacs keybindings".into(),
                KeymapMode::Cua => "Switched to CUA keybindings".into(),
                KeymapMode::WordStar => "Switched to WordStar grammar keybindings".into(),
            };
        }
        Task::none()
    }

    pub(super) fn refresh_active_word_ghost(&mut self) {
        let spellcheck_enabled = self.settings.spellcheck_enabled;
        let services = Arc::clone(&self.services);
        let Some(tab) = self.active_tab_model_mut() else {
            return;
        };
        let doc_handle = tab.doc.clone();
        doc_handle.read(|doc| {
            tab.active_word_ghost =
                services.predict_active_ghost(doc, &tab.session, spellcheck_enabled);
        });
    }

    pub(super) fn apply_spellcheck_enabled(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.spellcheck_enabled == enabled {
            return Task::none();
        }
        self.settings.spellcheck_enabled = enabled;
        self.persist_settings();
        if !self.settings.spellcheck_enabled {
            self.cancel_spell_fix_all_internal(None);
            self.spelling.focused_issue_idx = None;
            self.spelling.focused_issue = None;
            self.spelling.cached_suggestions = None;
            for tab in self.tab_models.values_mut() {
                tab.active_word_ghost = None;
            }
        }
        self.services
            .spell_worker
            .set_enabled(self.settings.spellcheck_enabled);
        if self.settings.spellcheck_enabled && self.is_left_drawer_open(LeftDrawer::Spelling) {
            self.refresh_focused_spell_suggestions();
        }
        self.refresh_active_doc_map();
        self.status_toast = if self.settings.spellcheck_enabled {
            "Spellcheck enabled".into()
        } else {
            "Spellcheck paused".into()
        };
        Task::none()
    }

    fn update_panels(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleChrome
            | Message::ToggleSettings
            | Message::SelectSettingsTab(_)
            | Message::OpenSettingsTab(_)
            | Message::SettingsNavigateBack
            | Message::CloseSettings => self.handle_settings_message(message),
            Message::DismissOverlay => self.dismiss_top_overlay(),
            Message::ToggleWorkbench => self.toggle_workbench(),
            Message::ToggleOutline => {
                self.overlay.close_file_menu();
                self.settings.panels.outline_open = !self.settings.panels.outline_open;
                if self.settings.panels.outline_open {
                    self.chrome.last_overlay_drawer_side =
                        crate::responsive::OverlayDrawerSide::Left;
                }
                self.persist_settings();
                self.sync_search_highlights();
                if self.settings.panels.outline_open {
                    return self.on_left_drawer_activated(self.settings.left_drawer_tab);
                }
                self.doc_map.key = None;
                self.focus_editor()
            }
            Message::SelectLeftDrawer(drawer) => {
                self.overlay.close_file_menu();
                self.settings.panels.outline_open = true;
                self.settings.left_drawer_tab = drawer;
                self.chrome.last_overlay_drawer_side = crate::responsive::OverlayDrawerSide::Left;
                self.persist_settings();
                self.sync_search_highlights();
                self.on_left_drawer_activated(drawer)
            }
            Message::ToggleLeftDrawer(drawer) => {
                self.overlay.close_chrome_overlay();
                if self.settings.panels.outline_open && self.settings.left_drawer_tab == drawer {
                    self.settings.panels.outline_open = false;
                    self.persist_settings();
                    self.sync_search_highlights();
                    return self.focus_editor();
                }
                self.settings.panels.outline_open = true;
                self.settings.left_drawer_tab = drawer;
                self.chrome.last_overlay_drawer_side = crate::responsive::OverlayDrawerSide::Left;
                self.persist_settings();
                self.sync_search_highlights();
                self.on_left_drawer_activated(drawer)
            }
            Message::ToggleDocumentMapSection(block_id) => {
                self.toggle_doc_map_section(block_id);
                Task::none()
            }
            Message::MoveDocumentMapBlocks { range, target_gap } => {
                self.move_document_map_blocks(range, target_gap)
            }
            Message::ScrollActivePaneFromMap { delta_y } => {
                self.scroll_active_pane_from_map(delta_y)
            }
            Message::ScrubActivePaneFromMap(fraction) => self.scrub_active_pane_from_map(fraction),
            Message::ToggleRightPanel => {
                self.overlay.close_file_menu();
                self.settings.panels.right_panel_open = !self.settings.panels.right_panel_open;
                if self.settings.panels.right_panel_open {
                    self.chrome.last_overlay_drawer_side =
                        crate::responsive::OverlayDrawerSide::Right;
                }
                self.persist_settings();
                if self.settings.panels.right_panel_open {
                    return self.on_right_drawer_activated(self.settings.right_drawer_tab);
                }
                self.focus_editor()
            }
            Message::SelectRightDrawer(drawer) => {
                self.overlay.close_file_menu();
                self.settings.panels.right_panel_open = true;
                self.settings.right_drawer_tab = drawer;
                self.chrome.last_overlay_drawer_side = crate::responsive::OverlayDrawerSide::Right;
                self.persist_settings();
                self.on_right_drawer_activated(drawer)
            }
            Message::ToggleDrawer(drawer) => {
                self.overlay.close_chrome_overlay();
                if self.settings.panels.right_panel_open && self.settings.right_drawer_tab == drawer {
                    self.settings.panels.right_panel_open = false;
                    self.persist_settings();
                    return self.focus_editor();
                }
                self.settings.panels.right_panel_open = true;
                self.settings.right_drawer_tab = drawer;
                self.chrome.last_overlay_drawer_side = crate::responsive::OverlayDrawerSide::Right;
                self.persist_settings();
                self.on_right_drawer_activated(drawer)
            }
            Message::DismissOverlaySidebars => self.handle_dismiss_overlay_sidebars(),
            Message::JumpToBlock(block_idx) => self.jump_to_block(block_idx),
            Message::BookmarksQueryChanged(q) => {
                self.citations_ui.bookmarks_query = q;
                self.citations_ui.bookmarks_page = 0;
                self.refresh_bookmarks_drawer_cache()
            }
            Message::BookmarksPageStep(delta) => {
                let next = (self.citations_ui.bookmarks_page as isize + delta).max(0) as usize;
                self.citations_ui.bookmarks_page = next;
                self.refresh_bookmarks_drawer_cache()
            }
            Message::SetLibraryFilter(filter) => {
                self.citations_ui.library_filter = filter;
                self.citations_ui.bookmarks_page = 0;
                self.refresh_bookmarks_drawer_cache()
            }
            Message::CiteBookmarkKey(cite_key) => self.insert_citation_at_active_cursor(&cite_key),
            Message::ForgetUrl(url) => self.forget_url_async(url),
            Message::ForgetDomain(url_or_domain) => self.forget_domain_async(url_or_domain),
            _ => Task::none(),
        }
    }

    fn jump_to_block(&mut self, block_idx: usize) -> Task<Message> {
        let focus_task = self.focus_editor();
        self.dismiss_pane_popups();
        self.navigate_active_tab_to_block(block_idx, 0, false, |doc, requested, vh| {
            let clamped = requested.min(doc.block_count().saturating_sub(1));
            let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
            let block_y = doc.block_y_offset(clamped);
            let block_h = f64::from(doc.block(clamped).height()).max(24.0);
            Some(if block_h >= vh * 0.85 {
                block_y
            } else {
                block_y + top_pad + block_h * 0.5 - vh * 0.5
            })
        });
        focus_task
    }
}
