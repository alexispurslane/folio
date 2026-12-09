//! Search & Replace panel state, Emacs smart-case regex matching, editable replacement preview,
//! atomic Replace All, and per-document ignored-match management.

use super::{ActiveChromeOverlay, FileMenuSubmenu, FolioApp, LeftDrawer, Message};
use crate::doc_map::focused_document_map_y;
use crate::match_review::{MatchAnchor, MatchMinimapData, build_match_minimap_from_doc};
use crate::render_list::{SearchHighlightOverlay, SearchHighlightSpan};
use crate::workspace::DocId;
use folio_core::{
    DocPos, SearchIgnoreSet, SearchMatch, SearchQuery, find_document_matches,
    replace_all_search_matches, replace_search_match,
};
use iced::Task;
use iced::widget::{Id, operation};
use std::collections::HashMap;
use std::sync::Arc;

/// Whether the Search inspector drawer shows Find-only controls or Find & Replace controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchPanelMode {
    #[default]
    Find,
    Replace,
}

/// UI and document-match state for the right Inspector Search & Replace tab.
#[derive(Debug, Clone)]
pub struct SearchPanelState {
    pub query: String,
    pub replacement: String,
    pub mode: SearchPanelMode,
    pub regex_mode: bool,
    pub exact_case: bool,
    pub matches: Vec<SearchMatch>,
    pub focused_idx: Option<usize>,
    /// Editable per-instance replacement preview synchronized to the focused match and freely
    /// editable by the user before accepting `Replace`.
    pub preview_override: String,
    pub error: Option<String>,
    pub minimap_data: Arc<MatchMinimapData>,
    pub ignores_by_doc: HashMap<DocId, SearchIgnoreSet>,
}

impl Default for SearchPanelState {
    fn default() -> Self {
        Self {
            query: String::new(),
            replacement: String::new(),
            mode: SearchPanelMode::Find,
            regex_mode: true,
            exact_case: false,
            matches: Vec::new(),
            focused_idx: None,
            preview_override: String::new(),
            error: None,
            minimap_data: Arc::new(MatchMinimapData::default()),
            ignores_by_doc: HashMap::new(),
        }
    }
}

impl SearchPanelState {
    pub fn search_query(&self) -> SearchQuery {
        SearchQuery {
            pattern: self.query.clone(),
            replacement: self.replacement.clone(),
            regex_mode: self.regex_mode,
            exact_case: self.exact_case,
        }
    }

    pub fn focused_match(&self) -> Option<&SearchMatch> {
        let idx = self.focused_idx?;
        self.matches.get(idx)
    }

    pub fn ignored_count_for(&self, doc_id: Option<DocId>) -> usize {
        let Some(id) = doc_id else {
            return 0;
        };
        if self.query.is_empty() {
            return 0;
        }
        let key = self.search_query().key();
        self.ignores_by_doc
            .get(&id)
            .map_or(0, |set| set.count_for(&key))
    }
}

