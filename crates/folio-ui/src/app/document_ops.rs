//! Document lifecycle operations, image caching, context commands, and `DocumentSignal` routing.

use super::citations_ops::StoreWriteOp;
use super::widgets::load_document_from_text;
use super::{
    BlockMenuState, CachedImage, ContextMenuState, ExportFormat, FolioApp, KillRingPickerState,
    LeftDrawer, Message, OpenDocument, RightDrawer,
};
use crate::doc_map::{
    DocumentMapMatches, DocumentMapSource, VIRTUAL_WINDOW_BLOCK_THRESHOLD,
    viewport_bracket_y_range_for_source,
};
use crate::doc_widget::{DocumentSignal, DocumentWidget, LiveTabModel};
use crate::render_list::{VisibleImageRect, compute_image_display_rect};
use crate::settings::DocumentCitationSettings;
use crate::workspace::{DocId, PaneId, SplitAxis, TabId};
use folio_cite::{
    BookmarkCitation, FormattedDocumentCitations, export_bibtex, export_csl_json,
    export_hayagriva_yaml, export_html, export_markdown,
};
use folio_core::{
    BlockData, CommandEffect, DocPos, DocumentBuffer, EditorCommand, extract_document_citations,
    extract_headings,
};
use folio_typo::{
    CONVERGENCE_LARGE_DOC_RADIUS, ConvergenceJob, ConvergenceScope, DEFAULT_SHAPED_LIMIT,
    clamped_frame_typography,
};
use iced::Task;
use iced::clipboard;
use iced::widget::{Id, image, operation, scrollable};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

impl FolioApp {
    pub(super) fn dismiss_pane_popups(&mut self) {
        self.insert_picker = None;
        self.block_menu = None;
        self.context_menu = None;
        self.block_drag = None;
        self.hovered_citation = None;
    }

    /// Synchronizes every document-scoped sidebar, inline label table, and spellcheck job
    /// whenever the focused pane or its active tab changes.
    pub(super) fn sync_active_document_views(&mut self) {
        self.focused_spell_issue_idx = None;
        self.focused_spell_issue = None;
        self.sync_active_inline_labels();
        self.ensure_visible_images_loaded();
        if self.chrome.outline_open {
            self.refresh_active_outline();
        }
        self.resubmit_active_spell_job();
        if self.is_left_drawer_open(LeftDrawer::Search) || !self.search.query.is_empty() {
            self.recompute_active_search();
        }
        if self.chrome.outline_open {
            self.refresh_active_doc_map();
        } else {
            self.sync_search_highlights();
        }
    }

    /// Updates the shared atomic focus stock to mark the active editor pane focused.
    pub(super) fn mark_editor_focused(&self) {
        self.input
            .focused_editor_pane
            .store(self.workspace.focused_pane.0, Ordering::Release);
    }

    /// Returns keyboard focus to the active editor pane via Iced's native `Focusable` protocol.
    pub(super) fn focus_editor(&mut self) -> Task<Message> {
        let pane_id = self.workspace.focused_pane.0;
        self.input
            .focused_editor_pane
            .store(pane_id, Ordering::Release);
        operation::focus(DocumentWidget::<Message>::focus_id(pane_id))
    }

    /// Transfers keyboard focus from the editor to the chrome text input identified by `id`.
    pub(super) fn focus_chrome_input(&mut self, id: &'static str) -> Task<Message> {
        self.input.focused_editor_pane.store(0, Ordering::Release);
        operation::focus(Id::new(id))
    }

    /// Single-owner transition called whenever user navigation switches the active document.
    pub(super) fn on_active_document_changed(&mut self) {
        self.dismiss_pane_popups();
        self.hovered_block = None;
        self.autocomplete = None;
        self.mark_editor_focused();
        self.sync_active_document_views();
    }

    /// Drops any `LiveTabModel` whose `TabId` is no longer present in `self.workspace`.
    pub(super) fn prune_orphaned_tab_models(&mut self) {
        let live: HashSet<TabId> = self
            .workspace
            .pane_ids()
            .into_iter()
            .flat_map(|pid| {
                self.workspace
                    .tabs_of(pid)
                    .unwrap_or(&[])
                    .iter()
                    .map(|t| t.tab_id)
            })
            .collect();
        self.tab_models.retain(|tab_id, _| live.contains(tab_id));
    }

