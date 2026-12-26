//! Document lifecycle operations, image caching, and context commands.

use super::autosave_ops::LoadedPathDocument;
use super::citations_ops::StoreWriteOp;
#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
use super::doc_export::strip_document_extension;
use super::{
    ActiveOverlay, ExportFormat, FolioApp, KillRingPickerState, LeftDrawer, Message, OpenDocument,
    RightDrawer, WorkerEvent,
};
use crate::doc_map::{
    DocumentMapCamera, DocumentMapMatches, DocumentMapSource, VIRTUAL_WINDOW_BLOCK_THRESHOLD,
};
use crate::doc_widget::{DocumentWidget, LiveTabModel};
use crate::render_list::VisibleMetadataRect;
use crate::settings::DocumentCitationSettings;
use crate::workspace::{DocId, PaneId, SplitAxis, TabId};
use folio_cite::BookmarkCitation;
use folio_core::{
    BlockData, CommandEffect, DocumentBuffer, EditOrigin, EditorCommand, SharedDocument,
    extract_headings,
};
use folio_typo::clamped_frame_typography;
use iced::Task;
use iced::clipboard;
use iced::widget::{Id, operation};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

/// File size threshold above which `open_path_in_pane` runs `fs::read`, SHA-256, and Markdown
/// parsing on a background thread instead of blocking the UI thread.
const ASYNC_OPEN_FILE_BYTES: u64 = 512 * 1024;

/// Off-thread loaded document plus sidecar delivered through `WorkerEvent::DocumentLoaded`.
pub(super) struct AsyncLoadedDocument {
    pub(super) loaded: LoadedPathDocument,
    pub(super) sidecar: folio_core::DocumentSidecar,
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
pub(super) fn pick_open_document_path() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(
            "Markdown & Scripts",
            &[
                "md", "markdown", "txt", "fountain", "fadein", "osf", "fdx",
            ],
        )
        .add_filter("Fountain Screenplay", &["fountain"])
        .add_filter("Fade In Screenplay", &["fadein", "osf"])
        .add_filter("Final Draft", &["fdx"])
        .pick_file()
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
pub(super) fn pick_import_script_path(label: &str, extensions: &[&str]) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter(label, extensions)
        .pick_file()
}

struct OpenDocumentSpec {
    id: DocId,
    path: Option<PathBuf>,
    base_sha256: Option<String>,
    autosave_state: folio_core::AutosaveState,
    title: String,
    buf: DocumentBuffer,
    cite_cfg: DocumentCitationSettings,
    has_custom_citation_settings: bool,
    sidecar: folio_core::DocumentSidecar,
}

pub(super) fn initial_headings_for_buf(buf: &DocumentBuffer) -> Vec<folio_core::HeadingEntry> {
    if buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
        extract_headings(buf)
    } else {
        Vec::new()
    }
}

fn attach_loaded_sidecar(
    loaded: LoadedPathDocument,
    sidecar_dir: &std::path::Path,
) -> AsyncLoadedDocument {
    let sidecar = loaded
        .path
        .as_deref()
        .map(|p| {
            folio_core::load_document_sidecar(sidecar_dir, &folio_core::DocumentKey::for_path(p))
        })
        .unwrap_or_default();
    AsyncLoadedDocument { loaded, sidecar }
}

impl FolioApp {
    /// Broadcasts one `ActiveSwitch` event on `DocumentIndexHub` so every subscribed worker
    /// (Spelling, Search, Citations, Height Convergence) updates cleanly for the active document.
    pub(super) fn activate_active_document_on_hub(&mut self) {
        let Some(doc_id) = self.active_doc_id() else {
            self.pull_search_cache_after_context_change();
            return;
        };
        self.reset_script_only_search_scope_if_prose();
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let snap = open.doc.snapshot();
        let vp = self
            .active_viewport_blocks()
            .unwrap_or_else(|| 0..snap.block_count().min(32));
        self.sync_height_worker_typography_if_changed();
        self.services
            .index_hub
            .activate_document(doc_id.0, snap, vp);
        self.pull_search_cache_after_context_change();
    }

    /// Synchronizes every document-scoped sidebar and broadcasts `ActiveSwitch` on `DocumentIndexHub`
    /// whenever the focused pane or its active tab changes.
    pub(super) fn sync_active_document_views(&mut self) {
        self.spelling.focused_issue_idx = None;
        self.spelling.focused_issue = None;
        self.spelling.cached_suggestions = None;
        self.ensure_visible_images_loaded();
        self.activate_active_document_on_hub();
        if let Some(doc_id) = self.active_doc_id() {
            self.sync_metadata_editors_for_doc(doc_id);
        }
        self.refresh_active_focus_filter_cache();
        if self.is_right_drawer_open(RightDrawer::Entities) {
            self.refresh_entity_occurrences_cache();
        }
        if self.is_left_drawer_open(LeftDrawer::Spelling) {
            self.refresh_focused_spell_suggestions();
        }
        if self.settings.panels.outline_open {
            self.refresh_active_outline();
            self.refresh_active_doc_map();
        } else {
            self.sync_search_highlights();
        }
    }

    /// Updates the shared atomic focus stock to mark the active editor pane focused,
    /// keeping focus cleared whenever a keyboard-blocking overlay is open.
    pub(super) fn mark_editor_focused(&self) {
        let next = if self.overlay.blocks_editor_keyboard() {
            0
        } else {
            self.workspace.focused_pane.0
        };
        self.input
            .focused_editor_pane
            .store(next, Ordering::Release);
    }

    /// Returns keyboard focus to the active editor pane via Iced's native `Focusable` protocol.
    /// No-ops and keeps `focused_editor_pane` cleared while a keyboard-blocking overlay is open.
    pub(super) fn focus_editor(&mut self) -> Task<Message> {
        self.mark_editor_focused();
        if self.overlay.blocks_editor_keyboard() {
            return Task::none();
        }
        let pane_id = self.workspace.focused_pane.0;
        operation::focus(DocumentWidget::<Message>::focus_id(pane_id))
    }

    /// Transfers keyboard focus from the editor to an active in-pane popup input without closing it.
    pub(super) fn focus_popup_input(&mut self, id: &'static str) -> Task<Message> {
        self.input.focused_editor_pane.store(0, Ordering::Release);
        operation::focus(Id::new(id))
    }

