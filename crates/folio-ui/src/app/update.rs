//! Top-level `FolioApp::update` router and workspace, window, file-menu, preference, panel,
//! and diagnostic capture handlers.

use super::{
    ActiveChromeOverlay, DraggedTab, ExportFormat, FileMenuSubmenu, FocusDimmingChoice, FolioApp,
    FontChoice, HeadingAlignmentChoice, LeftDrawer, Message, PlacementChoice, RasterChoice,
    SettingsTab, StyleChoice, ThemeChoice,
};
use crate::doc_widget::LiveTabModel;
use crate::render_list::FocusDimmingMode;
use crate::settings::DocumentCitationSettings;
use crate::theme::PaperTheme;
use crate::workspace::{DocId, DropZone};
use folio_core::{DocPos, DocumentBuffer, KeymapMode};
use folio_typo::ArticleFont;
use iced::widget::image;
use iced::{Task, window};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

type ScrollAnchorList = Vec<(Arc<Mutex<LiveTabModel>>, usize, f64)>;

fn capture_doc_scroll_anchors(
    tab_models: &HashMap<crate::workspace::TabId, Arc<Mutex<LiveTabModel>>>,
    doc_id: DocId,
    buf: &DocumentBuffer,
) -> ScrollAnchorList {
    let mut anchors = Vec::new();
    let count = buf.block_count();
    if count == 0 {
        return anchors;
    }
    for tab_arc in tab_models.values() {
        let Ok(tab) = tab_arc.lock() else {
            continue;
        };
        if tab.doc_id != doc_id.0 {
            continue;
        }
        let anchor_blk = buf
            .block_at_y(
                (tab.scroll_y - f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)).max(0.0),
            )
            .min(count - 1);
        anchors.push((
            Arc::clone(tab_arc),
            anchor_blk,
            buf.block_y_offset(anchor_blk),
        ));
    }
    anchors
}

fn restore_doc_scroll_anchors(buf: &DocumentBuffer, anchors: ScrollAnchorList) {
    let total_h = buf.total_height();
    let count = buf.block_count();
    for (tab_arc, anchor_blk, old_y) in anchors {
        if anchor_blk >= count {
            continue;
        }
        let Ok(mut tab) = tab_arc.lock() else {
            continue;
        };
        let new_y = buf.block_y_offset(anchor_blk);
        let vh = f64::from(tab.last_viewport_height.max(160.0));
        let max_scroll = (total_h - vh + 200.0).max(0.0);
        tab.scroll_y = (tab.scroll_y + (new_y - old_y)).clamp(0.0, max_scroll);
    }
}