    pub(super) fn clear_active_block_selection(&self) {
        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            tab.selected_blocks.clear();
        }
    }

    pub(super) fn ensure_image_loaded(
        &mut self,
        raw_path: &str,
        base_dir: Option<&Path>,
    ) -> Option<(u32, u32)> {
        let key = raw_path.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.image_cache.get(key) {
            return Some((cached.width, cached.height));
        }
        let direct = PathBuf::from(key);
        let resolved = if direct.is_file() {
            direct
        } else {
            let dir = base_dir?;
            let joined = dir.join(key);
            if joined.is_file() {
                joined
            } else {
                return None;
            }
        };
        let (w, h) = ::image::image_dimensions(&resolved).ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        let handle = image::Handle::from_path(resolved);
        self.image_cache.insert(
            key.to_owned(),
            CachedImage {
                handle,
                width: w,
                height: h,
            },
        );
        let mut next_dims = (**self.services.image_dimensions.load()).clone();
        next_dims.insert(key.to_owned(), (w, h));
        self.services.image_dimensions.store(Arc::new(next_dims));
        Some((w, h))
    }

    pub(super) fn ensure_document_images_loaded(&mut self, doc_id: DocId) {
        self.ensure_images_loaded_in_range(doc_id, None);
    }

    /// Lazily loads image dimensions and handles for images in or near the active viewport.
    pub(super) fn ensure_visible_images_loaded(&mut self) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        let Some(vp) = self.active_viewport_blocks() else {
            return;
        };
        self.ensure_images_loaded_in_range(
            doc_id,
            Some(vp.start.saturating_sub(64)..(vp.end + 96)),
        );
    }

    fn ensure_images_loaded_in_range(
        &mut self,
        doc_id: DocId,
        explicit_range: Option<std::ops::Range<usize>>,
    ) {
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let base_dir = open
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(buf) = open.doc.lock() {
            let total = buf.block_count();
            let range = match explicit_range {
                Some(r) => r.start.min(total)..r.end.min(total),
                None if total <= VIRTUAL_WINDOW_BLOCK_THRESHOLD => 0..total,
                None => 0..160.min(total),
            };
            for block in buf.iter_blocks(range) {
                let BlockData::Image { ref path, .. } = block.data else {
                    continue;
                };
                let trimmed = path.trim();
                if !trimmed.is_empty()
                    && !self.image_cache.contains_key(trimmed)
                    && seen.insert(trimmed.to_owned())
                {
                    paths.push(trimmed.to_owned());
                }
            }
        }
        for p in paths {
            self.ensure_image_loaded(&p, base_dir.as_deref());
        }
    }

    pub(super) fn visible_images_for_tab(
        &self,
        tab_arc: &Arc<Mutex<LiveTabModel>>,
    ) -> Vec<VisibleImageRect> {
        let Ok(tab) = tab_arc.lock() else {
            return Vec::new();
        };
        if (tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5 && !tab.visible_images.is_empty() {
            return tab.visible_images.clone();
        }
        let Ok(doc) = tab.doc.lock() else {
            return tab.visible_images.clone();
        };
        let vp_w = tab.last_viewport_width.max(320.0);
        let vp_h = tab.last_viewport_height.max(240.0);
        let measure = self.typo.measure_px.min((vp_w - 96.0).max(240.0));
        let margin_x = ((vp_w - measure) * 0.5).max(48.0);
        let top_pad = 48.0_f64;
        let max_scroll = (doc.total_height() - f64::from(vp_h) + 200.0).max(0.0);
        let scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
        let doc_top = (scroll_y - top_pad).max(0.0);
        let vis = doc.visible_blocks(doc_top, f64::from(vp_h) + 180.0);
        let mut out = Vec::new();
        for idx in vis {
            if let BlockData::Image { ref path, .. } = doc.block(idx).data {
                let key = path.trim();
                if let Some(cached) = self.image_cache.get(key) {
                    let block_y = (doc.block_y_offset(idx) + top_pad - scroll_y) as f32;
                    let (x, y, width, height) = compute_image_display_rect(
                        margin_x,
                        measure,
                        block_y,
                        cached.width,
                        cached.height,
                    );
                    out.push(VisibleImageRect {
                        block_idx: idx,
                        path: key.to_owned(),
                        x,
                        y,
                        width,
                        height,
                    });
                }
            }
        }
        out
    }

    pub(super) fn active_tab_entry_and_model(
        &self,
        pane_id: PaneId,
    ) -> Option<(DocId, Arc<Mutex<crate::doc_widget::LiveTabModel>>)> {
        let tab_entry = self.workspace.active_tab_of(pane_id)?;
        let tab_arc = self.tab_models.get(&tab_entry.tab_id)?.clone();
        Some((tab_entry.doc_id, tab_arc))
    }

    pub(super) fn prepare_focused_context_tab(
        &mut self,
    ) -> Option<(PaneId, DocId, Arc<Mutex<crate::doc_widget::LiveTabModel>>)> {
        self.context_menu = None;
        self.mark_editor_focused();
        let pane = self.workspace.focused_pane;
        let (doc_id, tab_arc) = self.active_tab_entry_and_model(pane)?;
        Some((pane, doc_id, tab_arc))
    }

    pub(super) fn edit_pane_doc_and_refresh<F>(&mut self, pane_id: PaneId, edit: F) -> Task<Message>
    where
        F: FnOnce(&mut crate::doc_widget::LiveTabModel, &mut DocumentBuffer),
    {
        let Some((doc_id, tab_arc)) = self.active_tab_entry_and_model(pane_id) else {
            return Task::none();
        };
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                edit(&mut tab, &mut doc);
            }
        }
        self.mark_document_dirty(doc_id);
        self.refresh_document_citations(doc_id, false)
    }

    pub(super) fn run_context_command(
        &mut self,
        cmd: EditorCommand,
        mark_dirty: bool,
    ) -> Task<Message> {
        let Some((_, doc_id, tab_arc)) = self.prepare_focused_context_tab() else {
            return Task::none();
        };
        let mut copied_text: Option<String> = None;
        let mut mutated = false;
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                let before_ver = doc.version();
                if let CommandEffect::CopiedToClipboard(s) = tab.session.execute(&mut doc, cmd) {
                    copied_text = Some(s);
                }
                mutated = doc.version() != before_ver;
                tab.scroll_caret_into_view(&doc);
            }
        }
        let mut tasks = Vec::new();
        if mark_dirty && mutated {
            self.mark_document_dirty(doc_id);
            self.resubmit_active_spell_job();
            tasks.push(self.refresh_document_citations(doc_id, false));
        }
        if let Some(s) = copied_text {
            tasks.push(clipboard::write(s));
        }
        Task::batch(tasks)
    }

    pub(super) fn handle_document_signal(&mut self, sig: DocumentSignal) -> Task<Message> {
        match sig {
            DocumentSignal::Focused { pane_id } => {
                let target = PaneId(pane_id);
                let pane_changed = self.workspace.focused_pane != target;
                self.workspace.focused_pane = target;
                self.chrome.close_settings();
                if pane_changed {
                    self.on_active_document_changed();
                } else {
                    self.dismiss_pane_popups();
                    self.sync_active_inline_labels();
                }
                self.focus_editor()
            }
            DocumentSignal::HoverChanged { pane_id, hovered } => {
                if self.block_drag.is_none()
                    && self.insert_picker.is_none()
                    && self.context_menu.is_none()
                {
                    self.hovered_block = hovered.map(|rect| (PaneId(pane_id), rect));
                }
                Task::none()
            }
            DocumentSignal::CitationHoverChanged { pane_id, hovered } => {
                self.handle_citation_hover_changed(PaneId(pane_id), hovered)
            }
            DocumentSignal::BlockDragMoved { window_y, .. } => {
                self.update(Message::BlockDragMove(window_y))
            }
            DocumentSignal::BlockDragReleased { .. } => self.update(Message::BlockDragRelease),
            DocumentSignal::BlockSelectionMenuRequested {
                pane_id,
                anchor_block,
            } => self.handle_block_selection_menu_requested(PaneId(pane_id), anchor_block),
            DocumentSignal::BlockSelectionCleared { .. } => {
                self.block_menu = None;
                Task::none()
            }
            DocumentSignal::ViewportChanged { .. } => {
                self.ensure_visible_images_loaded();
                self.maybe_resubmit_convergence_for_viewport();
                if self.chrome.outline_open {
                    return self.scroll_doc_map_to_viewport(None);
                }
                Task::none()
            }
            DocumentSignal::ContextMenuRequested {
                pane_id,
                pane_local_x,
                pane_local_y,
                has_selection,
                click_pos,
            } => self.handle_context_menu_requested(
                PaneId(pane_id),
                (pane_local_x, pane_local_y),
                has_selection,
                click_pos,
            ),
            DocumentSignal::ClearSpellFocus { .. } => {
                self.focused_spell_issue = None;
                Task::none()
            }
            DocumentSignal::CloseAutocomplete { .. } => {
                self.autocomplete = None;
                Task::none()
            }
            DocumentSignal::StatusChanged {
                prefix,
                isearch_query,
                ..
            } => {
                self.active_prefix = prefix;
                self.active_isearch = isearch_query;
                Task::none()
            }
            DocumentSignal::CitationTriggerChanged {
                pane_id,
                trigger,
                caret_rect,
            } => {
                if let Some(trig) = trigger {
                    return self.open_or_update_autocomplete(PaneId(pane_id), trig, caret_rect);
                }
                self.autocomplete = None;
                Task::none()
            }
            DocumentSignal::AutocompleteMove { delta, .. } => {
                if let Some(ref mut ac) = self.autocomplete {
                    let total = ac.total_items();
                    if total > 0 {
                        let len = total as isize;
                        ac.selected = (ac.selected as isize + delta).rem_euclid(len) as usize;
                    }
                }
                Task::none()
            }
            DocumentSignal::AcceptCitationAutocomplete { .. } => {
                let idx = self.autocomplete.as_ref().map_or(0, |a| a.selected);
                self.accept_autocomplete(idx)
            }
            DocumentSignal::DocumentMutated {
                doc_id,
                word_count,
                block_count,
                citation_touched,
                ..
            } => self.handle_document_mutated(
                DocId(doc_id),
                word_count,
                block_count,
                citation_touched,
            ),
            DocumentSignal::AppCommand { pane_id, command } => {
                self.handle_app_command(PaneId(pane_id), command)
            }
        }
    }

    fn handle_citation_hover_changed(
        &mut self,
        pane_id: PaneId,
        hovered: Option<crate::render_list::VisibleCitationRect>,
    ) -> Task<Message> {
        let can_show_hover = !self.chrome.settings_open()
            && self.editing_citation.is_none()
            && self.kill_ring_picker.is_none()
            && self.block_drag.is_none()
            && self.insert_picker.is_none()
            && self.block_menu.is_none()
            && self.context_menu.is_none();
        if !can_show_hover {
            self.hovered_citation = None;
            return Task::none();
        }
        self.hovered_citation = hovered.map(|rect| (pane_id, rect));
        if let Some((_, ref cit)) = self.hovered_citation {
            let snap = self.search_index.load();
            let domains: Vec<String> = cit
                .keys
                .iter()
                .filter_map(|k| snap.get_by_key(k).map(BookmarkCitation::domain))
                .collect();
            return self.queue_missing_favicons(domains);
        }
        Task::none()
    }

    fn handle_block_selection_menu_requested(
        &mut self,
        pid: PaneId,
        anchor_block: usize,
    ) -> Task<Message> {
        let pane_changed = self.workspace.focused_pane != pid;
        self.workspace.focused_pane = pid;
        self.insert_picker = None;
        self.context_menu = None;
        self.autocomplete = None;
        if pane_changed {
            self.sync_active_document_views();
        }
        let anchor_rect = self
            .workspace
            .active_tab_of(pid)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .and_then(|arc| arc.lock().ok())
            .and_then(|t| {
                t.visible_blocks
                    .iter()
                    .copied()
                    .find(|br| br.block_idx == anchor_block)
                    .or_else(|| {
                        t.visible_blocks
                            .iter()
                            .copied()
                            .find(|br| t.selected_blocks.contains(&br.block_idx))
                    })
            });
        if let Some(br) = anchor_rect {
            self.hovered_block = Some((pid, br));
        }
        let (x, y) = anchor_rect
            .map(|br| ((br.x - 4.0).max(44.0), br.grip_y.max(16.0)))
            .unwrap_or((120.0, 120.0));
        self.block_menu = Some(BlockMenuState {
            pane_id: pid,
            block_idx: anchor_block,
            x,
            y,
        });
        Task::none()
    }

    fn handle_context_menu_requested(
        &mut self,
        pid: PaneId,
        local_pos: (f32, f32),
        has_selection: bool,
        click_pos: DocPos,
    ) -> Task<Message> {
        let pane_changed = self.workspace.focused_pane != pid;
        self.workspace.focused_pane = pid;
        self.insert_picker = None;
        self.block_menu = None;
        self.autocomplete = None;
        if pane_changed {
            self.sync_active_document_views();
        }
        let spell_hit = self.lookup_context_spell_hit(pid, click_pos);
        self.context_menu = Some(ContextMenuState {
            pane_id: pid,
            x: local_pos.0,
            y: local_pos.1,
            has_selection,
            spell_hit,
        });
        Task::none()
    }

    fn handle_document_mutated(
        &mut self,
        id: DocId,
        word_count: usize,
        block_count: usize,
        citation_touched: bool,
    ) -> Task<Message> {
        let delta_words = self
            .documents
            .get(&id)
            .map_or(0, |open| word_count.saturating_sub(open.word_count));
        if let Some(open) = self.documents.get_mut(&id) {
            open.word_count = word_count;
            open.paragraph_count = block_count;
            open.dirty = true;
            if let Ok(buf) = open.doc.lock()
                && let Some((_, hb)) = self.hovered_block
                && hb.block_idx >= buf.block_count()
            {
                self.hovered_block = None;
            }
        }
        self.record_typed_words(delta_words as u64);
        self.workspace.update_doc_meta(id, None, true);
        if self.active_doc_id() == Some(id) {
            if self.is_left_drawer_open(LeftDrawer::Search) || !self.search.query.is_empty() {
                self.recompute_active_search();
            }
            if self.chrome.outline_open {
                self.refresh_active_outline();
            }
        }
        if citation_touched {
            self.refresh_document_citations(id, false)
        } else {
            Task::none()
        }
    }

    fn handle_app_command(&mut self, pid: PaneId, command: EditorCommand) -> Task<Message> {
        match command {
            EditorCommand::SaveFile => self.save_active_document(false),
            EditorCommand::SaveFileAs => self.save_active_document(true),
            EditorCommand::OpenFile => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("Folio & Markdown", &["folio", "md", "markdown", "txt"])
                    .pick_file()
                {
                    return self.open_path_in_pane(pid, path);
                }
            }
            EditorCommand::NewTab => return self.update(Message::NewTabInPane(pid)),
            EditorCommand::SplitPaneBelow => {
                self.split_pane_sharing_active_doc(pid, SplitAxis::Horizontal);
            }
            EditorCommand::SplitPaneRight => {
                self.split_pane_sharing_active_doc(pid, SplitAxis::Vertical);
            }
            EditorCommand::ClosePane => {
                if self.workspace.close_pane(pid) {
                    self.prune_orphaned_tab_models();
                    self.on_active_document_changed();
                }
            }
            EditorCommand::KeepOnlyPane => {
                self.workspace.keep_only_pane(pid);
                self.prune_orphaned_tab_models();
                self.on_active_document_changed();
            }
            EditorCommand::FocusNextPane => {
                let prev = self.workspace.focused_pane;
                let next = self.workspace.focus_next_pane();
                if next != prev {
                    self.on_active_document_changed();
                } else {
                    self.sync_active_inline_labels();
                }
            }
            EditorCommand::NextTab => {
                if self.workspace.cycle_next_tab(pid) {
                    self.on_active_document_changed();
                } else {
                    self.sync_active_inline_labels();
                }
            }
            EditorCommand::CloseTab => {
                if let Some(tabs) = self.workspace.tabs_of(pid)
                    && !tabs.is_empty()
                    && let Some(active) = self.workspace.active_tab_of(pid).cloned()
                    && let Some(idx) = tabs.iter().position(|t| t.tab_id == active.tab_id)
                {
                    return self.update(Message::CloseTab(pid, idx));
                }
            }
            EditorCommand::ToggleCitationsDrawer => {
                return self.update(Message::ToggleDrawer(RightDrawer::DocumentCitations));
            }
            EditorCommand::ToggleBookmarksDrawer => {
                return self.update(Message::ToggleDrawer(RightDrawer::AllBookmarks));
            }
            EditorCommand::ToggleOutlineDrawer => return self.update(Message::ToggleOutline),
            EditorCommand::ToggleFocusDimming => return self.update(Message::CycleFocusDimming),
            EditorCommand::ToggleTypewriterScroll => return self.update(Message::ToggleTypewriter),
            EditorCommand::BrowseKillRing => {
                self.kill_ring_picker = Some(KillRingPickerState {
                    pane_id: pid,
                    query: String::new(),
                });
                return self.focus_chrome_input("kill-ring-search");
            }
            EditorCommand::OpenFindPanel => {
                return self.update(Message::OpenSearchPanel { replace: false });
            }
            EditorCommand::OpenReplacePanel => {
                return self.update(Message::OpenSearchPanel { replace: true });
            }
            _ => {}
        }
        Task::none()
    }

    pub(super) fn create_untitled_document(&mut self) -> DocId {
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;
        let title = format!("Untitled-{}.folio", id.0);
        let buf = DocumentBuffer::from_markdown("# Untitled\n\n");
        let words = buf.total_words();
        let paragraphs = buf.non_empty_block_count();
        let headings = if buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
            extract_headings(&buf)
        } else {
            Vec::new()
        };
        let outline_version = buf.version();
        self.documents.insert(
            id,
            OpenDocument {
                id,
                path: None,
                title,
                doc: Arc::new(Mutex::new(buf)),
                dirty: false,
                word_count: words,
                paragraph_count: paragraphs,
                citations: Vec::new(),
                formatted: FormattedDocumentCitations::default(),
                headings,
                outline_version,
                collapsed_headings: Arc::new(std::collections::BTreeSet::new()),
                citation_job_seq: 0,
                citation_style: self.citation_style,
                placement: self.placement,
                has_custom_citation_settings: false,
            },
        );
        id
    }

    pub(super) fn open_path_in_pane(&mut self, pane_id: PaneId, path: PathBuf) -> Task<Message> {
        let Ok(contents) = fs::read_to_string(&path) else {
            self.status_toast = format!("Could not read {}", path.display());
            return Task::none();
        };
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let id = DocId(self.next_doc_id);
        self.next_doc_id += 1;

        let buf = load_document_from_text(Some(&path), &contents);
        let words = buf.total_words();
        let paragraphs = buf.non_empty_block_count();
        let headings = if buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
            extract_headings(&buf)
        } else {
            Vec::new()
        };
        let outline_version = buf.version();
        let cites = extract_document_citations(&buf);
        self.submit_convergence_snapshot(buf.snapshot(), ConvergenceScope::OnlyUnmeasured);
        let arc = Arc::new(Mutex::new(buf));

        let has_custom_citation_settings = self.document_citations.contains_key(&path);
        let cite_cfg =
            self.document_citations
                .get(&path)
                .copied()
                .unwrap_or(DocumentCitationSettings {
                    citation_style: self.citation_style,
                    placement: self.placement,
                });

        self.documents.insert(
            id,
            OpenDocument {
                id,
                path: Some(path.clone()),
                title: title.clone(),
                doc: Arc::clone(&arc),
                dirty: false,
                word_count: words,
                paragraph_count: paragraphs,
                citations: cites,
                formatted: FormattedDocumentCitations::default(),
                headings,
                outline_version,
                collapsed_headings: Arc::new(std::collections::BTreeSet::new()),
                citation_job_seq: 0,
                citation_style: cite_cfg.citation_style,
                placement: cite_cfg.placement,
                has_custom_citation_settings,
            },
        );

        if let Some(tab_id) = self.workspace.open_tab_in_pane(pane_id, id, &title) {
            self.tab_models.insert(
                tab_id,
                Arc::new(Mutex::new(LiveTabModel::new(id.0, arc, self.keymap_mode))),
            );
        }
        self.ensure_document_images_loaded(id);
        self.focused_spell_issue_idx = None;
        self.focused_spell_issue = None;
        self.resubmit_active_spell_job();
        if self.is_left_drawer_open(LeftDrawer::Search) || !self.search.query.is_empty() {
            self.recompute_active_search();
        }
        if self.chrome.outline_open {
            self.refresh_active_doc_map();
        }
        self.record_recent_file(path.clone());
        self.status_toast = format!("Opened {} ({words} words)", path.display());
        self.refresh_document_citations(id, true)
    }

    pub(super) fn on_left_drawer_activated(&mut self, drawer: LeftDrawer) -> Task<Message> {
        match drawer {
            LeftDrawer::Outline => {
                self.refresh_active_outline();
                self.refresh_active_doc_map();
                self.focus_editor()
            }
            LeftDrawer::Search => {
                self.refresh_search_on_drawer_activate();
                self.refresh_active_doc_map();
                self.focus_chrome_input("search-query-input")
            }
            LeftDrawer::Spelling => {
                self.resubmit_active_spell_job();
                self.refresh_active_doc_map();
                self.focus_editor()
            }
        }
    }

    pub(super) fn on_right_drawer_activated(&mut self, drawer: RightDrawer) -> Task<Message> {
        match drawer {
            RightDrawer::AllBookmarks => {
                let focus_task = self.focus_chrome_input("bookmarks-search");
                let fav_task = self.refresh_bookmarks_drawer_cache();
                Task::batch([focus_task, fav_task])
            }
            RightDrawer::DocumentCitations => self.focus_editor(),
        }
    }

    /// Refreshes the zero-copy SumTree-backed [`DocumentMapSource`] for the active document
    /// and active [`LeftDrawer`] mode in O(1) (Outline / Search) or O(misspelled issues) (Spelling).
    pub(super) fn refresh_active_doc_map(&mut self) {
        let Some((doc_id, doc_arc)) = self.active_doc_id().and_then(|id| {
            self.documents
                .get(&id)
                .map(|open| (id, Arc::clone(&open.doc)))
        }) else {
            self.doc_map_source = Arc::new(DocumentMapSource::empty());
            self.doc_map_key = None;
            return;
        };
        let Ok(buf) = doc_arc.lock() else {
            return;
        };
        let snapshot = buf.snapshot();
        let ver = buf.version();
        drop(buf);

        let mut aspects = std::collections::HashMap::with_capacity(self.image_cache.len());
        for (path, cached) in &self.image_cache {
            if cached.height > 0 {
                let ratio = ((u64::from(cached.width) * 100) / u64::from(cached.height))
                    .clamp(50, 300) as u16;
                aspects.insert(path.clone(), ratio);
            }
        }
        self.doc_map_match_revision = self.doc_map_match_revision.saturating_add(1);
        let rev = self.doc_map_match_revision;
        let matches = match self.chrome.left_drawer_tab {
            LeftDrawer::Outline => DocumentMapMatches {
                revision: 0,
                ..DocumentMapMatches::default()
            },
            LeftDrawer::Search => DocumentMapMatches::from_search(
                Arc::clone(&self.search.matches),
                Arc::clone(&self.search.block_runs),
                rev,
            ),
            LeftDrawer::Spelling => {
                if self.spellcheck_enabled {
                    let issues = self.services.spell_cache.doc_issues();
                    DocumentMapMatches::from_spell_issues(&issues, self.last_spell_revision.max(1))
                } else {
                    DocumentMapMatches::default()
                }
            }
        };
        self.doc_map_source = Arc::new(DocumentMapSource {
            snapshot,
            matches: Arc::new(matches),
            image_aspects: Arc::new(aspects),
            doc_id: doc_id.0,
            doc_version: ver,
        });
        self.doc_map_key = Some((doc_id, ver, self.chrome.left_drawer_tab));
    }

    /// Returns the active document's collapsed heading block IDs for [`UnifiedDocumentMap`].
    pub(super) fn active_collapsed_headings(&self) -> Arc<std::collections::BTreeSet<u64>> {
        self.active_document()
            .map(|d| Arc::clone(&d.collapsed_headings))
            .unwrap_or_default()
    }

    /// Computes the active pane's currently visible block index range for the document map's
    /// live viewport reading bracket.
    pub(super) fn active_viewport_blocks(&self) -> Option<std::ops::Range<usize>> {
        let tab_arc = self.active_tab_model()?;
        let tab = tab_arc.lock().ok()?;
        let doc_arc = Arc::clone(&tab.doc);
        let doc = doc_arc.lock().ok()?;
        let count = doc.block_count();
        if count == 0 {
            return None;
        }
        let top_pad = 48.0_f64;
        let vp_h = f64::from(tab.last_viewport_height.max(180.0));
        let doc_top = (tab.scroll_y - top_pad).max(0.0);
        let vis = doc.visible_blocks(doc_top, vp_h);
        if vis.is_empty() {
            let b = tab.session.cursor.block.min(count - 1);
            Some(b..(b + 1))
        } else {
            Some(vis)
        }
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
        let Some((doc_id, tab_arc)) = self.active_tab_entry_and_model(pane_id) else {
            return focus_task;
        };
        let mut mutated = false;
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(mut doc) = doc_arc.lock() {
                let before_ver = doc.version();
                let out = doc.move_block_range(range, target_gap, tab.session.cursor);
                if out.version != before_ver {
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.selected_blocks.clear();
                    tab.active_word_ghost = None;
                    mutated = true;
                }
            }
        }
        if !mutated {
            return focus_task;
        }
        self.mark_document_dirty(doc_id);
        self.refresh_active_outline();
        let cite_task = self.refresh_document_citations(doc_id, false);
        Task::batch([focus_task, cite_task])
    }

    /// Scrolls the active editor pane from a wheel event on the document map, then smoothly
    /// scrolls the document map container so the highlighted viewport bracket stays in view.
    pub(super) fn scroll_active_pane_from_map(
        &mut self,
        delta_y: f64,
        map_viewport_height: f32,
    ) -> Task<Message> {
        if map_viewport_height.is_finite() && map_viewport_height >= 60.0 {
            self.last_doc_map_viewport_height = Some(map_viewport_height);
        }
        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(doc) = doc_arc.lock() {
                let vh = tab.last_viewport_height.max(180.0);
                tab.apply_scroll_delta(&doc, delta_y, vh);
            }
        }
        self.ensure_visible_images_loaded();
        self.maybe_resubmit_convergence_for_viewport();
        self.scroll_doc_map_to_viewport(Some(map_viewport_height))
    }

    /// Scrolls the active left Document Map scrollable so the viewport reading bracket remains
    /// centered as the user scrolls through the manuscript.
    pub(super) fn scroll_doc_map_to_viewport(
        &self,
        map_viewport_height: Option<f32>,
    ) -> Task<Message> {
        if !self.chrome.outline_open {
            return Task::none();
        }
        let Some(vp_blocks) = self.active_viewport_blocks() else {
            return Task::none();
        };
        let collapsed = self.active_collapsed_headings();
        let Some((min_y, max_y, total_height)) = viewport_bracket_y_range_for_source(
            &self.doc_map_source,
            &collapsed,
            &vp_blocks,
            296.0,
        ) else {
            return Task::none();
        };
        let default_h = match self.chrome.left_drawer_tab {
            LeftDrawer::Outline => 560.0,
            LeftDrawer::Search | LeftDrawer::Spelling => 360.0,
        };
        let vis_h = map_viewport_height
            .or(self.last_doc_map_viewport_height)
            .unwrap_or(default_h)
            .max(120.0);
        let max_map_scroll = (total_height - vis_h).max(0.0);
        let target_map_y = ((min_y + max_y) * 0.5 - vis_h * 0.5).clamp(0.0, max_map_scroll);
        let scroll_id = match self.chrome.left_drawer_tab {
            LeftDrawer::Outline => "outline-map-scroll",
            LeftDrawer::Search => "search-minimap-scroll",
            LeftDrawer::Spelling => "spelling-minimap-scroll",
        };
        operation::scroll_to(
            Id::new(scroll_id),
            scrollable::AbsoluteOffset {
                x: Some(0.0),
                y: Some(target_map_y),
            },
        )
    }

    pub(super) fn split_pane_sharing_active_doc(&mut self, pane_id: PaneId, axis: SplitAxis) {
        let Some(active) = self.workspace.active_tab_of(pane_id).cloned() else {
            return;
        };
        let Some(open) = self.documents.get(&active.doc_id) else {
            return;
        };
        let doc_arc = Arc::clone(&open.doc);
        let title = open.title.clone();
        let dirty = open.dirty;
        if let Some((_new_pane, new_tab)) =
            self.workspace
                .split_pane(pane_id, axis, active.doc_id, title)
        {
            if dirty {
                self.workspace.update_doc_meta(active.doc_id, None, true);
            }
            self.tab_models.insert(
                new_tab,
                Arc::new(Mutex::new(LiveTabModel::new(
                    active.doc_id.0,
                    doc_arc,
                    self.keymap_mode,
                ))),
            );
        }
    }

    pub(super) fn save_active_document(&mut self, force_dialog: bool) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        self.ensure_citations_formatted_sync(doc_id);

        let target_path = {
            let Some(open) = self.documents.get(&doc_id) else {
                return;
            };
            if !force_dialog && let Some(ref p) = open.path {
                Some(p.clone())
            } else {
                let mut dialog = rfd::FileDialog::new()
                    .set_file_name(&open.title)
                    .add_filter("Folio Document", &["folio"])
                    .add_filter("Markdown", &["md"]);
                if let Some(parent) = open.path.as_ref().and_then(|p| p.parent()) {
                    dialog = dialog.set_directory(parent);
                }
                dialog.save_file()
            }
        };
        let Some(path) = target_path else {
            return;
        };
        let _ = self.write_document_to_path(doc_id, path);
    }

    pub(super) fn write_document_to_path(
        &mut self,
        doc_id: DocId,
        path: PathBuf,
    ) -> Result<(), String> {
        let is_md = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "txt"));
        let content = self
            .documents
            .get(&doc_id)
            .and_then(|open| {
                open.doc.lock().ok().map(|b| {
                    if is_md {
                        b.to_markdown()
                    } else {
                        b.to_folio_json().unwrap_or_else(|_| b.to_markdown())
                    }
                })
            })
            .unwrap_or_default();
        match fs::write(&path, content) {
            Ok(()) => {
                let new_title = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Document.folio")
                    .to_owned();
                let custom_cite_cfg = self.documents.get_mut(&doc_id).and_then(|open| {
                    open.path = Some(path.clone());
                    open.title = new_title.clone();
                    open.dirty = false;
                    open.has_custom_citation_settings
                        .then_some(DocumentCitationSettings {
                            citation_style: open.citation_style,
                            placement: open.placement,
                        })
                });
                if let Some(cfg) = custom_cite_cfg {
                    self.document_citations.insert(path.clone(), cfg);
                }
                self.workspace
                    .update_doc_meta(doc_id, Some(&new_title), false);
                self.record_recent_file(path.clone());
                self.status_toast = format!("Saved {}", path.display());
                Ok(())
            }
            Err(err) => {
                self.status_toast = format!("Save failed: {err}");
                Err(err.to_string())
            }
        }
    }

    pub(super) fn export_active(&mut self, fmt: ExportFormat) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        self.ensure_citations_formatted_sync(doc_id);
        let Some(doc) = self.documents.get(&doc_id) else {
            return;
        };
        let stem = doc
            .title
            .trim_end_matches(".folio")
            .trim_end_matches(".markdown")
            .trim_end_matches(".md");
        let default_name = format!("{stem}.{}", fmt.ext);
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(&default_name)
            .add_filter(fmt.label, &[fmt.ext])
            .save_file()
        else {
            return;
        };

        let doc_citations = self.active_document_citation_records();
        let output = match fmt.ext {
            "md" => {
                let Ok(buf) = doc.doc.lock() else {
                    return;
                };
                export_markdown(&buf, &doc.formatted)
            }
            "bib" => export_bibtex(&doc_citations),
            "json" => export_csl_json(&doc_citations),
            "yaml" => export_hayagriva_yaml(&doc_citations),
            "html" => {
                let Ok(buf) = doc.doc.lock() else {
                    return;
                };
                export_html(&buf, &doc.formatted, &doc.title)
            }
            _ => return,
        };

        match fs::write(&path, output) {
            Ok(()) => self.status_toast = format!("Exported {} to {}", fmt.label, path.display()),
            Err(e) => self.status_toast = format!("Export failed: {e}"),
        }
    }

    pub(super) fn mark_document_dirty(&mut self, doc_id: DocId) {
        let mut delta = 0usize;
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.dirty = true;
            if let Ok(buf) = open.doc.lock() {
                let new_words = buf.total_words();
                delta = new_words.saturating_sub(open.word_count);
                open.word_count = new_words;
                open.paragraph_count = buf.non_empty_block_count();
            }
        }
        self.record_typed_words(delta as u64);
        self.workspace.update_doc_meta(doc_id, None, true);
        if self.active_doc_id() == Some(doc_id) {
            self.resubmit_active_spell_job();
            if self.is_left_drawer_open(LeftDrawer::Search) || !self.search.query.is_empty() {
                self.recompute_active_search();
            }
            if self.chrome.outline_open {
                self.refresh_active_outline();
            }
        }
    }

    pub(super) fn record_typed_words(&mut self, delta: u64) {
        if delta == 0 {
            return;
        }
        self.words_typed_today = self.words_typed_today.saturating_add(delta);
        let _ = self.store_writer.send(StoreWriteOp::AddWords(delta));
    }

    pub(super) fn submit_convergence_snapshot(
        &self,
        snapshot: folio_core::DocumentSnapshot,
        scope: ConvergenceScope,
    ) {
        let (pane_w, viewport_center) = self
            .active_tab_model()
            .and_then(|t| {
                t.try_lock().ok().map(|m| {
                    let w = if m.last_viewport_width > 240.0 {
                        m.last_viewport_width
                    } else {
                        1280.0
                    };
                    let vp_h = f64::from(m.last_viewport_height.max(180.0));
                    let doc_top = (m.scroll_y - 48.0).max(0.0);
                    let vis = snapshot.visible_blocks(doc_top, vp_h);
                    let center = if vis.is_empty() {
                        m.session
                            .cursor
                            .block
                            .min(snapshot.block_count().saturating_sub(1))
                    } else {
                        vis.start + vis.len() / 2
                    };
                    (w, center)
                })
            })
            .unwrap_or((1280.0, 0));
        let active_doc_id = self.active_doc_id().map_or(0, |d| d.0);
        self.height_worker.submit_job(ConvergenceJob {
            snapshot,
            config: clamped_frame_typography(&self.typo, pane_w),
            citation_labels: self.services.citation_labels_for_doc(active_doc_id),
            labels_epoch: self.services.labels_epoch.load(Ordering::Relaxed),
            scope,
            viewport_center,
        });
    }

    /// Re-centers bounded height convergence when the user scrolls or jumps into an unmeasured
    /// region of a large manuscript (`block_count > DEFAULT_SHAPED_LIMIT`).
    pub(super) fn maybe_resubmit_convergence_for_viewport(&self) {
        let Some(vp) = self.active_viewport_blocks() else {
            return;
        };
        let center = vp.start + vp.len() / 2;
        if center.abs_diff(self.height_worker.last_viewport_center())
            < CONVERGENCE_LARGE_DOC_RADIUS / 2
        {
            return;
        }
        let Some(open) = self.active_document() else {
            return;
        };
        let Ok(buf) = open.doc.lock() else {
            return;
        };
        if buf.block_count() <= DEFAULT_SHAPED_LIMIT {
            return;
        }
        let has_unmeasured = buf
            .next_unmeasured_from(vp.start)
            .is_some_and(|idx| idx < vp.end);
        if has_unmeasured {
            let snap = buf.snapshot();
            drop(buf);
            self.submit_convergence_snapshot(snap, ConvergenceScope::OnlyUnmeasured);
        }
    }

    pub(super) fn resubmit_active_convergence(&self) {
        let snap = self
            .active_document()
            .and_then(|open| open.doc.lock().ok().map(|buf| buf.snapshot()));
        if let Some(snap) = snap {
            self.submit_convergence_snapshot(snap, ConvergenceScope::AllBlocks);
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

    pub(super) fn active_tab_model(&self) -> Option<Arc<Mutex<LiveTabModel>>> {
        let tab = self.workspace.active_tab_of(self.workspace.focused_pane)?;
        self.tab_models.get(&tab.tab_id).cloned()
    }

    pub(super) fn active_document_citation_records(&self) -> Vec<BookmarkCitation> {
        let Some(doc) = self.active_document() else {
            return Vec::new();
        };
        let snap = self.search_index.load();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for occ in &doc.citations {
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
}