    /// Single-owner pane focus switch that updates `self.workspace.focused_pane` and triggers
    /// `on_active_document_changed()` whenever focus moves to another live pane.
    pub(super) fn focus_pane_and_sync(&mut self, pane_id: PaneId) -> bool {
        if self.workspace.focus_pane(pane_id) {
            self.on_active_document_changed();
            true
        } else {
            false
        }
    }

    /// Single-owner transition called whenever user navigation switches the active document.
    pub(super) fn on_active_document_changed(&mut self) {
        self.motion.cancel_document_transient_motion();
        self.cancel_spell_fix_all_internal(None);
        self.cancel_replace_all_internal(None);
        self.dismiss_pane_popups();
        self.clear_entities_inspector_transient();
        for session in self.media.video_players.values_mut() {
            session.pause();
        }
        self.sync_wordstar_rail_motion();
        self.clear_block_hover();
        self.hover.link = None;
        if !self.overlay.blocks_editor_keyboard() {
            self.mark_editor_focused();
        }
        self.sync_active_document_views();
    }

    /// Single-owner cleanup transition reconciling `self.tab_models`, `self.documents`, worker
    /// per-document state, CPU pane strip caches, and per-tab/per-doc UI stores with the live
    /// workspace tree after any tab or pane closes or collapses.
    pub(super) fn reconcile_closed_tabs_and_docs(&mut self) {
        let live_panes: HashSet<PaneId> = self.workspace.pane_ids().into_iter().collect();
        if let Ok(mut cpu_cache) = self.services.cpu_doc_cache.lock() {
            cpu_cache.retain_panes(|pid| live_panes.contains(&PaneId(pid)));
        }
        let mut live_tabs = HashSet::new();
        let mut live_docs = HashSet::new();
        for &pid in &live_panes {
            for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                live_tabs.insert(tab.tab_id);
                live_docs.insert(tab.doc_id);
            }
        }
        self.tab_models
            .retain(|tab_id, _| live_tabs.contains(tab_id));
        self.media
            .video_players
            .retain(|(tab_id, _), _| live_tabs.contains(tab_id));
        self.media
            .video_block_hints
            .retain(|(tab_id, _), _| live_tabs.contains(tab_id));