impl FolioApp {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        let task = self.dispatch_update(message);
        self.sync_metadata_abstract_editors();
        task
    }

    fn dispatch_update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ConvergenceTick => self.update_convergence_tick(),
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
            | Message::WindowSystemMenu
            | Message::WindowClose => self.update_window(message),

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
            | Message::ClearRecentFiles
            | Message::SaveActiveDocument
            | Message::SaveAsActiveDocument
            | Message::ExportMarkdown
            | Message::ExportBibtex
            | Message::ExportCslJson
            | Message::ExportHayagrivaYaml
            | Message::ExportHtml => self.update_file_menu(message),

            Message::SelectArticleFont(_)
            | Message::SelectTheme(_)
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
            | Message::SetShowStatusBar(_)
            | Message::SetKeymap(_)
            | Message::SetSpellcheck(_)
            | Message::StepGhostMinChars(_)
            | Message::SetAuthorField(_, _)
            | Message::StepFontSize(_)
            | Message::StepLineHeight(_)
            | Message::StepMeasure(_) => self.update_preferences(message),

            Message::ToggleChrome
            | Message::ToggleSettings
            | Message::SelectSettingsTab(_)
            | Message::OpenSettingsTab(_)
            | Message::CloseSettings
            | Message::DismissOverlay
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
            | Message::InsertBlockType(_, _, _)
            | Message::BlockPickerQueryChanged(_)
            | Message::BlockPickerSubmit
            | Message::ReplaceImageBlock(_, _)
            | Message::BlockGripperPress(_, _, _, _)
            | Message::BlockDragMove(_)
            | Message::BlockDragRelease
            | Message::ShiftHeldChanged(_)
            | Message::DeleteSelectedBlocks
            | Message::BlockMenuConvert(_, _, _)
            | Message::BlockMenuDuplicate(_, _)
            | Message::BlockMenuDelete(_, _) => self.update_block_actions(message),

            Message::ContextCut
            | Message::ContextCopy
            | Message::ContextPaste
            | Message::ContextPasteReady(_)
            | Message::ContextSelectAll
            | Message::ContextUndo
            | Message::ContextRedo
            | Message::ContextInsertCitation
            | Message::ContextOpenLink(_, _) => self.update_context_menu(message),

            Message::SelectionFormat(action) => self.update_selection_format(action),
            Message::BlockExport(action) => self.update_block_export(action),
            Message::VideoPlayer(action) => self.update_video_player(action),
            Message::BlockFlag(action) => self.handle_block_flag_action(action),
            Message::Metadata(action) => self.update_metadata_action(action),

            other => self.update_editing_and_tools(other),
        }
    }

    fn update_editing_and_tools(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::AcceptAutocompleteIndex(_)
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
            | Message::AutoCorrectAllIssues => self.update_spellcheck(message),

            Message::OpenSearchPanel { .. }
            | Message::SetSearchMode(_)
            | Message::SearchQueryChanged(_)
            | Message::SearchReplacementChanged(_)
            | Message::SearchPreviewOverrideChanged(_)
            | Message::ResetSearchPreviewOverride
            | Message::ToggleSearchRegex
            | Message::ToggleSearchExactCase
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
        let writebacks = self
            .services
            .index_hub
            .drain_writebacks(WRITEBACK_DRAIN_BUDGET);
        for wb in writebacks {
            let doc_id = DocId(wb.doc_id);
            let Some(doc_handle) = self.documents.get(&doc_id).map(|open| open.doc.clone()) else {
                continue;
            };
            let tab_models = &self.tab_models;
            let outcome = doc_handle.apply_writeback_observed(
                wb,
                |buf| capture_doc_scroll_anchors(tab_models, doc_id, buf),
                restore_doc_scroll_anchors,
            );

            if outcome.changed && outcome.origin == folio_core::EditOrigin::DerivedBibliography {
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
                if self.chrome.outline_open && self.active_doc_id() == Some(doc_id) {
                    self.refresh_active_outline();
                }
            }
        }
    }

    fn update_convergence_tick(&mut self) -> Task<Message> {
        self.drain_index_hub_writebacks();
        if self.has_pending_bg_favicons.swap(false, Ordering::AcqRel)
            && let Ok(mut pending) = self.pending_bg_favicons.try_lock()
            && !pending.is_empty()
        {
            for (dom, bytes) in pending.drain(..) {
                self.favicon_missing.remove(&dom);
                self.favicon_handles
                    .insert(dom, image::Handle::from_bytes(bytes));
            }
        }
        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(tab) = tab_arc.try_lock()
            && tab.images_layout_epoch != self.last_images_epoch
        {
            self.last_images_epoch = tab.images_layout_epoch;
            if self.chrome.outline_open {
                self.refresh_active_doc_map();
            }
        }
        let cite_rev = self.services.citation_cache.revision();
        if cite_rev != self.last_citation_revision {
            self.last_citation_revision = cite_rev;
        }
        let spell_rev = self.services.spell_cache.revision();
        if spell_rev != self.last_spell_revision {
            self.last_spell_revision = spell_rev;
            self.refresh_active_doc_map();
            self.reconcile_focused_spell_issue();
        }
        let search_task = self.poll_search_worker_updates();
        if self.chrome.outline_open {
            self.refresh_active_outline();
        }
        search_task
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
                        Arc::new(Mutex::new(LiveTabModel::new(
                            doc_id.0,
                            doc_handle,
                            self.keymap_mode,
                        ))),
                    );
                }
                self.workspace.focused_pane = pane_id;
                self.on_active_document_changed();
                self.focus_editor()
            }
            Message::SelectTab(pane_id, idx) => {
                self.workspace.select_tab(pane_id, idx);
                self.workspace.focused_pane = pane_id;
                self.on_active_document_changed();
                self.focus_editor()
            }
            Message::CloseTab(pane_id, idx) => {
                if let Some(removed) = self.workspace.close_tab(pane_id, idx) {
                    self.tab_models.remove(&removed.tab_id);
                    let still_open = self
                        .tab_models
                        .values()
                        .any(|t| t.lock().is_ok_and(|tab| tab.doc_id == removed.doc_id.0));
                    if !still_open {
                        self.services.citation_worker.close_doc(removed.doc_id.0);
                        self.services
                            .search_worker
                            .remove_doc_ignores(removed.doc_id.0);
                    }
                }
                self.status_toast.clear();
                self.on_active_document_changed();
                self.focus_editor()
            }
            Message::TabDragStart(pane_id, tab_idx, title) => {
                let from_was_focused = self.workspace.focused_pane == pane_id;
                self.workspace.select_tab(pane_id, tab_idx);
                let sole_tab = self.workspace.is_single_pane()
                    && self
                        .workspace
                        .tabs_of(pane_id)
                        .is_some_and(|t| t.len() <= 1);
                if sole_tab {
                    self.dragging_tab = None;
                } else {
                    self.dragging_tab = Some(DraggedTab {
                        from_pane: pane_id,
                        from_tab_idx: tab_idx,
                        title,
                        from_was_focused,
                    });
                }
                self.hovered_drop = None;
                self.sync_active_document_views();
                Task::none()
            }
            Message::TabHoverDrop(target) => {
                if self.dragging_tab.is_some() {
                    self.hovered_drop = target;
                }
                Task::none()
            }
            Message::TabExitDrop(pane_id, zone) => {
                if self.hovered_drop == Some((pane_id, zone)) {
                    self.hovered_drop = None;
                }
                Task::none()
            }
            Message::TabDropOn(to_pane, zone) => {
                if let Some(drag) = self.dragging_tab.take()
                    && self
                        .workspace
                        .drop_tab(drag.from_pane, drag.from_tab_idx, to_pane, zone)
                {
                    self.on_active_document_changed();
                }
                self.hovered_drop = None;
                self.focus_editor()
            }
            Message::TabDragCancel => {
                self.dragging_tab = None;
                self.hovered_drop = None;
                self.focus_editor()
            }
            _ => Task::none(),
        }
    }

    fn update_window(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::TitlebarDrag => {
                self.chrome.close_file_menu();
                window::oldest().then(|id| id.map(window::drag).unwrap_or_else(Task::none))
            }
            Message::WindowDragResize(dir) => {
                self.chrome.close_file_menu();
                window::oldest().then(move |id| {
                    id.map(|w| window::drag_resize(w, dir))
                        .unwrap_or_else(Task::none)
                })
            }
            Message::WindowMinimize => {
                self.chrome.close_file_menu();
                window::oldest().then(|id| {
                    id.map(|w| window::minimize(w, true))
                        .unwrap_or_else(Task::none)
                })
            }
            Message::WindowToggleMaximize => {
                self.chrome.close_file_menu();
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
            Message::WindowSystemMenu => {
                self.chrome.close_file_menu();
                window::oldest()
                    .then(|id| id.map(window::show_system_menu).unwrap_or_else(Task::none))
            }
            Message::WindowClose => {
                window::oldest().then(|id| id.map(window::close).unwrap_or_else(Task::none))
            }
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
                        tasks.push(self.update(Message::ToggleOutline));
                        tasks.push(self.update(Message::SelectLeftDrawer(LeftDrawer::Spelling)));
                        tasks.push(self.update(Message::ToggleRightPanel));
                    }
                    "settings_dark" => {
                        tasks.push(
                            self.update(Message::SelectTheme(ThemeChoice(PaperTheme::DarkInk))),
                        );
                        tasks.push(self.update(Message::SelectArticleFont(FontChoice(
                            ArticleFont::StixTwoText,
                        ))));
                        tasks.push(self.update(Message::ToggleSettings));
                    }
                    "split" => {
                        let pane_id = self.workspace.focused_pane;
                        let tab_count = self
                            .workspace
                            .tabs_of(pane_id)
                            .map(|tabs| tabs.len())
                            .unwrap_or(0);
                        if tab_count >= 2 {
                            tasks.push(self.update(Message::TabDragStart(
                                pane_id,
                                tab_count - 1,
                                String::from("split"),
                            )));
                            tasks.push(self.update(Message::TabDropOn(pane_id, DropZone::Right)));
                        }
                    }
                    _ => {}
                }
                tasks.push(Task::perform(
                    tokio::time::sleep(std::time::Duration::from_millis(500)),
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
                if self.chrome.file_menu_open() {
                    self.chrome.close_file_menu();
                    return self.focus_editor();
                }
                self.dismiss_all_modals_and_popups();
                self.chrome.open_file_menu();
                Task::none()
            }
            Message::CloseFileMenu => {
                self.chrome.close_file_menu();
                self.focus_editor()
            }
            Message::SetFileMenuSubmenu(sub) => {
                self.chrome.file_menu_sub = if self.chrome.file_menu_sub == sub {
                    FileMenuSubmenu::None
                } else {
                    sub
                };
                Task::none()
            }
            Message::HoverFileMenuSubmenu(sub) => {
                if self.chrome.file_menu_open() {
                    self.chrome.file_menu_sub = sub;
                }
                Task::none()
            }
            Message::HoverBlockMenuSubmenu(sub) => {
                if let Some(ref mut menu) = self.block_menu {
                    menu.open_submenu = sub;
                }
                Task::none()
            }
            Message::OpenFileDialog => {
                self.chrome.active_overlay = ActiveChromeOverlay::None;
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Folio & Markdown", &["folio", "md", "markdown", "txt"])
                    .pick_file()
                {
                    let pane = self.workspace.focused_pane;
                    return self.open_path_in_pane(pane, path);
                }
                Task::none()
            }
            Message::OpenRecentFile(path) => {
                self.chrome.active_overlay = ActiveChromeOverlay::None;
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                let pane = self.workspace.focused_pane;
                self.open_path_in_pane(pane, path)
            }
            Message::ClearRecentFiles => {
                self.recent_files.clear();
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                self.persist_settings();
                self.status_toast = "Cleared recent files".into();
                Task::none()
            }
            Message::SaveActiveDocument => {
                self.chrome.active_overlay = ActiveChromeOverlay::None;
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                self.save_active_document(false);
                Task::none()
            }
            Message::SaveAsActiveDocument => {
                self.chrome.active_overlay = ActiveChromeOverlay::None;
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                self.save_active_document(true);
                Task::none()
            }
            Message::ExportMarkdown => self.run_export_menu_action("Markdown", "md"),
            Message::ExportBibtex => self.run_export_menu_action("BibTeX", "bib"),
            Message::ExportCslJson => self.run_export_menu_action("CSL-JSON", "json"),
            Message::ExportHayagrivaYaml => self.run_export_menu_action("Hayagriva YAML", "yaml"),
            Message::ExportHtml => self.run_export_menu_action("HTML Essay", "html"),
            _ => Task::none(),
        }
    }

    fn run_export_menu_action(&mut self, label: &'static str, ext: &'static str) -> Task<Message> {
        self.chrome.active_overlay = ActiveChromeOverlay::None;
        self.chrome.file_menu_sub = FileMenuSubmenu::None;
        self.export_active(ExportFormat { label, ext });
        Task::none()
    }

    fn apply_typography_change(&mut self) {
        self.persist_settings();
        self.notify_typography_changed();
        if self.chrome.settings_open() {
            self.ensure_font_preview_fresh();
        }
    }

    fn update_preferences(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::SelectArticleFont(FontChoice(font)) => {
                self.typo.article_font = font;
                self.apply_typography_change();
                Task::none()
            }
            Message::SelectTheme(ThemeChoice(theme)) => {
                self.theme = theme;
                self.persist_settings();
                if self.chrome.settings_open() {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }
            Message::SelectDefaultCitationStyle(StyleChoice(style)) => {
                self.citation_style = style;
                self.services
                    .citation_worker
                    .set_default_config(folio_cite::CitationDocConfig {
                        style: self.citation_style,
                        placement: self.placement,
                    });
                self.persist_settings();
                self.status_toast =
                    format!("Default citation style set to {}", style.display_name());
                Task::none()
            }
            Message::SelectDefaultPlacement(placement) => {
                self.placement = placement;
                self.services
                    .citation_worker
                    .set_default_config(folio_cite::CitationDocConfig {
                        style: self.citation_style,
                        placement: self.placement,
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
                if self.typo.alignment != mode {
                    self.typo.alignment = mode;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetHeadingAlignment(HeadingAlignmentChoice(mode)) => {
                if self.typo.heading_alignment != mode {
                    self.typo.heading_alignment = mode;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetRasterMode(RasterChoice(mode)) => {
                if self.raster_mode != mode {
                    self.raster_mode = mode;
                    self.persist_settings();
                }
                Task::none()
            }
            Message::SetLigatures(enabled) => {
                if self.typo.enable_ligatures != enabled {
                    self.typo.enable_ligatures = enabled;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetHyphenation(enabled) => {
                if self.typo.enable_hyphenation != enabled {
                    self.typo.enable_hyphenation = enabled;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetHangingPunctuation(enabled) => {
                if self.typo.enable_hanging_punctuation != enabled {
                    self.typo.enable_hanging_punctuation = enabled;
                    self.apply_typography_change();
                }
                Task::none()
            }
            Message::SetFocusDimming(FocusDimmingChoice(mode)) => self.set_focus_dimming(mode),
            Message::CycleFocusDimming => {
                let next = match self.focus_dimming {
                    FocusDimmingMode::Off => FocusDimmingMode::Paragraph,
                    FocusDimmingMode::Paragraph => FocusDimmingMode::Sentence,
                    FocusDimmingMode::Sentence => FocusDimmingMode::Off,
                };
                self.set_focus_dimming(next)
            }
            Message::SetTypewriter(enabled) => self.set_typewriter_scroll(enabled),
            Message::ToggleTypewriter => self.set_typewriter_scroll(!self.typewriter_scroll),
            Message::SetShowStatusBar(enabled) => self.set_show_status_bar(enabled),
            Message::SetKeymap(mode) => self.apply_keymap_mode(mode),
            Message::SetSpellcheck(enabled) => self.apply_spellcheck_enabled(enabled),
            Message::SetAuthorField(field, value) => {
                self.author_profile.set_field(field, value);
                self.persist_settings();
                Task::none()
            }
            Message::StepGhostMinChars(delta) => {
                let next = (i16::from(self.ghost_min_chars) + i16::from(delta)).clamp(
                    folio_spell::MIN_GHOST_MIN_CHARS as i16,
                    folio_spell::MAX_GHOST_MIN_CHARS as i16,
                ) as u8;
                if self.ghost_min_chars != next {
                    self.ghost_min_chars = next;
                    self.services.ghost_min_chars.store(next, Ordering::Release);
                    self.refresh_active_word_ghost();
                    self.persist_settings();
                }
                Task::none()
            }
            Message::StepFontSize(delta) => {
                self.typo.font_size_px = (self.typo.font_size_px + delta).clamp(12.0, 28.0);
                self.apply_typography_change();
                Task::none()
            }
            Message::StepLineHeight(delta) => {
                let next = ((self.typo.line_height_mult + delta) * 20.0).round() / 20.0;
                self.typo.line_height_mult = next.clamp(1.1, 2.4);
                self.apply_typography_change();
                Task::none()
            }
            Message::StepMeasure(delta) => {
                self.typo.measure_px = (self.typo.measure_px + delta).clamp(440.0, 960.0);
                self.persist_settings();
                self.notify_typography_changed();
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
            self.document_citations.insert(path, cfg);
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
        let default_style = self.citation_style;
        let default_placement = self.placement;
        let saved_path = self.documents.get_mut(&doc_id).and_then(|open| {
            open.citation_style = default_style;
            open.placement = default_placement;
            open.has_custom_citation_settings = false;
            open.path.clone()
        });
        if let Some(path) = saved_path {
            self.document_citations.remove(&path);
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
        if self.focus_dimming != mode {
            self.focus_dimming = mode;
            self.persist_settings();
        }
        Task::none()
    }

    fn set_typewriter_scroll(&mut self, enabled: bool) -> Task<Message> {
        if self.typewriter_scroll != enabled {
            self.typewriter_scroll = enabled;
            self.persist_settings();
        }
        Task::none()
    }

    fn set_show_status_bar(&mut self, enabled: bool) -> Task<Message> {
        if self.show_status_bar != enabled {
            self.show_status_bar = enabled;
            self.persist_settings();
        }
        Task::none()
    }

    fn apply_keymap_mode(&mut self, mode: KeymapMode) -> Task<Message> {
        if self.keymap_mode != mode {
            self.keymap_mode = mode;
            for tab_arc in self.tab_models.values() {
                if let Ok(mut tab) = tab_arc.lock() {
                    tab.keymap.set_mode(self.keymap_mode);
                }
            }
            self.persist_settings();
            self.status_toast = match self.keymap_mode {
                KeymapMode::Emacs => "Switched to Emacs keybindings".into(),
                KeymapMode::Cua => "Switched to CUA keybindings".into(),
            };
        }
        Task::none()
    }

    pub(super) fn refresh_active_word_ghost(&mut self) {
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_handle = tab.doc.clone();
            doc_handle.read(|doc| {
                tab.active_word_ghost =
                    self.services
                        .predict_active_ghost(doc, &tab.session, self.spellcheck_enabled);
            });
        }
    }

    pub(super) fn apply_spellcheck_enabled(&mut self, enabled: bool) -> Task<Message> {
        if self.spellcheck_enabled == enabled {
            return Task::none();
        }
        self.spellcheck_enabled = enabled;
        self.persist_settings();
        if !self.spellcheck_enabled {
            self.focused_spell_issue_idx = None;
            self.focused_spell_issue = None;
            for tab_arc in self.tab_models.values() {
                if let Ok(mut tab) = tab_arc.lock() {
                    tab.active_word_ghost = None;
                }
            }
        }
        self.services
            .spell_worker
            .set_enabled(self.spellcheck_enabled);
        self.refresh_active_doc_map();
        self.status_toast = if self.spellcheck_enabled {
            "Spellcheck enabled".into()
        } else {
            "Spellcheck paused".into()
        };
        Task::none()
    }

    fn update_panels(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleChrome | Message::ToggleSettings => {
                if self.chrome.settings_open() {
                    self.chrome.close_settings();
                    return self.focus_editor();
                }
                self.dismiss_all_modals_and_popups();
                self.chrome.open_settings();
                self.ensure_font_preview_fresh();
                Task::none()
            }
            Message::SelectSettingsTab(tab) => {
                self.chrome.settings_tab = tab;
                if tab == SettingsTab::Typography {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }
            Message::OpenSettingsTab(tab) => {
                self.dismiss_all_modals_and_popups();
                self.chrome.settings_tab = tab;
                self.chrome.open_settings();
                if tab == SettingsTab::Typography {
                    self.ensure_font_preview_fresh();
                }
                Task::none()
            }
            Message::CloseSettings => {
                self.chrome.close_settings();
                self.focus_editor()
            }
            Message::DismissOverlay => self.dismiss_top_overlay(),
            Message::ToggleOutline => {
                self.chrome.close_file_menu();
                self.chrome.outline_open = !self.chrome.outline_open;
                self.persist_settings();
                self.sync_search_highlights();
                if self.chrome.outline_open {
                    return self.on_left_drawer_activated(self.chrome.left_drawer_tab);
                }
                self.focus_editor()
            }
            Message::SelectLeftDrawer(drawer) => {
                self.chrome.close_file_menu();
                self.chrome.outline_open = true;
                self.chrome.left_drawer_tab = drawer;
                self.persist_settings();
                self.sync_search_highlights();
                self.on_left_drawer_activated(drawer)
            }
            Message::ToggleLeftDrawer(drawer) => {
                self.chrome.active_overlay = ActiveChromeOverlay::None;
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                if self.chrome.outline_open && self.chrome.left_drawer_tab == drawer {
                    self.chrome.outline_open = false;
                    self.persist_settings();
                    self.sync_search_highlights();
                    return self.focus_editor();
                }
                self.chrome.outline_open = true;
                self.chrome.left_drawer_tab = drawer;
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
                self.chrome.close_file_menu();
                self.chrome.right_panel_open = !self.chrome.right_panel_open;
                self.persist_settings();
                if self.chrome.right_panel_open {
                    return self.on_right_drawer_activated(self.chrome.right_drawer_tab);
                }
                self.focus_editor()
            }
            Message::SelectRightDrawer(drawer) => {
                self.chrome.close_file_menu();
                self.chrome.right_panel_open = true;
                self.chrome.right_drawer_tab = drawer;
                self.persist_settings();
                self.on_right_drawer_activated(drawer)
            }
            Message::ToggleDrawer(drawer) => {
                self.chrome.active_overlay = ActiveChromeOverlay::None;
                self.chrome.file_menu_sub = FileMenuSubmenu::None;
                if self.chrome.right_panel_open && self.chrome.right_drawer_tab == drawer {
                    self.chrome.right_panel_open = false;
                    self.persist_settings();
                    return self.focus_editor();
                }
                self.chrome.right_panel_open = true;
                self.chrome.right_drawer_tab = drawer;
                self.persist_settings();
                self.on_right_drawer_activated(drawer)
            }
            Message::JumpToBlock(block_idx) => self.jump_to_block(block_idx),
            Message::BookmarksQueryChanged(q) => {
                self.bookmarks_query = q;
                self.bookmarks_page = 0;
                self.refresh_bookmarks_drawer_cache()
            }
            Message::BookmarksPageStep(delta) => {
                let next = (self.bookmarks_page as isize + delta).max(0) as usize;
                self.bookmarks_page = next;
                self.refresh_bookmarks_drawer_cache()
            }
            Message::SetLibraryFilter(filter) => {
                self.library_filter = filter;
                self.bookmarks_page = 0;
                self.refresh_bookmarks_drawer_cache()
            }
            Message::CiteBookmarkKey(cite_key) => self.insert_citation_at_active_cursor(&cite_key),
            Message::ForgetUrl(url) => self.forget_url_async(url),
            Message::ForgetDomain(url_or_domain) => self.forget_domain_async(url_or_domain),
            _ => Task::none(),
        }
    }

    /// Returns `true` when any overlay or popup dismissed by `dismiss_top_overlay` is currently open.
    pub(super) fn has_dismissable_overlay(&self) -> bool {
        self.chrome.file_menu_open()
            || self.editing_citation.is_some()
            || self.block_menu.is_some()
            || self.context_menu.is_some()
            || self.insert_picker.is_some()
            || self.command_palette.is_some()
            || self.kill_ring_picker.is_some()
            || self.chrome.settings_open()
            || self.autocomplete.is_some()
            || self.block_export_menu.is_some()
            || self.comment_editor.is_some()
            || self.selection_toolbar.link_editor_open
    }

    fn dismiss_top_overlay(&mut self) -> Task<Message> {
        let dismissed_block_menu = self.block_menu.take().is_some();
        if self.chrome.file_menu_open() {
            self.chrome.close_file_menu();
            return self.focus_editor();
        } else if self.editing_citation.take().is_some() || self.comment_editor.take().is_some() {
            return self.focus_editor();
        } else if dismissed_block_menu {
            self.clear_active_block_selection();
            return self.focus_editor();
        } else if self.context_menu.take().is_some()
            || self.block_export_menu.take().is_some()
            || self.insert_picker.take().is_some()
            || self.command_palette.take().is_some()
        {
            return self.focus_editor();
        } else if self.kill_ring_picker.is_some() {
            self.kill_ring_picker = None;
            return self.focus_editor();
        } else if self.chrome.settings_open() {
            self.chrome.close_settings();
            return self.focus_editor();
        } else if self.autocomplete.is_some() {
            self.autocomplete = None;
        } else if self.selection_toolbar.link_editor_open {
            self.selection_toolbar.reset();
            return self.focus_editor();
        }
        Task::none()
    }

    fn jump_to_block(&mut self, block_idx: usize) -> Task<Message> {
        let focus_task = self.focus_editor();
        self.dismiss_pane_popups();
        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            let doc_handle = tab.doc.clone();
            doc_handle.read(|doc| {
                let clamped_block = block_idx.min(doc.block_count().saturating_sub(1));
                tab.session.cursor = DocPos::new(clamped_block, 0);
                tab.session.clear_selection();
                tab.session.reset_kill_yank_chain();
                let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
                let vh = f64::from(tab.last_viewport_height.max(160.0));
                let block_y = doc.block_y_offset(clamped_block);
                let block_h = f64::from(doc.block(clamped_block).height()).max(24.0);
                let target_y = if block_h >= vh * 0.85 {
                    block_y
                } else {
                    block_y + top_pad + block_h * 0.5 - vh * 0.5
                };
                let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
                tab.scroll_y = target_y.clamp(0.0, max_scroll);
            });
        }
        self.ensure_visible_images_loaded();
        self.recenter_convergence_for_viewport();
        focus_task
    }
}