impl FolioApp {
    pub(super) fn update_search(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenSearchPanel { replace } => self.open_search_panel(replace),
            Message::SetSearchMode(mode) => {
                self.search.mode = mode;
                if mode == SearchPanelMode::Replace
                    && let Some(m) = self.search.focused_match()
                {
                    self.search.preview_override = m.expanded_replacement.clone();
                }
                Task::none()
            }
            Message::SearchQueryChanged(q) => {
                self.search.query = q;
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::SearchReplacementChanged(r) => {
                self.search.replacement = r;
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
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::ToggleSearchExactCase => {
                self.search.exact_case = !self.search.exact_case;
                self.search.focused_idx = Some(0);
                self.recompute_active_search();
                self.scroll_to_focused_search_match()
            }
            Message::StepSearchMatch { forward } => self.step_search_match(forward),
            Message::FocusSearchMatchAt(idx) => self.focus_search_match(idx),
            Message::ReplaceFocusedSearchMatch => self.replace_focused_search_match(),
            Message::ReplaceAllSearchMatches => self.replace_all_search_matches(),
            Message::IgnoreFocusedSearchMatch => self.ignore_focused_search_match(),
            Message::ClearIgnoredSearchMatches => self.clear_ignored_search_matches(),
            _ => Task::none(),
        }
    }

    fn open_search_panel(&mut self, replace: bool) -> Task<Message> {
        self.chrome.active_overlay = ActiveChromeOverlay::None;
        self.chrome.file_menu_sub = FileMenuSubmenu::None;
        self.dismiss_pane_popups();

        if let Some(seed) = self.active_selection_search_seed() {
            self.search.query = if self.search.regex_mode {
                folio_core::escape_regex_literal(&seed)
            } else {
                seed
            };
        }

        self.search.mode = if replace {
            SearchPanelMode::Replace
        } else {
            SearchPanelMode::Find
        };
        self.chrome.outline_open = true;
        self.chrome.left_drawer_tab = LeftDrawer::Search;
        self.input.editor_has_focus = false;
        self.persist_settings();
        self.recompute_active_search();

        let scroll_task = self.scroll_to_focused_search_match();
        Task::batch([operation::focus(Id::new("search-query-input")), scroll_task])
    }

    fn active_selection_search_seed(&self) -> Option<String> {
        let tab_arc = self.active_tab_model()?;
        let tab = tab_arc.lock().ok()?;
        let sel = tab.session.selection()?;
        if sel.start.block != sel.end.block {
            return None;
        }
        let doc = tab.doc.lock().ok()?;
        let selected = doc.extract_range_text(sel);
        let char_count = selected.chars().count();
        (char_count > 0 && char_count <= 80 && !selected.contains('\n')).then_some(selected)
    }

    /// Re-runs the active search query against the active document and refreshes both the
    /// Recomputes all matches for the active document and synchronizes both the
    /// zoomed-out match minimap and wgpu highlight overlay.
    pub(super) fn recompute_active_search(&mut self) {
        self.recompute_active_search_inner(false);
    }

    /// Recomputes matches and minimap when returning to the Search tab, preserving
    /// any custom edited preview if the focused match itself has not changed.
    pub(super) fn refresh_search_on_drawer_activate(&mut self) {
        self.recompute_active_search_inner(true);
    }

    fn recompute_active_search_inner(&mut self, preserve_unchanged_preview: bool) {
        let prev_focused = preserve_unchanged_preview
            .then(|| self.search.focused_match().cloned())
            .flatten();
        let prev_override = self.search.preview_override.clone();

        let Some(doc_id) = self.active_doc_id() else {
            self.search.matches.clear();
            self.search.focused_idx = None;
            self.search.preview_override.clear();
            self.search.error = None;
            self.search.minimap_data = Arc::new(MatchMinimapData::default());
            self.sync_search_highlights();
            return;
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let Ok(buf) = open.doc.lock() else {
            return;
        };
        let query = self.search.search_query();
        let empty_ignores = SearchIgnoreSet::default();
        let ignores = self
            .search
            .ignores_by_doc
            .get(&doc_id)
            .unwrap_or(&empty_ignores);

        match find_document_matches(&buf, &query, ignores) {
            Ok(found) => {
                let anchors: Vec<MatchAnchor> = found
                    .iter()
                    .map(|m| MatchAnchor {
                        block_idx: m.block_idx,
                        raw_range: m.raw_range.clone(),
                    })
                    .collect();
                self.search.error = None;
                self.search.minimap_data = Arc::new(build_match_minimap_from_doc(&buf, &anchors));
                let next_focus = if found.is_empty() {
                    None
                } else {
                    Some(
                        self.search
                            .focused_idx
                            .map_or(0, |cur| cur.min(found.len() - 1)),
                    )
                };
                self.search.focused_idx = next_focus;
                let next_match = next_focus.and_then(|i| found.get(i));
                let keep_custom = preserve_unchanged_preview
                    && next_match.is_some()
                    && next_match == prev_focused.as_ref();
                self.search.preview_override = if keep_custom {
                    prev_override
                } else {
                    next_match
                        .map(|m| m.expanded_replacement.clone())
                        .unwrap_or_default()
                };
                self.search.matches = found;
            }
            Err(err) => {
                self.search.error = Some(err);
                self.search.matches.clear();
                self.search.focused_idx = None;
                self.search.preview_override.clear();
                self.search.minimap_data = Arc::new(build_match_minimap_from_doc(&buf, &[]));
            }
        }
        drop(buf);
        self.sync_search_highlights();
        if self.chrome.outline_open && self.chrome.left_drawer_tab == LeftDrawer::Search {
            self.refresh_active_doc_map();
        }
    }

    /// Publishes the active document's Search highlight spans to `SharedRenderServices` when the
    /// Search drawer is visible, or clears highlights when another drawer is active.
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
        let focused = self.search.focused_idx;
        let spans = self
            .search
            .matches
            .iter()
            .enumerate()
            .map(|(i, m)| SearchHighlightSpan {
                block_idx: m.block_idx,
                raw_range: m.raw_range.clone(),
                is_focused: focused == Some(i),
            })
            .collect();
        self.services
            .search_highlights
            .store(Arc::new(SearchHighlightOverlay {
                doc_id: doc_id.0,
                spans,
            }));
    }

    fn step_search_match(&mut self, forward: bool) -> Task<Message> {
        if !self.is_left_drawer_open(LeftDrawer::Search) {
            if self.search.query.is_empty() {
                return self.open_search_panel(false);
            }
            self.chrome.outline_open = true;
            self.chrome.left_drawer_tab = LeftDrawer::Search;
            self.recompute_active_search();
        }
        let total = self.search.matches.len();
        if total == 0 {
            self.search.focused_idx = None;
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
            self.search.preview_override.clear();
            self.sync_search_highlights();
            return Task::none();
        }
        let clamped = idx.min(self.search.matches.len() - 1);
        self.search.focused_idx = Some(clamped);
        self.search.preview_override = self.search.matches[clamped].expanded_replacement.clone();
        self.sync_search_highlights();
        self.scroll_to_focused_search_match()
    }

    fn scroll_to_focused_search_match(&self) -> Task<Message> {
        let Some(idx) = self.search.focused_idx else {
            return Task::none();
        };
        let Some(m) = self.search.matches.get(idx) else {
            return Task::none();
        };
        if let Some(tab_arc) = self.active_tab_model()
            && let Ok(mut tab) = tab_arc.lock()
        {
            let doc_arc = Arc::clone(&tab.doc);
            if let Ok(doc) = doc_arc.lock() {
                let target = doc.clamp_pos(DocPos::new(m.block_idx, m.raw_range.start));
                tab.session.cursor = target;
                tab.session.clear_selection();
                tab.scroll_caret_into_view(&doc);
            }
        }
        let collapsed = self.active_collapsed_headings();
        if let Some(pill_y) = focused_document_map_y(&self.doc_map_data, &collapsed, idx, 296.0) {
            return operation::scroll_to(
                Id::new("search-minimap-scroll"),
                operation::AbsoluteOffset {
                    x: None,
                    y: Some((pill_y - 90.0).max(0.0)),
                },
            );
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
        let target = self.search.matches[idx].clone();
        let replacement_text = self.search.preview_override.clone();
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(tab_arc) = self.active_tab_model() else {
            return Task::none();
        };

        let replaced =
            self.apply_single_search_replace(doc_id, &tab_arc, &target, &replacement_text);
        if !replaced {
            return Task::none();
        }

        self.search.focused_idx = Some(idx);
        self.recompute_active_search();
        let scroll_task = self.scroll_to_focused_search_match();
        let cite_task = self.finalize_search_mutation(doc_id, "Replaced 1 match".to_owned());
        Task::batch([scroll_task, cite_task])
    }

    fn apply_single_search_replace(
        &mut self,
        doc_id: DocId,
        tab_arc: &Arc<std::sync::Mutex<crate::doc_widget::LiveTabModel>>,
        target: &SearchMatch,
        replacement_text: &str,
    ) -> bool {
        let Ok(mut tab) = tab_arc.lock() else {
            return false;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return false;
        };
        let cursor_before = tab.session.cursor;
        let ignores = self.search.ignores_by_doc.entry(doc_id).or_default();
        let Some(outcome) =
            replace_search_match(&mut doc, target, replacement_text, ignores, cursor_before)
        else {
            return false;
        };
        tab.session.cursor = doc.clamp_pos(outcome.new_cursor);
        tab.session.clear_selection();
        tab.active_word_ghost = None;
        let words = doc.total_words();
        let paragraphs = doc.non_empty_block_count();
        drop(doc);
        drop(tab);
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.word_count = words;
            open.paragraph_count = paragraphs;
            open.dirty = true;
        }
        true
    }

    fn replace_all_search_matches(&mut self) -> Task<Message> {
        if self.search.mode != SearchPanelMode::Replace || self.search.matches.is_empty() {
            return Task::none();
        }
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(tab_arc) = self.active_tab_model() else {
            return Task::none();
        };
        let snapshot_matches = self.search.matches.clone();
        let replaced = self.apply_batch_search_replace(doc_id, &tab_arc, &snapshot_matches);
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

    fn apply_batch_search_replace(
        &mut self,
        doc_id: DocId,
        tab_arc: &Arc<std::sync::Mutex<crate::doc_widget::LiveTabModel>>,
        matches: &[SearchMatch],
    ) -> usize {
        let Ok(mut tab) = tab_arc.lock() else {
            return 0;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return 0;
        };
        let cursor_before = tab.session.cursor;
        let ignores = self.search.ignores_by_doc.entry(doc_id).or_default();
        let (count, outcome) =
            replace_all_search_matches(&mut doc, matches, ignores, cursor_before);
        if let Some(out) = outcome {
            tab.session.cursor = doc.clamp_pos(out.new_cursor);
            tab.session.clear_selection();
            tab.active_word_ghost = None;
        }
        let words = doc.total_words();
        let paragraphs = doc.non_empty_block_count();
        drop(doc);
        drop(tab);
        if count > 0
            && let Some(open) = self.documents.get_mut(&doc_id)
        {
            open.word_count = words;
            open.paragraph_count = paragraphs;
            open.dirty = true;
        }
        count
    }

    fn finalize_search_mutation(&mut self, doc_id: DocId, toast: String) -> Task<Message> {
        self.workspace.update_doc_meta(doc_id, None, true);
        if self.chrome.outline_open {
            self.refresh_active_outline();
        }
        self.resubmit_active_spell_job();
        self.status_toast = toast;
        self.refresh_document_citations(doc_id, false)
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
        let m = self.search.matches[idx].clone();
        let key = self.search.search_query().key();
        self.search
            .ignores_by_doc
            .entry(doc_id)
            .or_default()
            .ignore(key, m.block_id, m.raw_range, m.matched_text);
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
        if let Some(set) = self.search.ignores_by_doc.get_mut(&doc_id) {
            set.clear_for(&key);
        }
        self.recompute_active_search();
        self.status_toast = "Cleared ignored matches for this query".into();
        self.scroll_to_focused_search_match()
    }
}