        let mut closed_docs = Vec::new();
        self.documents.retain(|&doc_id, _| {
            if live_docs.contains(&doc_id) {
                return true;
            }
            closed_docs.push(doc_id);
            false
        });
        if closed_docs.is_empty() {
            return;
        }
        if let Ok(mut tags) = self.services.doc_usage_tags.write() {
            for &doc_id in &closed_docs {
                tags.remove(&doc_id.0);
            }
        }
        for doc_id in closed_docs {
            self.services.citation_worker.close_doc(doc_id.0);
            self.services.search_worker.remove_doc_ignores(doc_id.0);
            self.services
                .screenplay_pagination_worker
                .forget_doc(doc_id.0);
            self.unregister_closed_doc_sync(doc_id);
            self.session_timer.remove_doc_baseline(doc_id);
            self.media.metadata_secondary_expanded.remove(&doc_id);
            self.media.metadata_editors.remove(&doc_id);
            if self.doc_map.key.is_some_and(|(id, _, _)| id == doc_id) {
                self.doc_map.key = None;
                self.doc_map.source = Arc::new(DocumentMapSource::empty());
            }
            if self
                .doc_map
                .cached_spell_matches
                .as_ref()
                .is_some_and(|(id, _, _)| *id == doc_id)
            {
                self.doc_map.cached_spell_matches = None;
            }
            if self
                .media
                .focus_filter_cache
                .as_ref()
                .is_some_and(|c| c.doc_id == doc_id)
            {
                self.media.focus_filter_cache = None;
            }
        }
        self.prune_unused_transclusion_targets();
    }

    pub(super) fn clear_active_block_selection(&mut self) {
        if let Some(tab) = self.active_tab_model_mut() {
            tab.selected_blocks.clear();
        }
    }

    /// Resolves the visible `DocumentMetadata` block rect and current payload for `tab`,
    /// falling back to `BlockSumTree` geometry on headless frames before GPU draw runs.
    pub(super) fn visible_metadata_for_tab(
        &self,
        tab: &LiveTabModel,
    ) -> Option<(VisibleMetadataRect, folio_core::DocumentMetadata)> {
        let vp_w = tab.last_viewport_width.max(240.0);
        let vp_h = tab.last_viewport_height.max(180.0);
        let frame_typo = clamped_frame_typography(&self.typo, vp_w);
        let measure = frame_typo.measure_px;
        let margin_x = folio_typo::responsive_centered_margin_x(vp_w, measure);
        let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
        let cached_rect = ((tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5)
            .then_some(tab.visible_metadata)
            .flatten();

        tab.doc.read(|doc| {
            let meta_idx = doc.metadata_block_index()?;
            let blk = doc.block(meta_idx);
            let BlockData::DocumentMetadata(meta) = &blk.data else {
                return None;
            };
            let height = self.metadata_card_height_for_doc(DocId(tab.doc_id), doc);
            if let Some(rect) = cached_rect
                && rect.block_id == blk.id
                && (rect.height - height).abs() < 0.5
            {
                return Some((rect, (**meta).clone()));
            }
            let max_scroll = (doc.total_height() - f64::from(vp_h) + 200.0).max(0.0);
            let scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
            let y = (doc.block_y_offset(meta_idx) + top_pad - scroll_y) as f32;
            if y > vp_h + 60.0 || y + height < -60.0 {
                return None;
            }
            Some((
                VisibleMetadataRect {
                    block_idx: meta_idx,
                    block_id: blk.id,
                    x: margin_x,
                    y,
                    width: measure,
                    height,
                },
                (**meta).clone(),
            ))
        })
    }

    pub(super) fn active_tab_ids(&self, pane_id: PaneId) -> Option<(DocId, TabId)> {
        let tab_entry = self.workspace.active_tab_of(pane_id)?;
        self.tab_models
            .contains_key(&tab_entry.tab_id)
            .then_some((tab_entry.doc_id, tab_entry.tab_id))
    }

    pub(super) fn prepare_focused_context_tab(&mut self) -> Option<(PaneId, DocId, TabId)> {
        self.dismiss_pane_popups();
        self.mark_editor_focused();
        let pane = self.workspace.focused_pane;
        let (doc_id, tab_id) = self.active_tab_ids(pane)?;
        Some((pane, doc_id, tab_id))
    }

    pub(super) fn edit_pane_doc_and_refresh<F>(&mut self, pane_id: PaneId, edit: F) -> Task<Message>
    where
        F: FnOnce(&mut crate::doc_widget::LiveTabModel, &mut DocumentBuffer),
    {
        let Some((doc_id, tab_id)) = self.active_tab_ids(pane_id) else {
            return Task::none();
        };
        let mut changed = false;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let before_version = doc.version();
                edit(tab, doc);
                changed = doc.version() != before_version;
                tab.session.reset_kill_yank_chain();
            });
        }
        if changed {
            self.mark_document_dirty(doc_id);
        }
        Task::none()
    }

    pub(super) fn run_context_command(
        &mut self,
        cmd: EditorCommand,
        mark_dirty: bool,
    ) -> Task<Message> {
        let Some((_, doc_id, tab_id)) = self.prepare_focused_context_tab() else {
            return Task::none();
        };
        let mut copied_text: Option<String> = None;
        let mut mutated = false;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let before_ver = doc.version();
                if let CommandEffect::CopiedToClipboard(s) = tab.session.execute(doc, cmd) {
                    copied_text = Some(s);
                }
                mutated = doc.version() != before_ver;
                tab.scroll_caret_into_view(doc);
            });
        }
        if mark_dirty && mutated {
            self.mark_document_dirty(doc_id);
        }
        self.sync_selection_toolbar_on_change();
        if let Some(s) = copied_text {
            self.clipboard.record_text_copy(&s);
            return clipboard::write(s);
        }
        Task::none()
    }

    pub(super) fn handle_document_mutated(
        &mut self,
        id: DocId,
        word_count: usize,
        block_count: usize,
    ) -> Task<Message> {
        let old_words = self.documents.get(&id).map_or(word_count, |open| open.word_count);
        let delta_words = word_count.saturating_sub(old_words);
        let mut total_blocks = 0usize;
        if let Some(open) = self.documents.get_mut(&id) {
            open.word_count = word_count;
            open.paragraph_count = block_count;
            total_blocks = open.doc.read(DocumentBuffer::block_count);
        }
        self.clamp_tab_models_for_doc(id, total_blocks);
        self.record_session_word_delta(old_words, word_count);
        self.record_typed_words(delta_words as u64);
        self.sync_after_document_mutation(id);
        Task::none()
    }

    fn sync_after_document_mutation(&mut self, doc_id: DocId) {
        self.on_document_edited_for_autosave(doc_id);
        self.sync_metadata_editors_for_doc(doc_id);
        self.sync_doc_subscriptions_if_changed(doc_id);
        if self.active_doc_id() == Some(doc_id) {
            self.cancel_spell_fix_all_internal(None);
            self.cancel_replace_all_internal(None);
            self.refresh_active_focus_filter_cache();
            if self.is_right_drawer_open(RightDrawer::Entities)
                && self.entities_inspector.selected_entity.is_some()
            {
                self.refresh_entity_occurrences_cache();
            }
            if self.reset_script_only_search_scope_if_prose() {
                self.recompute_active_search();
            } else {
                self.pull_search_cache_after_context_change();
            }
            if self.settings.panels.outline_open {
                self.refresh_active_outline();
            }
        }
    }

    pub(super) fn handle_app_command(&mut self, pid: PaneId, command: EditorCommand) -> Task<Message> {
        match command {
            EditorCommand::SaveFile => self.save_active_document(false),
            EditorCommand::SaveFileAs => self.save_active_document(true),
            EditorCommand::OpenFile => return self.open_file_dialog_action(),
            EditorCommand::NewTab => return self.dispatch_update(Message::NewTabInPane(pid)),
            EditorCommand::SplitPaneBelow => {
                self.split_pane_sharing_active_doc(pid, SplitAxis::Horizontal);
            }
            EditorCommand::SplitPaneRight => {
                self.split_pane_sharing_active_doc(pid, SplitAxis::Vertical);
            }
            EditorCommand::ClosePane => return self.request_close_pane(pid),
            EditorCommand::KeepOnlyPane => return self.request_keep_only_pane(pid),
            EditorCommand::FocusNextPane => {
                let prev = self.workspace.focused_pane;
                let next = self.workspace.focus_next_pane();
                if next != prev {
                    self.on_active_document_changed();
                }
            }
            EditorCommand::NextTab => {
                if self.workspace.cycle_next_tab(pid) {
                    self.on_active_document_changed();
                }
            }
            EditorCommand::CloseTab => {
                if let Some(tabs) = self.workspace.tabs_of(pid)
                    && !tabs.is_empty()
                    && let Some(active) = self.workspace.active_tab_of(pid).cloned()
                    && let Some(idx) = tabs.iter().position(|t| t.tab_id == active.tab_id)
                {
                    return self.dispatch_update(Message::CloseTab(pid, idx));
                }
            }
            EditorCommand::ToggleCitationsDrawer => {
                return self.dispatch_update(Message::ToggleDrawer(RightDrawer::DocumentCitations));
            }
            EditorCommand::ToggleBookmarksDrawer => {
                return self.dispatch_update(Message::ToggleDrawer(RightDrawer::AllBookmarks));
            }
            EditorCommand::ToggleOutlineDrawer => return self.dispatch_update(Message::ToggleOutline),
            EditorCommand::ToggleFocusDimming => return self.dispatch_update(Message::CycleFocusDimming),
            EditorCommand::ToggleTypewriterScroll => return self.dispatch_update(Message::ToggleTypewriter),
            EditorCommand::ToggleWorkbench => return self.dispatch_update(Message::ToggleWorkbench),
            EditorCommand::BrowseKillRing => {
                self.open_overlay(ActiveOverlay::KillRingPicker(KillRingPickerState {
                    pane_id: pid,
                    query: String::new(),
                }));
                return self.focus_chrome_input_for_pointer("kill-ring-search");
            }
            EditorCommand::OpenFindPanel => {
                return self.dispatch_update(Message::OpenSearchPanel { replace: false });
            }
            EditorCommand::OpenReplacePanel => {
                return self.dispatch_update(Message::OpenSearchPanel { replace: true });
            }
            EditorCommand::OpenCommandPalette => {
                // Handled globally by `GlobalShortcutLayer` (`map_global_shortcut`) as the single
                // root hotkey owner so Command Palette toggles cleanly from any focus state.
            }
            EditorCommand::OpenUnicodePicker => {
                return self.dispatch_update(Message::UnicodePicker(
                    crate::unicode_picker::UnicodePickerAction::Open,
                ));
            }
            EditorCommand::OpenLinkEditor => return self.open_link_editor_from_shortcut(pid),
            EditorCommand::ToggleInlineFormat(kind) => {
                return self.toggle_inline_format_from_shortcut(pid, kind);
            }
            _ => {}
        }
        Task::none()
    }

    fn insert_open_document(&mut self, spec: OpenDocumentSpec) -> SharedDocument {
        let word_count = spec.buf.total_words();
        let paragraph_count = spec.buf.non_empty_block_count();
        let headings = initial_headings_for_buf(&spec.buf);
        let outline_version = spec.buf.version();
        let shared_doc =
            SharedDocument::new(spec.id.0, spec.buf, Arc::clone(&self.services.index_hub));
        self.documents.insert(
            spec.id,
            OpenDocument {
                id: spec.id,
                path: spec.path,
                base_sha256: spec.base_sha256,
                untitled_slot: None,
                title: spec.title,
                doc: shared_doc.clone(),
                dirty: spec.autosave_state.is_dirty(),
                autosave_state: spec.autosave_state,
                autosave_job_id: 0,
                word_count,
                paragraph_count,
                headings,
                outline_version,
                collapsed_headings: Arc::new(std::collections::BTreeSet::new()),
                citation_style: spec.cite_cfg.citation_style,
                placement: spec.cite_cfg.placement,
                has_custom_citation_settings: spec.has_custom_citation_settings,
                screenplay_page_breaks: None,
                sidecar: spec.sidecar,
            },
        );
        self.register_doc_citation_meta(spec.id);
        self.record_doc_script_baseline(spec.id);
        self.sync_metadata_editors_for_doc(spec.id);
        self.force_sync_doc_subscriptions(spec.id);
        shared_doc
    }

    pub(super) fn create_untitled_document(&mut self) -> DocId {
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;
        let title = format!("Untitled-{}.md", id.0);
        let buf = DocumentBuffer::from_markdown("# Untitled\n\n");
        let cite_cfg = DocumentCitationSettings {
            citation_style: self.settings.citation_style,
            placement: self.settings.placement,
        };
        let _ = self.insert_open_document(OpenDocumentSpec {
            id,
            path: None,
            base_sha256: None,
            autosave_state: folio_core::AutosaveState::Clean,
            title,
            buf,
            cite_cfg,
            has_custom_citation_settings: false,
            sidecar: folio_core::DocumentSidecar::default(),
        });
        id
    }

    pub(super) fn open_path_in_pane(&mut self, pane_id: PaneId, path: PathBuf) -> Task<Message> {
        if !super::widgets::is_imported_screenplay_path(&path)
            && let Some((existing_pane, tab_idx, title)) =
                self.find_open_tab_for_path(pane_id, &path)
        {
            self.workspace.select_tab(existing_pane, tab_idx);
            self.dismiss_all_modals_and_popups();
            self.on_active_document_changed();
            self.record_recent_file(path);
            self.status_toast = format!("Switched to {title}");
            return self.focus_editor();
        }
        let now_ms = self.now_ms();
        if crate::platform::file_byte_len(&path).is_some_and(|len| len > ASYNC_OPEN_FILE_BYTES) {
            if !self.media.file_loading.insert(path.clone()) {
                return Task::none();
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_owned();
            self.status_toast = format!("Opening {name}…");
            let autosave_dir = self.autosave_dir.clone();
            let sidecar_dir = self.sidecar_dir.clone();
            let bg_path = path.clone();
            let tx = self.worker_events_tx.clone();
            if !crate::platform::spawn_bg_unit("folio-file-open", move || {
                let result = super::autosave_ops::load_path_with_autosave_recovery(
                    &bg_path,
                    &autosave_dir,
                    now_ms,
                )
                .map(|loaded| attach_loaded_sidecar(loaded, &sidecar_dir));
                let _ = tx.send(WorkerEvent::DocumentLoaded {
                    pane_id: pane_id.0,
                    path: bg_path,
                    payload: super::worker_events::LoadedFilePayload(Arc::new(Mutex::new(Some(
                        result,
                    )))),
                });
            }) {
                self.media.file_loading.remove(&path);
            }
            return Task::none();
        }
        let loaded = match super::autosave_ops::load_path_with_autosave_recovery(
            &path,
            &self.autosave_dir,
            now_ms,
        ) {
            Ok(loaded) => loaded,
            Err(err) => {
                self.status_toast = err;
                return Task::none();
            }
        };
        let sidecar = loaded
            .path
            .as_deref()
            .map(|p| {
                folio_core::load_document_sidecar(
                    &self.sidecar_dir,
                    &folio_core::DocumentKey::for_path(p),
                )
            })
            .unwrap_or_default();
        self.finish_open_loaded_document(pane_id, path, loaded, sidecar)
    }

    pub(super) fn handle_document_loaded(
        &mut self,
        pane_id: PaneId,
        path: PathBuf,
        payload: super::worker_events::LoadedFilePayload,
    ) -> Task<Message> {
        self.media.file_loading.remove(&path);
        let Some(result) = payload.0.lock().ok().and_then(|mut g| g.take()) else {
            return Task::none();
        };
        let target_pane = if self.workspace.tabs_of(pane_id).is_some() {
            pane_id
        } else {
            self.workspace.focused_pane
        };
        match result {
            Ok(AsyncLoadedDocument { loaded, sidecar }) => {
                self.finish_open_loaded_document(target_pane, path, loaded, sidecar)
            }
            Err(err) => {
                self.status_toast = err;
                Task::none()
            }
        }
    }

    pub(super) fn finish_open_loaded_document(
        &mut self,
        pane_id: PaneId,
        path: PathBuf,
        loaded: LoadedPathDocument,
        sidecar: folio_core::DocumentSidecar,
    ) -> Task<Message> {
        let title = loaded.title;
        let open_path = loaded.path;
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;
        let has_custom_citation_settings = open_path
            .as_ref()
            .is_some_and(|p| self.settings.document_citations.contains_key(p));
        let cite_cfg = open_path
            .as_ref()
            .and_then(|p| self.settings.document_citations.get(p).copied())
            .unwrap_or(DocumentCitationSettings {
                citation_style: self.settings.citation_style,
                placement: self.settings.placement,
            });
        let now_ms = self.now_ms();
        let mut buf = loaded.buf;
        let mut autosave_state = loaded.autosave_state;
        if let Some(bg) = self.take_background_transclusion_target(&path)
            && bg.dirty
        {
            buf = bg.doc.read(Clone::clone);
            autosave_state = autosave_state.on_edit(now_ms, buf.version());
        }
        let save_state = autosave_state.tab_save_state();
        let shared_doc = self.insert_open_document(OpenDocumentSpec {
            id,
            path: open_path,
            base_sha256: loaded.base_sha256,
            autosave_state,
            title: title.clone(),
            buf,
            cite_cfg,
            has_custom_citation_settings,
            sidecar,
        });

        if let Some(tab_id) = self.workspace.open_tab_in_pane(pane_id, id, &title) {
            if save_state != folio_core::TabSaveState::Clean {
                self.workspace.update_doc_save_state(id, None, save_state);
            }
            self.tab_models.insert(
                tab_id,
                LiveTabModel::new(id.0, shared_doc, self.settings.keymap_mode),
            );
        }
        self.ensure_document_images_loaded(id);
        self.dismiss_all_modals_and_popups();
        self.on_active_document_changed();
        self.record_recent_file(path.clone());
        let words = self.documents.get(&id).map_or(0, |d| d.word_count);
        if loaded.recovered {
            self.status_toast = format!("Recovered unsaved changes for {title} ({words} words)");
        } else {
            let verb = if loaded.imported { "Imported" } else { "Opened" };
            self.status_toast = format!("{verb} {} ({words} words)", path.display());
        }
        self.focus_editor()
    }

    pub(super) fn on_left_drawer_activated(&mut self, drawer: LeftDrawer) -> Task<Message> {
        self.refresh_active_outline();
        let mobile_overlay =
            self.has_open_overlay_sidebar() && !self.should_auto_focus_chrome_input();
        match drawer {
            LeftDrawer::Outline => {
                self.refresh_active_doc_map();
                if mobile_overlay {
                    self.blur_all_inputs()
                } else {
                    self.focus_editor()
                }
            }
            LeftDrawer::Search => {
                self.refresh_search_on_drawer_activate();
                self.refresh_active_doc_map();
                self.focus_chrome_input_for_pointer("search-query-input")
            }
            LeftDrawer::Spelling => {
                self.refresh_active_doc_map();
                self.refresh_focused_spell_suggestions();
                if mobile_overlay {
                    self.blur_all_inputs()
                } else {
                    self.focus_editor()
                }
            }
        }
    }

    pub(super) fn on_right_drawer_activated(&mut self, drawer: RightDrawer) -> Task<Message> {
        let mobile_overlay =
            self.has_open_overlay_sidebar() && !self.should_auto_focus_chrome_input();
        match drawer {
            RightDrawer::AllBookmarks => {
                let focus_task = self.focus_chrome_input_for_pointer("bookmarks-search");
                let fav_task = self.refresh_bookmarks_drawer_cache();
                Task::batch([focus_task, fav_task])
            }
            RightDrawer::DocumentCitations => {
                if mobile_overlay {
                    self.blur_all_inputs()
                } else {
                    self.focus_editor()
                }
            }
            RightDrawer::Entities => {
                self.refresh_entity_occurrences_cache();
                if mobile_overlay {
                    self.blur_all_inputs()
                } else {
                    self.focus_editor()
                }
            }
        }
    }

    fn cached_spell_doc_map_matches(&mut self, doc_id: DocId) -> Arc<DocumentMapMatches> {
        let rev = self.services.spell_cache.revision().max(1);
        if let Some((cached_doc, cached_rev, cached)) = &self.doc_map.cached_spell_matches
            && *cached_doc == doc_id
            && *cached_rev == rev
        {
            return Arc::clone(cached);
        }
        let issues = self.services.spell_cache.doc_issues();
        let built = Arc::new(DocumentMapMatches::from_spell_issues(&issues, rev));
        self.doc_map.cached_spell_matches = Some((doc_id, rev, Arc::clone(&built)));
        built
    }

    /// Refreshes the zero-copy SumTree-backed [`DocumentMapSource`] for the active document
    /// and active [`LeftDrawer`] mode in O(1) when the left sidebar is open (reusing cached
    /// spelling `Arc<DocumentMapMatches>` and persistent `Arc<HashMap>` `image_aspects`).
    pub(super) fn refresh_active_doc_map(&mut self) {
        if !self.settings.panels.outline_open {
            self.doc_map.key = None;
            return;
        }
        let Some((doc_id, doc_handle)) = self
            .active_doc_id()
            .and_then(|id| self.documents.get(&id).map(|open| (id, open.doc.clone())))
        else {
            self.doc_map.source = Arc::new(DocumentMapSource::empty());
            self.doc_map.key = None;
            return;
        };
        let snapshot = doc_handle.snapshot();
        let ver = snapshot.version;

        self.doc_map.match_revision = self.doc_map.match_revision.saturating_add(1);
        let rev = self.doc_map.match_revision;
        let spell_active = self.settings.spellcheck_enabled && !self.services.spell_dict.is_empty();
        let (matches, secondary_matches) = match self.settings.left_drawer_tab {
            LeftDrawer::Outline => {
                let primary = if self.search.matches.is_empty() {
                    Arc::new(DocumentMapMatches::default())
                } else {
                    Arc::new(DocumentMapMatches::from_search(
                        Arc::clone(&self.search.matches),
                        Arc::clone(&self.search.block_runs),
                        rev,
                    ))
                };
                let secondary = if spell_active {
                    self.cached_spell_doc_map_matches(doc_id)
                } else {
                    Arc::new(DocumentMapMatches::default())
                };
                (primary, secondary)
            }
            LeftDrawer::Search => (
                Arc::new(DocumentMapMatches::from_search(
                    Arc::clone(&self.search.matches),
                    Arc::clone(&self.search.block_runs),
                    rev,
                )),
                Arc::new(DocumentMapMatches::default()),
            ),
            LeftDrawer::Spelling => {
                let primary = if self.settings.spellcheck_enabled {
                    self.cached_spell_doc_map_matches(doc_id)
                } else {
                    Arc::new(DocumentMapMatches::default())
                };
                (primary, Arc::new(DocumentMapMatches::default()))
            }
        };
        self.doc_map.source = Arc::new(DocumentMapSource {
            snapshot,
            matches,
            secondary_matches,
            image_aspects: Arc::clone(&self.media.image_aspects),
            doc_id: doc_id.0,
            doc_version: ver,
            script_page_body_height_px: f64::from(
                folio_typo::screenplay_page_body_height_px(&self.typo),
            ),
        });
        self.doc_map.key = Some((doc_id, ver, self.settings.left_drawer_tab));
    }

    /// Returns the active document's collapsed heading block IDs for [`UnifiedDocumentMap`].
    pub(super) fn active_collapsed_headings(&self) -> Arc<std::collections::BTreeSet<u64>> {
        self.active_document()
            .map(|d| Arc::clone(&d.collapsed_headings))
            .unwrap_or_default()
    }

    /// Returns the active pane's authoritative editor camera state for [`UnifiedDocumentMap`].
    pub(super) fn active_doc_map_camera(&self) -> DocumentMapCamera {
        let Some(tab) = self.active_tab_model() else {
            return DocumentMapCamera::default();
        };
        DocumentMapCamera {
            editor_scroll_y: tab.scroll_y,
            editor_viewport_h: f64::from(tab.last_viewport_height.max(180.0)),
        }
    }

    /// Computes the active pane's currently visible block index range for background worker
    /// viewport prioritization and on-demand image loading.
    pub(super) fn active_viewport_blocks(&self) -> Option<std::ops::Range<usize>> {
        let tab = self.active_tab_model()?;
        let doc_handle = tab.doc.clone();
        doc_handle.read(|doc| {
            let count = doc.block_count();
            if count == 0 {
                return None;
            }
            let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
            let vp_h = f64::from(tab.last_viewport_height.max(180.0));
            let doc_top = (tab.scroll_y - top_pad).max(0.0);
            let vis = doc.visible_blocks(doc_top, vp_h);
            if vis.is_empty() {
                let b = tab.session.cursor.block.min(count - 1);
                Some(b..(b + 1))
            } else {
                Some(vis)
            }
        })
    }

    /// Toggles collapsed/expanded state for heading `block_id` on the active document.
    pub(super) fn toggle_doc_map_section(&mut self, block_id: u64) {
        if let Some(doc_id) = self.active_doc_id()
            && let Some(open) = self.documents.get_mut(&doc_id)
        {
            let set = Arc::make_mut(&mut open.collapsed_headings);
            if !set.remove(&block_id) {
                set.insert(block_id);
            }
        }
    }

    /// Reorders a single block or heading subtree (`range`) to `target_gap` in ONE atomic
    /// undoable operation while preserving block IDs and collapsed heading state.
    pub(super) fn move_document_map_blocks(
        &mut self,
        range: std::ops::Range<usize>,
        target_gap: usize,
    ) -> Task<Message> {
        let focus_task = self.focus_editor();
        self.dismiss_pane_popups();
        let pane_id = self.workspace.focused_pane;
        let Some((doc_id, tab_id)) = self.active_tab_ids(pane_id) else {
            return focus_task;
        };
        let mut mutated = false;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let before_ver = doc.version();
                let out = doc.move_block_range(range, target_gap, tab.session.cursor);
                if out.version != before_ver {
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.session.reset_kill_yank_chain();
                    tab.selected_blocks.clear();
                    tab.active_word_ghost = None;
                    mutated = true;
                }
            });
        }
        if !mutated {
            return focus_task;
        }
        self.mark_document_dirty(doc_id);
        self.refresh_active_outline();
        focus_task
    }

    /// Scrolls the active editor pane from a wheel event on the document map.
    /// The document map derives its rendered rows and viewport highlight directly from `scroll_y`.
    pub(super) fn scroll_active_pane_from_map(&mut self, delta_y: f64) -> Task<Message> {
        self.scroll_active_pane_by_map_gesture(|_, _, _| delta_y)
    }

    /// Scrubs the active editor pane to a global progress fraction in `[0.0, 1.0]` from the
    /// document map's slim right-edge global scrub rail.
    pub(super) fn scrub_active_pane_from_map(&mut self, fraction: f64) -> Task<Message> {
        let t = fraction.clamp(0.0, 1.0);
        self.scroll_active_pane_by_map_gesture(move |doc, scroll_y, vh| {
            let max_scroll = (doc.total_height() - f64::from(vh) + 200.0).max(0.0);
            t * max_scroll - scroll_y
        })
    }

    /// Single owner of document-map scrolling. `delta_for(doc, scroll_y, viewport_height)`
    /// returns the vertical scroll delta in pixels. A move that really changes `scroll_y`
    /// suspends typewriter centering on the scrolled tab.
    fn scroll_active_pane_by_map_gesture(
        &mut self,
        delta_for: impl FnOnce(&DocumentBuffer, f64, f32) -> f64,
    ) -> Task<Message> {
        let services = Arc::clone(&self.services);
        let tab_id = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .map(|t| t.tab_id);
        let mut moved = false;
        if let Some(tab) = self.active_tab_model_mut() {
            let doc_handle = tab.doc.clone();
            moved = doc_handle.read(|doc| {
                let vh = tab.last_viewport_height.max(180.0);
                let dy = delta_for(doc, tab.scroll_y, vh);
                let moved = tab.apply_scroll_delta(doc, dy, vh);
                let vis = tab.visible_block_range(doc);
                if services.index_hub.active_doc_id() == tab.doc_id {
                    services.index_hub.set_active_viewport(vis);
                }
                moved
            });
        }
        if let Some(tab_id) = tab_id {
            self.suspend_typewriter_on_user_scroll(tab_id, moved);
        }
        self.ensure_visible_images_loaded();
        self.recenter_convergence_for_viewport();
        self.sync_selection_toolbar_on_change();
        Task::none()
    }

    pub(super) fn split_pane_sharing_active_doc(&mut self, pane_id: PaneId, axis: SplitAxis) {
        if !self.responsive_metrics().allows_pane_splitting() {
            return;
        }
        let Some(active) = self.workspace.active_tab_of(pane_id).cloned() else {
            return;
        };
        let Some(open) = self.documents.get(&active.doc_id) else {
            return;
        };
        let doc_handle = open.doc.clone();
        let title = open.title.clone();
        let save_state = open.autosave_state.tab_save_state();
        if let Some((_new_pane, new_tab)) =
            self.workspace
                .split_pane(pane_id, axis, active.doc_id, title)
        {
            if save_state != folio_core::TabSaveState::Clean {
                self.workspace
                    .update_doc_save_state(active.doc_id, None, save_state);
            }
            self.tab_models.insert(
                new_tab,
                LiveTabModel::new(active.doc_id.0, doc_handle, self.settings.keymap_mode),
            );
            self.dismiss_pane_popups();
        }
    }

    #[cfg(all(
        not(target_arch = "wasm32"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    fn resolve_native_save_path(&self, doc_id: DocId, force_dialog: bool) -> Option<PathBuf> {
        let open = self.documents.get(&doc_id)?;
        if !force_dialog && let Some(ref p) = open.path {
            return Some(p.clone());
        }
        let mut dialog = rfd::FileDialog::new()
            .set_file_name(&open.title)
            .add_filter("Markdown", &["md", "markdown"]);
        if let Some(parent) = open.path.as_ref().and_then(|p| p.parent()) {
            dialog = dialog.set_directory(parent);
        }
        dialog.save_file()
    }

    pub(super) fn save_active_document(&mut self, force_dialog: bool) {
        #[cfg(target_arch = "wasm32")]
        {
            match self.save_active_document_to_vfs(folio_core::vfs::global_wasm_vfs()) {
                Ok((path, bytes)) => {
                    if force_dialog {
                        let name = path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("Untitled.md")
                            .to_owned();
                        crate::platform::trigger_save_or_export_bytes(
                            name,
                            "text/markdown;charset=utf-8".to_owned(),
                            bytes,
                        );
                    }
                }
                Err(err) => {
                    self.status_toast = format!("Save failed: {err}");
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(doc_id) = self.active_doc_id() else {
                return;
            };
            self.ensure_citations_formatted_sync(doc_id);
            if crate::platform::uses_host_file_picker() {
                self.save_active_document_via_host(doc_id, force_dialog);
            } else {
                self.save_active_document_desktop(doc_id, force_dialog);
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_active_document_via_host(&mut self, doc_id: DocId, force_dialog: bool) {
        let Some(target_path) = self.documents.get(&doc_id).map(|open| {
            open.path
                .clone()
                .unwrap_or_else(|| crate::platform::mobile_document_path(&open.title))
        }) else {
            return;
        };
        if let Some(parent) = target_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(bytes) = self.write_document_to_store(
            doc_id,
            target_path.clone(),
            &folio_core::vfs::NativeFs,
        ) && force_dialog
        {
            let name = target_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.md")
                .to_owned();
            crate::platform::trigger_save_or_export_bytes(
                name,
                "text/markdown;charset=utf-8".to_owned(),
                bytes,
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn save_active_document_desktop(&mut self, doc_id: DocId, force_dialog: bool) {
        #[cfg(all(
            not(target_arch = "wasm32"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        if let Some(path) = self.resolve_native_save_path(doc_id, force_dialog) {
            let _ = self.write_document_to_path(doc_id, path);
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let _ = (doc_id, force_dialog);
    }

    pub(super) fn write_document_to_path(
        &mut self,
        doc_id: DocId,
        path: PathBuf,
    ) -> Result<(), String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.write_document_to_store(doc_id, path, &folio_core::vfs::NativeFs)
                .map(|_| ())
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.write_document_to_store(doc_id, path, folio_core::vfs::global_wasm_vfs())
                .map(|_| ())
        }
    }

    pub(super) fn write_document_to_store<S: folio_core::vfs::ByteStore>(
        &mut self,
        doc_id: DocId,
        path: PathBuf,
        store: &S,
    ) -> Result<Vec<u8>, String> {
        let content = self
            .documents
            .get(&doc_id)
            .map(|open| open.doc.read(DocumentBuffer::to_markdown))
            .unwrap_or_default();
        let bytes = content.into_bytes();
        let old_key = self.document_key_for_doc(doc_id);
        let mtime = self.mtime_override();
        let write_result = folio_core::atomic_write_bytes_in(store, &path, &bytes, mtime);
        match write_result {
            Ok(()) => {
                self.detach_other_open_docs_at_path(doc_id, &path);
                let new_title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Document.md")
                    .to_owned();
                let custom_cite_cfg = self.documents.get_mut(&doc_id).and_then(|open| {
                    open.path = Some(path.clone());
                    open.title = new_title.clone();
                    open.has_custom_citation_settings
                        .then_some(DocumentCitationSettings {
                            citation_style: open.citation_style,
                            placement: open.placement,
                        })
                });
                self.on_document_saved_for_autosave(doc_id, old_key, &path, &bytes);
                self.register_doc_citation_meta(doc_id);
                if let Some(cfg) = custom_cite_cfg {
                    self.settings.document_citations.insert(path.clone(), cfg);
                }
                self.workspace.update_doc_save_state(
                    doc_id,
                    Some(&new_title),
                    folio_core::TabSaveState::Clean,
                );
                self.record_recent_file(path.clone());
                self.save_dirty_transclusions_for_parent(doc_id);
                self.record_saved_path_for_sync(&path, &bytes);
                self.force_sync_doc_subscriptions(doc_id);
                self.status_toast = format!("Saved {}", path.display());
                Ok(bytes)
            }
            Err(err) => {
                self.status_toast = format!("Save failed: {err}");
                Err(err.to_string())
            }
        }
    }

    pub(super) fn export_active(&mut self, fmt: ExportFormat) {
        if crate::platform::uses_host_file_picker() {
            match self.serialize_active_document_export(fmt.ext) {
                Ok((suggested, mime, bytes)) => {
                    crate::platform::trigger_save_or_export_bytes(
                        suggested.clone(),
                        mime.to_owned(),
                        bytes,
                    );
                    self.status_toast = format!("Exported {} ({suggested})", fmt.label);
                }
                Err(err) => {
                    self.status_toast = format!("Export failed: {err}");
                }
            }
        } else {
            self.export_active_desktop_dialog(fmt);
        }
    }

    fn export_active_desktop_dialog(&mut self, fmt: ExportFormat) {
        #[cfg(all(
            not(target_arch = "wasm32"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        {
            let Some(doc_id) = self.active_doc_id() else {
                return;
            };
            let Some(doc) = self.documents.get(&doc_id) else {
                return;
            };
            let stem = strip_document_extension(&doc.title);
            let default_name = format!("{stem}.{}", fmt.ext);
            let Some(path) = rfd::FileDialog::new()
                .set_file_name(&default_name)
                .add_filter(fmt.label, &[fmt.ext])
                .save_file()
            else {
                return;
            };
            let _ = self.export_active_document_to_path(fmt.ext, &path);
        }
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        let _ = fmt;
    }

    pub(super) fn mark_document_dirty(&mut self, doc_id: DocId) {
        let mut old_words = 0usize;
        let mut new_words = 0usize;
        let mut delta = 0usize;
        let mut total_blocks = 0usize;
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.doc.read(|buf| {
                old_words = open.word_count;
                new_words = buf.total_words();
                delta = new_words.saturating_sub(old_words);
                open.word_count = new_words;
                open.paragraph_count = buf.non_empty_block_count();
                total_blocks = buf.block_count();
            });
        }
        self.clamp_tab_models_for_doc(doc_id, total_blocks);
        self.prune_stale_video_sessions();
        self.record_session_word_delta(old_words, new_words);
        self.record_typed_words(delta as u64);
        self.sync_after_document_mutation(doc_id);
        self.sync_doc_subscriptions_if_changed(doc_id);
    }

    pub(super) fn record_typed_words(&mut self, delta: u64) {
        if delta == 0 {
            return;
        }
        self.words_typed_today = self.words_typed_today.saturating_add(delta);
        let _ = self.citations_ui.store_writer.send(StoreWriteOp::AddWords(delta));
    }

    /// Re-centers bounded height convergence when the user scrolls or jumps into an unmeasured
    /// region of a large manuscript (`block_count > DEFAULT_SHAPED_LIMIT`).
    pub(super) fn recenter_convergence_for_viewport(&self) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        let Some(vp) = self.active_viewport_blocks() else {
            return;
        };
        self.services.index_hub.set_active_viewport(vp.clone());
        let center = vp.start + vp.len() / 2;
        self.services
            .height_worker
            .recenter_viewport(doc_id.0, center);
    }

    /// Returns `true` iff `pane_id` is the single designated height-writeback authority for
    /// `doc_id` (the focused pane when it shows `doc_id`, else the first pane showing `doc_id`).
    pub(super) fn is_height_authority_pane(&self, pane_id: PaneId, doc_id: DocId) -> bool {
        if self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .is_some_and(|t| t.doc_id == doc_id)
        {
            return pane_id == self.workspace.focused_pane;
        }
        self.workspace
            .pane_ids()
            .into_iter()
            .find(|&pid| {
                self.workspace
                    .active_tab_of(pid)
                    .is_some_and(|t| t.doc_id == doc_id)
            })
            == Some(pane_id)
    }

    fn active_clamped_typography(&self) -> folio_typo::TypographyConfig {
        let fallback_w = self.pane_effective_viewport_size(self.workspace.focused_pane).width;
        let pane_w = self
            .active_tab_model()
            .map(|m| {
                if m.last_viewport_width >= 160.0 {
                    m.last_viewport_width
                } else {
                    fallback_w
                }
            })
            .unwrap_or(fallback_w);
        clamped_frame_typography(&self.typo, pane_w)
    }

    /// Pushes updated frame typography to `HeightConvergenceWorker`, which automatically
    /// re-measures its already-held snapshot.
    pub(super) fn notify_typography_changed(&self) {
        self.services
            .height_worker
            .set_typography(self.active_clamped_typography());
    }

    /// Synchronizes `HeightConvergenceWorker` with the active pane's clamped column measure only
    /// when the effective typography actually changed (e.g., narrow split or window resize).
    pub(super) fn sync_height_worker_typography_if_changed(&self) {
        self.services
            .height_worker
            .set_typography_if_changed(self.active_clamped_typography());
    }

    /// Synchronizes `HeightConvergenceWorker` if `tab_id` is the active tab of the focused pane
    /// and its clamped column measure changed.
    pub(super) fn sync_height_worker_typography_if_active_tab(&self, tab_id: TabId) {
        if self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .is_some_and(|t| t.tab_id == tab_id)
        {
            self.sync_height_worker_typography_if_changed();
        }
    }

    pub(super) fn active_doc_id(&self) -> Option<DocId> {
        self.workspace
            .active_tab_of(self.workspace.focused_pane)
            .map(|t| t.doc_id)
    }

    pub(super) fn active_document(&self) -> Option<&OpenDocument> {
        self.documents.get(&self.active_doc_id()?)
    }

    pub(super) fn active_tab_model(&self) -> Option<&LiveTabModel> {
        let tab = self.workspace.active_tab_of(self.workspace.focused_pane)?;
        self.tab_models.get(&tab.tab_id)
    }

    pub(super) fn active_tab_model_mut(&mut self) -> Option<&mut LiveTabModel> {
        let tab_id = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)?
            .tab_id;
        self.tab_models.get_mut(&tab_id)
    }

    pub(super) fn citation_records_for_doc(&self, doc_id: DocId) -> Vec<BookmarkCitation> {
        let cite_out = self.services.citation_cache.doc_output(doc_id.0);
        let snap = self.citations_ui.search_index.load();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for occ in &cite_out.occurrences {
            for tok in &occ.items {
                if seen.insert(tok.key.clone())
                    && let Some(cite) = snap.get_by_key(&tok.key)
                {
                    out.push(cite.clone());
                }
            }
        }
        out
    }

    pub(super) fn active_document_citation_records(&self) -> Vec<BookmarkCitation> {
        let Some(doc_id) = self.active_doc_id() else {
            return Vec::new();
        };
        self.citation_records_for_doc(doc_id)
    }
}
