//! Search & Replace panel state backed by the off-UI-thread parallel `SearchWorker`,
//! generation-keyed `SharedSearchCache`, compact 12-byte `SearchMatchSpan` lists,
//! Emacs smart-case regex matching, lazy focused-match preview resolution,
//! cancellable async `Replace All`, and per-document ignored-match management.

use super::{FolioApp, LeftDrawer, Message};
use crate::render_list::SearchHighlightOverlay;
use crate::search_worker::{
    BlockMatchRun, ReplaceAllItem, ReplaceAllRequest, SYNC_SEARCH_BLOCK_THRESHOLD, SearchRequest,
};
use crate::workspace::DocId;
use folio_core::{
    BlockKindMask, CompiledSearchPattern, DocPos, DocumentBuffer, EditOrigin, SearchIgnoreSet,
    SearchIgnoreStore, SearchMatch, SearchMatchSpan, SearchQuery, apply_precomputed_replacements,
    replace_search_match,
};
use iced::Task;
use std::sync::Arc;

/// Whether the Search inspector drawer shows Find-only controls or Find & Replace controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchPanelMode {
    #[default]
    Find,
    Replace,
}

/// UI and compact document-match state for the left Search & Replace drawer.
#[derive(Debug, Clone)]
pub struct SearchPanelState {
    pub query: String,
    pub replacement: String,
    pub mode: SearchPanelMode,
    pub regex_mode: bool,
    pub exact_case: bool,
    pub block_kind_mask: BlockKindMask,
    pub scanning: bool,
    pub query_epoch: u64,
    pub replacement_epoch: u64,
    pub doc_version: u64,
    pub matches: Arc<Vec<SearchMatchSpan>>,
    pub block_runs: Arc<Vec<BlockMatchRun>>,
    pub focused_idx: Option<usize>,
    pub focused_match_cache: Option<SearchMatch>,
    /// Editable per-instance replacement preview synchronized to the focused match and freely
    /// editable by the user before accepting `Replace`.
    pub preview_override: String,
    pub error: Option<String>,
    pub replace_all_in_flight: Option<u64>,
    pub ignores: Arc<SearchIgnoreStore>,
}

impl Default for SearchPanelState {
    fn default() -> Self {
        Self::with_ignore_store(Arc::new(SearchIgnoreStore::new()))
    }
}

impl SearchPanelState {
    pub fn with_ignore_store(ignores: Arc<SearchIgnoreStore>) -> Self {
        Self {
            query: String::new(),
            replacement: String::new(),
            mode: SearchPanelMode::Find,
            regex_mode: true,
            exact_case: false,
            block_kind_mask: BlockKindMask::ALL,
            scanning: false,
            query_epoch: 1,
            replacement_epoch: 1,
            doc_version: 0,
            matches: Arc::new(Vec::new()),
            block_runs: Arc::new(Vec::new()),
            focused_idx: None,
            focused_match_cache: None,
            preview_override: String::new(),
            error: None,
            replace_all_in_flight: None,
            ignores,
        }
    }

    pub fn search_query(&self) -> SearchQuery {
        SearchQuery {
            pattern: self.query.clone(),
            replacement: self.replacement.clone(),
            regex_mode: self.regex_mode,
            exact_case: self.exact_case,
            block_kind_mask: self.block_kind_mask,
        }
    }

    pub fn focused_match(&self) -> Option<&SearchMatch> {
        self.focused_match_cache.as_ref()
    }

    /// Materializes a full `SearchMatch` (matched text + case-adapted replacement) for `idx`
    /// in O(single block) time from the compact `SearchMatchSpan` array.
    pub fn resolve_match_at(&self, doc: &DocumentBuffer, idx: usize) -> Option<SearchMatch> {
        let span = *self.matches.get(idx)?;
        let block_idx = span.block_idx as usize;
        if block_idx >= doc.block_count() {
            return None;
        }
        let pattern = CompiledSearchPattern::compile(&self.search_query()).ok()??;
        pattern.resolve_focused_match(doc.block(block_idx), block_idx, span, &self.replacement)
    }

