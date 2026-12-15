//! Spellcheck suggestions, personal/session dictionary actions, and background Fix All handlers
//! for `FolioApp`.

use super::{FixAllProgressState, FolioApp, LeftDrawer, Message};
use crate::workspace::DocId;
use folio_core::{DocPos, EditOrigin};
use iced::Task;
use std::sync::Arc;

impl FolioApp {
    pub(super) fn update_spellcheck(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleSpellcheck => {
                self.apply_spellcheck_enabled(!self.settings.spellcheck_enabled)
            }
            Message::ApplySpellSuggestion {
                block,
                raw_range,
                word,
                replacement,
            } => self.apply_spell_suggestion(block, raw_range, &word, &replacement),
            Message::AddWordToDictionary(word) => {
                self.overlay.close_context_menu();
                if self.spelling.personal_dict.add_word(&word) {
                    let _ = self.spelling.personal_dict.save();
                    self.services
                        .spell_worker
                        .set_personal(Arc::new(self.spelling.personal_dict.words().clone()));
                    self.spelling.focused_issue = None;
                    self.spelling.cached_suggestions = None;
                    if self.is_left_drawer_open(LeftDrawer::Spelling) {
                        self.refresh_focused_spell_suggestions();
                    }
                    self.status_toast = format!("Added \"{word}\" to personal dictionary");
                }
                self.focus_editor()
            }
            Message::IgnoreWordInSession(word) => {
                self.overlay.close_context_menu();
                let normalized = folio_spell::normalize_word_entry(&word);
                let inserted = !normalized.is_empty()
                    && (self.spelling.session_ignore_words.insert(normalized.clone())
                        | self
                            .spelling
                            .session_ignore_words
                            .insert(normalized.to_lowercase()));
                if inserted {
                    self.services
                        .spell_worker
                        .set_session_ignore(Arc::new(self.spelling.session_ignore_words.clone()));
                    self.spelling.focused_issue = None;
                    self.spelling.cached_suggestions = None;
                    if self.is_left_drawer_open(LeftDrawer::Spelling) {
                        self.refresh_focused_spell_suggestions();
                    }
                    self.status_toast = format!("Ignoring \"{word}\" for this session");
                }
                self.focus_editor()
            }
            Message::StepSpellingIssue { forward } => self.step_spelling_issue(forward),
            Message::FocusSpellingIssueAt(idx) => {
                self.overlay.close_context_menu();
                let focus_task = self.focus_editor();
                Task::batch([focus_task, self.focus_spelling_issue(idx)])
            }
            Message::AutoCorrectFocusedIssue => self.autocorrect_focused_issue(),
            Message::AutoCorrectAllIssues => self.autocorrect_all_issues(),
            Message::CancelSpellFixAll => {
                self.cancel_spell_fix_all_internal(Some("Fix All cancelled"));
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn apply_spell_suggestion(
        &mut self,
        block: usize,
        raw_range: std::ops::Range<usize>,
        word: &str,
        replacement: &str,
    ) -> Task<Message> {
        self.overlay.close_context_menu();
        let focus_task = self.focus_editor();
        let mut mutated_doc = None;
        if let Some(tab) = self.active_tab_model_mut() {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                if block < doc.block_count()
                    && doc.block_text(block).get(raw_range.clone()) == Some(word)
                {
                    let r = DocPos::new(block, raw_range.start)..DocPos::new(block, raw_range.end);
                    let out = doc.replace_range(r, replacement, tab.session.cursor);
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.session.reset_kill_yank_chain();
                    tab.active_word_ghost = None;
                    mutated_doc = Some(DocId(tab.doc_id));
                }
            });
        }
        self.spelling.focused_issue = None;
        self.spelling.cached_suggestions = None;
        if let Some(id) = mutated_doc {
            self.mark_document_dirty(id);
        }
        focus_task
    }

    fn step_spelling_issue(&mut self, forward: bool) -> Task<Message> {
        self.overlay.close_context_menu();
        let focus_task = self.focus_editor();
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.spelling.focused_issue_idx = None;
            self.spelling.focused_issue = None;
            self.status_toast = "No spelling issues in this document".into();
            return focus_task;
        }
        let next_idx = match self.spelling.focused_issue_idx {
            Some(cur) if cur < issues.len() => {
                if forward {
                    (cur + 1) % issues.len()
                } else if cur == 0 {
                    issues.len() - 1
                } else {
                    cur - 1
                }
            }
            _ => {
                let drawer_showing_first = self.settings.panels.outline_open
                    && self.settings.left_drawer_tab == LeftDrawer::Spelling
                    && issues.len() > 1;
                if forward && drawer_showing_first {
                    1
                } else if forward {
                    0
                } else {
                    issues.len() - 1
                }
            }
        };
        Task::batch([focus_task, self.focus_spelling_issue(next_idx)])
    }

    fn best_fix_for_issue(&self, issue: &folio_spell::DocSpellIssue) -> Option<String> {
        match issue.kind {
            folio_spell::SpellIssueKind::ScriptLint(_) => issue.quick_fix.clone(),
            folio_spell::SpellIssueKind::Spelling => {
                self.suggest_for_word(&issue.word, 1).into_iter().next()
            }
        }
    }

    fn autocorrect_focused_issue(&mut self) -> Task<Message> {
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.status_toast = "No spelling issues to fix".into();
            return Task::none();
        }
        let idx = self
            .spelling
            .focused_issue_idx
            .filter(|&i| i < issues.len())
            .unwrap_or(0);
        let issue = issues[idx].clone();
        if let Some(replacement) = self.best_fix_for_issue(&issue) {
            return self.apply_spell_suggestion(
                issue.block,
                issue.raw_range,
                &issue.word,
                &replacement,
            );
        }
        self.status_toast = format!("No automatic suggestion for \"{}\"", issue.word);
        Task::none()
    }

    pub(super) fn cancel_spell_fix_all_internal(&mut self, toast: Option<&str>) {
        let was_active = self.spelling.fix_all_in_flight.take().is_some();
        self.services.spell_worker.cancel_fix_all();
        if was_active && let Some(msg) = toast {
            self.status_toast = msg.to_owned();
        }
    }

    fn autocorrect_all_issues(&mut self) -> Task<Message> {
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.status_toast = "No spelling issues to fix".into();
            return Task::none();
        }
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return Task::none();
        };
        let snapshot = open.doc.snapshot();
        let doc_version = snapshot.version;
        let total = issues.len();
        let job_id = self.services.spell_worker.next_fix_all_job_id();
        self.spelling.fix_all_in_flight = Some(FixAllProgressState {
            job_id,
            completed: 0,
            total,
        });
        self.services
            .spell_worker
            .submit_fix_all(folio_spell::FixAllRequest {
                job_id,
                doc_id: doc_id.0,
                doc_version,
                snapshot,
                issues: (*issues).clone(),
            });
        self.status_toast = "Fixing spelling issues…".into();
        Task::none()
    }

    pub(super) fn handle_spell_fix_all_progress(
        &mut self,
        job_id: u64,
        completed: usize,
        total: usize,
    ) -> Task<Message> {
        if let Some(ref mut state) = self.spelling.fix_all_in_flight
            && state.job_id == job_id
        {
            state.completed = completed.min(total);
            state.total = total;
        }
        Task::none()
    }

    pub(super) fn handle_spell_fix_all_ready(
        &mut self,
        job_id: u64,
        doc_id: u64,
        doc_version: u64,
        replacements: Vec<folio_spell::SpellFixAllReplacement>,
    ) -> Task<Message> {
        let Some(active_job) = self.spelling.fix_all_in_flight else {
            return Task::none();
        };
        if active_job.job_id != job_id {
            return Task::none();
        }
        self.spelling.fix_all_in_flight = None;

        let target_doc = DocId(doc_id);
        if self.active_doc_id() != Some(target_doc) {
            self.status_toast = "Document changed; Fix All cancelled".into();
            return Task::none();
        }
        let fixed = replacements.len();
        if fixed == 0 {
            self.spelling.focused_issue_idx = None;
            self.spelling.focused_issue = None;
            self.status_toast = "No confident automatic fixes found".into();
            return Task::none();
        }
        let Some(tab) = self.active_tab_model_mut() else {
            return Task::none();
        };
        let doc_handle = tab.doc.clone();
        let committed = doc_handle.edit(EditOrigin::User, |doc| {
            if doc.version() != doc_version {
                return false;
            }
            let out = doc.apply_text_replacements(&replacements, tab.session.cursor);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.session.reset_kill_yank_chain();
            tab.active_word_ghost = None;
            true
        });
        if !committed {
            self.status_toast = "Document changed; Fix All cancelled".into();
            return Task::none();
        }
        self.spelling.focused_issue_idx = None;
        self.spelling.focused_issue = None;
        self.mark_document_dirty(target_doc);
        self.status_toast = format!("Auto-corrected {fixed} spelling issue(s)");
        Task::none()
    }
}