    pub fn ignored_count_for(&self, doc_id: Option<DocId>) -> usize {
        let Some(id) = doc_id else {
            return 0;
        };
        if self.query.is_empty() {
            return 0;
        }
        let key = self.search_query().key();
        self.ignores.count_for(id.0, &key)
    }
}

impl FolioApp {
    pub(super) fn update_search(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenSearchPanel { replace } => self.open_search_panel(replace),
            Message::SetSearchMode(mode) => self.set_search_mode(mode),
            Message::SearchQueryChanged(q) => {
                self.search.query = q;
                self.search.query_epoch = self.search.query_epoch.saturating_add(1);
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::SearchReplacementChanged(r) => {
                self.search.replacement = r;
                self.search.replacement_epoch = self.search.replacement_epoch.saturating_add(1);
                self.recompute_active_search();
                Task::none()
            }
            Message::SearchPreviewOverrideChanged(text) => {
                self.search.preview_override = text;
                Task::none()
            }
            Message::ResetSearchPreviewOverride => {
                if let Some(m) = self.search.focused_match() {
                    self.search.preview_override = m.expanded_replacement.clone();
                }
                Task::none()
            }
            Message::ToggleSearchRegex => {
                self.search.regex_mode = !self.search.regex_mode;
                self.search.query_epoch = self.search.query_epoch.saturating_add(1);
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::ToggleSearchExactCase => {
                self.search.exact_case = !self.search.exact_case;
                self.search.query_epoch = self.search.query_epoch.saturating_add(1);
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::SetSearchBlockScope(mask) => {
                if self.search.block_kind_mask == mask {
                    return Task::none();
                }
                self.search.block_kind_mask = mask;
                self.search.query_epoch = self.search.query_epoch.saturating_add(1);
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::StepSearchMatch { forward } => self.step_search_match(forward),
            Message::FocusSearchMatchAt(idx) => self.focus_search_match(idx),
            Message::ReplaceFocusedSearchMatch => self.replace_focused_search_match(),
            Message::ReplaceAllSearchMatches => self.replace_all_search_matches(),
            Message::CancelReplaceAll => self.cancel_replace_all_job(),
            Message::IgnoreFocusedSearchMatch => self.ignore_focused_search_match(),
            Message::ClearIgnoredSearchMatches => self.clear_ignored_search_matches(),
            _ => Task::none(),
        }
    }

    fn set_search_mode(&mut self, mode: SearchPanelMode) -> Task<Message> {
        let saved_preview = self.search.preview_override.clone();
        self.search.mode = mode;
        if mode == SearchPanelMode::Find {
            self.services.search_worker.cancel_replace_all();
            self.search.replace_all_in_flight = None;
        }
        self.recompute_active_search_inner(false);
        if mode == SearchPanelMode::Find || self.search.focused_match().is_none() {
            self.search.preview_override = saved_preview;
        }
        Task::none()
    }

    fn open_search_panel(&mut self, replace: bool) -> Task<Message> {
        self.dismiss_all_modals_and_popups();

        if let Some(seed) = self.active_selection_search_seed() {
            let next_query = if self.search.regex_mode {
                folio_core::escape_regex_literal(&seed)
            } else {
                seed
            };
            if next_query != self.search.query {
                self.search.query = next_query;
                self.search.query_epoch = self.search.query_epoch.saturating_add(1);
                self.search.focused_idx = Some(0);
            }
        }

        self.search.mode = if replace {
            SearchPanelMode::Replace
        } else {
            SearchPanelMode::Find
        };
        if !replace {
            self.services.search_worker.cancel_replace_all();
            self.search.replace_all_in_flight = None;
        }
        self.settings.panels.outline_open = true;
        self.settings.left_drawer_tab = LeftDrawer::Search;
        let focus_task = self.focus_chrome_input_for_pointer("search-query-input");
        self.persist_settings();
        self.recompute_active_search();

        let scroll_task = self.scroll_to_focused_search_match();
        Task::batch([focus_task, scroll_task])
    }

    fn active_selection_search_seed(&self) -> Option<String> {
        let tab = self.active_tab_model()?;
        let sel = tab.session.selection()?;
        if sel.start.block != sel.end.block {
            return None;
        }
        let selected = tab.doc.read(|doc| doc.extract_range_text(sel));
        let char_count = selected.chars().count();
        (char_count > 0 && char_count <= 80 && !selected.contains('\n')).then_some(selected)
    }

    /// Submits the active search query to `SearchWorker` (Phase 1 viewport-first inline,
    /// Phase 2 parallel waves off-thread for large documents) and syncs UI state immediately.
    pub(super) fn recompute_active_search(&mut self) {
        self.recompute_active_search_inner(false);
    }

    /// Refreshes search when returning to the Search drawer, preserving any custom edited
    /// preview if the focused match itself has not changed.
    pub(super) fn refresh_search_on_drawer_activate(&mut self) {
        self.recompute_active_search_inner(true);
    }

    /// Resets a script-only block-kind filter back to `BlockKindMask::ALL` when the active
    /// document contains zero screenplay blocks so prose searches are never silently hidden.
    pub(super) fn reset_script_only_search_scope_if_prose(&mut self) -> bool {
        if !self.active_doc_has_script_blocks()
            && super::SearchScopeChoice::is_script_only_mask(self.search.block_kind_mask)
        {
            self.search.block_kind_mask = BlockKindMask::ALL;
            self.search.query_epoch = self.search.query_epoch.saturating_add(1);
            self.search.focused_idx = (!self.search.query.is_empty()).then_some(0);
            self.sync_search_worker_config();
            return true;
        }
        false
    }

    fn sync_search_worker_config(&self) {
        self.services.search_worker.set_active_config(
            self.search.search_query(),
            self.search.query_epoch,
            self.search.replacement_epoch,
            self.search.mode == SearchPanelMode::Replace,
        );
    }

    fn recompute_active_search_inner(&mut self, preserve_unchanged_preview: bool) {
        self.search.replace_all_in_flight = None;
        self.sync_search_worker_config();
        let Some(doc_id) = self.active_doc_id() else {
            self.services.search_worker.cancel_and_clear();
            self.clear_local_search_matches();
            self.sync_search_highlights();
            return;
        };
        let Some((snapshot, doc_version)) = self.active_doc_snapshot_and_version(doc_id) else {
            return;
        };

        let ignores = self.search.ignores.snapshot_for(doc_id.0);
        let req = SearchRequest {
            doc_id: doc_id.0,
            doc_version,
            query_epoch: self.search.query_epoch,
            replacement_epoch: self.search.replacement_epoch,
            snapshot,
            viewport_blocks: self.active_viewport_blocks().unwrap_or(0..32),
            query: self.search.search_query(),
            ignores,
            replace_mode: self.search.mode == SearchPanelMode::Replace,
        };
        self.services.search_worker.submit_search(req);
        self.pull_search_cache_snapshot(preserve_unchanged_preview);
    }

    fn active_doc_snapshot_and_version(
        &self,
        doc_id: DocId,
    ) -> Option<(folio_core::DocumentSnapshot, u64)> {
        let open = self.documents.get(&doc_id)?;
        let snapshot = open.doc.snapshot();
        let version = snapshot.version;
        Some((snapshot, version))
    }

    fn clear_local_search_matches(&mut self) {
        self.search.doc_version = 0;
        self.search.matches = Arc::new(Vec::new());
        self.search.block_runs = Arc::new(Vec::new());
        self.search.focused_idx = None;
        self.search.focused_match_cache = None;
        self.search.preview_override.clear();
        self.search.error = None;
        self.search.scanning = false;
    }

    /// Pulls the latest lock-free search results from `SharedSearchCache`, reconciles the focused
    /// match lazily in O(single block), updates O(1) highlights, and refreshes the Document Map.
    fn pull_search_cache_snapshot(&mut self, preserve_unchanged_preview: bool) {
        let prev_focused = preserve_unchanged_preview
            .then(|| self.search.focused_match_cache.clone())
            .flatten();
        let prev_override = self.search.preview_override.clone();

        let snap = self.services.search_cache.snapshot();
        let meta = snap.meta;
        let current_doc = self.active_doc_id().and_then(|id| {
            self.documents
                .get(&id)
                .map(|open| (id.0, open.doc.read(folio_core::DocumentBuffer::version)))
        });
        let snapshot_is_stale = !self.search.query.is_empty()
            && current_doc.is_some_and(|(doc_id, doc_ver)| {
                meta.doc_id != doc_id
                    || meta.doc_version != doc_ver
                    || meta.query_epoch != self.search.query_epoch
            });

        self.search.scanning = meta.scanning;
        self.search.doc_version = meta.doc_version;
        if let Some(ref msg) = snap.error {
            self.search.error = Some(msg.clone());
            self.search.matches = Arc::new(Vec::new());
            self.search.block_runs = Arc::new(Vec::new());
            self.search.focused_idx = None;
            self.search.focused_match_cache = None;
            self.search.preview_override.clear();
        } else {
            self.search.error = None;
            self.search.matches = Arc::clone(&snap.matches);
            self.search.block_runs = Arc::clone(&snap.block_runs);
            let next_focus = if meta.scanning || snapshot_is_stale {
                // Phase 1 viewport preview or a stale pre-edit snapshot holds matches from an
                // older document/query state; preserve the target match index until the matching
                // full-document sweep arrives.
                self.search.focused_idx
            } else if self.search.matches.is_empty() {
                None
            } else {
                Some(
                    self.search
                        .focused_idx
                        .map_or(0, |cur| cur.min(self.search.matches.len() - 1)),
                )
            };
            self.search.focused_idx = next_focus;
            let next_match = next_focus.and_then(|i| self.resolve_focused_match_in_active_doc(i));
            let keep_custom =
                preserve_unchanged_preview && next_match.is_some() && next_match == prev_focused;
            self.search.preview_override = if keep_custom {
                prev_override
            } else {
                next_match
                    .as_ref()
                    .map(|m| m.expanded_replacement.clone())
                    .unwrap_or_default()
            };
            self.search.focused_match_cache = next_match;
        }

        self.sync_search_highlights();
        if self.settings.panels.outline_open
            && matches!(
                self.settings.left_drawer_tab,
                LeftDrawer::Search | LeftDrawer::Outline
            )
        {
            self.refresh_active_doc_map();
        }
    }

    fn resolve_focused_match_in_active_doc(&self, idx: usize) -> Option<SearchMatch> {
        let doc_id = self.active_doc_id()?;
        let span = *self.search.matches.get(idx)?;
        let open = self.documents.get(&doc_id)?;
        open.doc.read(|buf| {
            let block_idx = span.block_idx as usize;
            if block_idx >= buf.block_count() {
                return None;
            }
            let block = buf.block(block_idx);
            let range = span.raw_range();
            let text = block.data.editable_text();
            let matched_text = text.get(range.clone())?.to_owned();

            let cached_repl =
                BlockMatchRun::find(&self.search.block_runs, block_idx).and_then(|run| {
                    let offset_in_block = idx.checked_sub(run.first_match as usize)?;
                    self.services.search_cache.cached_replacement(
                        block.generation,
                        self.search.query_epoch,
                        self.search.replacement_epoch,
                        offset_in_block,
                    )
                });
            let expanded_replacement = if let Some(repl) = cached_repl {
                repl
            } else {
                let pattern =
                    CompiledSearchPattern::compile(&self.search.search_query()).ok()??;
                pattern
                    .compute_block_replacements(
                        block,
                        &[(span.start, span.end)],
                        &self.search.replacement,
                    )
                    .into_iter()
                    .next()
                    .unwrap_or_default()
            };

            Some(SearchMatch {
                block_idx,
                block_id: block.id,
                raw_range: range,
                matched_text,
                expanded_replacement,
            })
        })
    }

    /// Synchronizes local UI search state immediately after a hub-broadcast document edit or
    /// active-tab switch (without preserving a stale manual preview override).
    pub(super) fn pull_search_cache_after_context_change(&mut self) {
        if self.active_doc_id().is_none() {
            self.services.search_worker.cancel_and_clear();
            self.clear_local_search_matches();
            self.sync_search_highlights();
            return;
        }
        if !self.search.query.is_empty() || self.is_left_drawer_open(LeftDrawer::Search) {
            self.pull_search_cache_snapshot(false);
        }
    }

    /// Applies streaming Phase 2 match counts from `SharedSearchCache` and commits any completed
    /// async parallel `Replace All` batch if `doc_version` still matches.
    pub(super) fn handle_search_worker_update(&mut self) -> Task<Message> {
        if let Some(batch) = self.services.search_cache.take_ready_replace_all() {
            return self.commit_ready_replace_all_batch(batch);
        }

        let meta = self.services.search_cache.snapshot().meta;
        let matches_active = self.active_doc_id().is_some_and(|id| id.0 == meta.doc_id)
            && meta.query_epoch == self.search.query_epoch;
        if matches_active {
            self.pull_search_cache_snapshot(true);
        }
        Task::none()
    }

    /// Publishes the active document's Search highlight spans to `SharedRenderServices` in O(1)
    /// when the Search drawer is visible, or clears highlights when another drawer is active.
    pub(super) fn sync_search_highlights(&self) {
        if !self.is_left_drawer_open(LeftDrawer::Search) || self.search.matches.is_empty() {
            self.services
                .search_highlights
                .store(Arc::new(SearchHighlightOverlay::default()));
            return;
        }
        let Some(doc_id) = self.active_doc_id() else {
            self.services
                .search_highlights
                .store(Arc::new(SearchHighlightOverlay::default()));
            return;
        };
        self.services
            .search_highlights
            .store(Arc::new(SearchHighlightOverlay {
                doc_id: doc_id.0,
                doc_version: self.search.doc_version,
                matches: Arc::clone(&self.search.matches),
                focused_idx: self.search.focused_idx,
            }));
    }

    fn step_search_match(&mut self, forward: bool) -> Task<Message> {
        if !self.is_left_drawer_open(LeftDrawer::Search) {
            if self.search.query.is_empty() {
                return self.open_search_panel(false);
            }
            self.settings.panels.outline_open = true;
            self.settings.left_drawer_tab = LeftDrawer::Search;
            self.persist_settings();
            self.recompute_active_search();
        }
        let total = self.search.matches.len();
        if total == 0 {
            self.search.focused_idx = None;
            self.search.focused_match_cache = None;
            self.sync_search_highlights();
            return Task::none();
        }
        let next_idx = match self.search.focused_idx {
            Some(cur) if cur < total => {
                if forward {
                    (cur + 1) % total
                } else if cur == 0 {
                    total - 1
                } else {
                    cur - 1
                }
            }
            _ => {
                if forward {
                    0
                } else {
                    total - 1
                }
            }
        };
        self.focus_search_match(next_idx)
    }

    fn focus_search_match(&mut self, idx: usize) -> Task<Message> {
        if self.search.matches.is_empty() {
            self.search.focused_idx = None;
            self.search.focused_match_cache = None;
            self.search.preview_override.clear();
            self.sync_search_highlights();
            return Task::none();
        }
        let clamped = idx.min(self.search.matches.len() - 1);
        self.search.focused_idx = Some(clamped);
        let resolved = self.resolve_focused_match_in_active_doc(clamped);
        self.search.preview_override = resolved
            .as_ref()
            .map(|m| m.expanded_replacement.clone())
            .unwrap_or_default();
        self.search.focused_match_cache = resolved;
        self.sync_search_highlights();
        self.scroll_to_focused_search_match()
    }

    fn scroll_to_focused_search_match(&mut self) -> Task<Message> {
        let Some(idx) = self.search.focused_idx else {
            return Task::none();
        };
        let Some(&span) = self.search.matches.get(idx) else {
            return Task::none();
        };
        let Some(tab_id) = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .map(|t| t.tab_id)
        else {
            return Task::none();
        };
        self.dismiss_pane_popups();
        let mut target_y = None;
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.read(|doc| {
                let target =
                    doc.clamp_pos(DocPos::new(span.block_idx as usize, span.start as usize));
                tab.session.cursor = target;
                tab.session.clear_selection();
                tab.session.reset_kill_yank_chain();
                tab.scroll_caret_into_view(doc);
                target_y = Some(tab.scroll_y);
            });
        }
        if let Some(y) = target_y {
            self.jump_active_pane_to_scroll(tab_id, y, false);
        }
        Task::none()
    }

    fn replace_focused_search_match(&mut self) -> Task<Message> {
        if self.search.mode != SearchPanelMode::Replace || self.search.matches.is_empty() {
            return Task::none();
        }
        let idx = self
            .search
            .focused_idx
            .filter(|&i| i < self.search.matches.len())
            .unwrap_or(0);
        let Some(target) = self
            .search
            .focused_match()
            .cloned()
            .or_else(|| self.resolve_focused_match_in_active_doc(idx))
        else {
            return Task::none();
        };
        let replacement_text = self.search.preview_override.clone();
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let replaced = self.apply_single_search_replace(doc_id, &target, &replacement_text);
        if !replaced {
            return Task::none();
        }

        self.search.focused_idx = Some(idx);
        self.recompute_active_search();
        let cite_task = self.finalize_search_mutation(doc_id, "Replaced 1 match".to_owned());
        let scroll_task = self.scroll_to_focused_search_match();
        Task::batch([cite_task, scroll_task])
    }

    fn apply_single_search_replace(
        &mut self,
        doc_id: DocId,
        target: &SearchMatch,
        replacement_text: &str,
    ) -> bool {
        let Some(tab) = self.active_tab_model_mut() else {
            return false;
        };
        let doc_handle = tab.doc.clone();
        let cursor_before = tab.session.cursor;
        let outcome_stats = doc_handle.edit(EditOrigin::User, |doc| {
            let mut scratch_ignores = SearchIgnoreSet::default();
            let outcome = replace_search_match(
                doc,
                target,
                replacement_text,
                &mut scratch_ignores,
                cursor_before,
            )?;
            tab.session.cursor = doc.clamp_pos(outcome.new_cursor);
            tab.session.clear_selection();
            tab.active_word_ghost = None;
            Some((doc.total_words(), doc.non_empty_block_count()))
        });
        let Some((words, paragraphs)) = outcome_stats else {
            return false;
        };
        let mut old_words = words;
        if let Some(open) = self.documents.get_mut(&doc_id) {
            old_words = open.word_count;
            open.word_count = words;
            open.paragraph_count = paragraphs;
        }
        self.record_session_word_delta(old_words, words);
        true
    }

    fn replace_all_search_matches(&mut self) -> Task<Message> {
        if self.search.mode != SearchPanelMode::Replace
            || (self.search.matches.is_empty() && !self.search.scanning)
        {
            return Task::none();
        }
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some((snapshot, doc_version)) = self.active_doc_snapshot_and_version(doc_id) else {
            return Task::none();
        };
        let block_count = snapshot.block_count();
        let req = ReplaceAllRequest {
            doc_id: doc_id.0,
            doc_version,
            query_epoch: self.search.query_epoch,
            replacement_epoch: self.search.replacement_epoch,
            snapshot,
            query: self.search.search_query(),
            ignores: self.search.ignores.snapshot_for(doc_id.0),
        };

        if block_count <= SYNC_SEARCH_BLOCK_THRESHOLD
            && self.search.matches.len() <= 1_024
            && !self.search.scanning
        {
            let Some(items) = self
                .services
                .search_worker
                .assemble_inline_replace_all(&req)
            else {
                return Task::none();
            };
            return self.commit_replace_all_items(doc_id, doc_version, &items);
        }

        if let Some(job_id) = self.services.search_worker.submit_replace_all(req) {
            self.search.replace_all_in_flight = Some(job_id);
            self.status_toast = "Preparing Replace All…".into();
        }
        Task::none()
    }

    pub(super) fn cancel_replace_all_internal(&mut self, toast: Option<&str>) {
        let was_active = self.search.replace_all_in_flight.take().is_some();
        self.services.search_worker.cancel_replace_all();
        if was_active && let Some(msg) = toast {
            self.status_toast = msg.to_owned();
        }
    }

    fn cancel_replace_all_job(&mut self) -> Task<Message> {
        self.cancel_replace_all_internal(Some("Replace All cancelled"));
        Task::none()
    }

    fn commit_ready_replace_all_batch(
        &mut self,
        batch: crate::search_worker::ReadyReplaceAllBatch,
    ) -> Task<Message> {
        let expected_job = self.search.replace_all_in_flight;
        self.search.replace_all_in_flight = None;
        if expected_job != Some(batch.job_id) {
            return Task::none();
        }
        let doc_id = DocId(batch.doc_id);
        if self.active_doc_id() != Some(doc_id) {
            self.status_toast = "Document changed; Replace All cancelled".into();
            return Task::none();
        }
        self.commit_replace_all_items(doc_id, batch.doc_version, &batch.items)
    }

    fn commit_replace_all_items(
        &mut self,
        doc_id: DocId,
        expected_version: u64,
        items: &[ReplaceAllItem],
    ) -> Task<Message> {
        let Some(replaced) =
            self.apply_batch_precomputed_replace(doc_id, expected_version, items)
        else {
            self.status_toast = "Document changed; Replace All cancelled".into();
            return Task::none();
        };
        if replaced == 0 {
            return Task::none();
        }

        self.search.focused_idx = None;
        self.recompute_active_search();
        let label = if replaced == 1 {
            "Replaced 1 match (Ctrl+Z to undo)".to_owned()
        } else {
            format!("Replaced {replaced} matches (Ctrl+Z to undo)")
        };
        self.finalize_search_mutation(doc_id, label)
    }

    fn apply_batch_precomputed_replace(
        &mut self,
        doc_id: DocId,
        expected_version: u64,
        items: &[ReplaceAllItem],
    ) -> Option<usize> {
        let Some(tab) = self.active_tab_model_mut() else {
            return Some(0);
        };
        let doc_handle = tab.doc.clone();
        let cursor_before = tab.session.cursor;
        let batch_result = doc_handle.edit(EditOrigin::User, |doc| {
            if doc.version() != expected_version {
                return None;
            }
            let mut scratch_ignores = SearchIgnoreSet::default();
            let (count, outcome) =
                apply_precomputed_replacements(doc, items, &mut scratch_ignores, cursor_before);
            if let Some(out) = outcome {
                tab.session.cursor = doc.clamp_pos(out.new_cursor);
                tab.session.clear_selection();
                tab.active_word_ghost = None;
            }
            Some((count, doc.total_words(), doc.non_empty_block_count()))
        });
        let (count, words, paragraphs) = batch_result?;
        if count > 0 {
            let mut old_words = words;
            if let Some(open) = self.documents.get_mut(&doc_id) {
                old_words = open.word_count;
                open.word_count = words;
                open.paragraph_count = paragraphs;
            }
            self.record_session_word_delta(old_words, words);
        }
        Some(count)
    }

    fn finalize_search_mutation(&mut self, doc_id: DocId, toast: String) -> Task<Message> {
        for tab in self.tab_models.values_mut() {
            if tab.doc_id == doc_id.0 {
                tab.session.reset_kill_yank_chain();
            }
        }
        self.mark_document_dirty(doc_id);
        self.status_toast = toast;
        Task::none()
    }

    fn ignore_focused_search_match(&mut self) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        if self.search.matches.is_empty() {
            return Task::none();
        }
        let idx = self
            .search
            .focused_idx
            .filter(|&i| i < self.search.matches.len())
            .unwrap_or(0);
        let Some(m) = self
            .search
            .focused_match()
            .cloned()
            .or_else(|| self.resolve_focused_match_in_active_doc(idx))
        else {
            return Task::none();
        };
        let key = self.search.search_query().key();
        self.search.ignores.ignore_match(doc_id.0, key, &m);
        self.search.query_epoch = self.search.query_epoch.saturating_add(1);
        self.search.focused_idx = Some(idx);
        self.recompute_active_search();
        self.status_toast = "Ignored match for this query".into();
        self.scroll_to_focused_search_match()
    }

    fn clear_ignored_search_matches(&mut self) -> Task<Message> {
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let key = self.search.search_query().key();
        self.search.ignores.clear_for(doc_id.0, &key);
        self.search.query_epoch = self.search.query_epoch.saturating_add(1);
        self.recompute_active_search();
        self.status_toast = "Cleared ignored matches for this query".into();
        self.scroll_to_focused_search_match()
    }
}
