//! Tab/pane/quit close confirmation flow and unified `Save?` modal (`ActiveOverlay::UnsavedChangesConfirm`)
//! for `FolioApp`.

use super::{ActiveOverlay, FolioApp, Message};
use crate::kit;
use crate::workspace::{DocId, PaneId};
use folio_core::AutosaveState;
use iced::widget::{Id, column, container, row, space, text};
use iced::{Alignment, Background, Border, Element, Length, Task};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

/// Stable semantic widget IDs for the unified `Save?` confirmation dialog.
pub const UNSAVED_CHANGES_DIALOG_ID: &str = "unsaved-changes-dialog";
pub const UNSAVED_DIALOG_SAVE_ID: &str = "unsaved-dialog-save";
pub const UNSAVED_DIALOG_DISCARD_ID: &str = "unsaved-dialog-discard";
pub const UNSAVED_DIALOG_CANCEL_ID: &str = "unsaved-dialog-cancel";

/// Injectable Save As file picker for deterministic headless tests of `Save?` on untitled drafts.
pub type SaveAsPickerOverride = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// Pending close or quit operation gated by `ActiveOverlay::UnsavedChangesConfirm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingCloseAction {
    CloseTab(PaneId, usize),
    Quit,
}

/// One modified document summarized inside the `Save?` confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedDocSummary {
    pub doc_id: DocId,
    pub title: String,
    pub autosaved: bool,
}

/// Modal state for the unified `Save?` confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedChangesDialogState {
    pub action: PendingCloseAction,
    pub docs: Vec<UnsavedDocSummary>,
}

/// User action inside the unified `Save?` confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedDialogAction {
    Save,
    Discard,
    Cancel,
}

impl FolioApp {
    /// Returns `true` while the unified `Save?` confirmation dialog is open.
    pub fn is_unsaved_changes_dialog_open(&self) -> bool {
        matches!(self.overlay, ActiveOverlay::UnsavedChangesConfirm(_))
    }

    /// Returns the documents listed inside the open `Save?` dialog (empty when closed).
    pub fn unsaved_changes_dialog_docs(&self) -> Vec<UnsavedDocSummary> {
        self.overlay
            .as_unsaved_changes_confirm()
            .map(|d| d.docs.clone())
            .unwrap_or_default()
    }

    /// Requests closing one tab: closes immediately when clean, duplicated in another pane, or
    /// the unclosable sole root tab; opens `UnsavedChangesConfirm` when closing the last tab of
    /// a dirty or autosaved document.
    pub(super) fn request_close_tab(&mut self, pane_id: PaneId, idx: usize) -> Task<Message> {
        let total_panes = self.workspace.pane_ids().len();
        let Some(tabs) = self.workspace.tabs_of(pane_id) else {
            return Task::none();
        };
        if idx >= tabs.len() || (total_panes == 1 && tabs.len() == 1) {
            return Task::none();
        }
        let doc_id = tabs[idx].doc_id;
        let ref_count = self
            .tab_models
            .values()
            .filter(|tab| tab.doc_id == doc_id.0)
            .count();
        if ref_count == 1
            && let Some(open) = self.documents.get(&doc_id)
            && open.autosave_state.is_dirty()
        {
            let summary = UnsavedDocSummary {
                doc_id,
                title: open.title.clone(),
                autosaved: matches!(open.autosave_state, AutosaveState::Autosaved { .. }),
            };
            self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
                UnsavedChangesDialogState {
                    action: PendingCloseAction::CloseTab(pane_id, idx),
                    docs: vec![summary],
                },
            ));
            return Task::none();
        }
        self.finish_close_tab(pane_id, idx)
    }

    fn finish_close_tab(&mut self, pane_id: PaneId, idx: usize) -> Task<Message> {
        if let Some(removed) = self.workspace.close_tab(pane_id, idx) {
            self.tab_models.remove(&removed.tab_id);
            let still_open = self
                .tab_models
                .values()
                .any(|tab| tab.doc_id == removed.doc_id.0);
            if !still_open {
                self.services.citation_worker.close_doc(removed.doc_id.0);
                self.services
                    .search_worker
                    .remove_doc_ignores(removed.doc_id.0);
                self.session_timer.remove_doc_baseline(removed.doc_id);
                self.media
                    .metadata_secondary_expanded
                    .remove(&removed.doc_id);
            }
        }
        self.status_toast.clear();
        self.on_active_document_changed();
        self.focus_editor()
    }

    fn collect_open_dirty_summaries(&self) -> Vec<UnsavedDocSummary> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for pid in self.workspace.pane_ids() {
            for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                if !seen.insert(tab.doc_id) {
                    continue;
                }
                if let Some(open) = self.documents.get(&tab.doc_id)
                    && open.autosave_state.is_dirty()
                {
                    out.push(UnsavedDocSummary {
                        doc_id: tab.doc_id,
                        title: open.title.clone(),
                        autosaved: matches!(open.autosave_state, AutosaveState::Autosaved { .. }),
                    });
                }
            }
        }
        out
    }

    pub(super) fn handle_request_quit(&mut self) -> Task<Message> {
        let docs = self.collect_open_dirty_summaries();
        if docs.is_empty() {
            self.chrome.quit_committed = true;
            return iced::exit();
        }
        self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
            UnsavedChangesDialogState {
                action: PendingCloseAction::Quit,
                docs,
            },
        ));
        Task::none()
    }

    fn pick_save_as_path_for_doc(&self, doc_id: DocId) -> Option<PathBuf> {
        let open = self.documents.get(&doc_id)?;
        if let Some(ref picker) = self.test_hooks.save_as_picker {
            return picker(&open.title);
        }
        let mut dialog = rfd::FileDialog::new()
            .set_file_name(&open.title)
            .add_filter("Markdown", &["md", "markdown"]);
        if let Some(parent) = open.path.as_ref().and_then(|p| p.parent()) {
            dialog = dialog.set_directory(parent);
        }
        dialog.save_file()
    }

    fn save_all_listed_docs(&mut self, docs: &[UnsavedDocSummary]) -> bool {
        for item in docs {
            self.ensure_citations_formatted_sync(item.doc_id);
            let existing_path = self
                .documents
                .get(&item.doc_id)
                .and_then(|d| d.path.clone());
            let Some(target) =
                existing_path.or_else(|| self.pick_save_as_path_for_doc(item.doc_id))
            else {
                return false;
            };
            if self.write_document_to_path(item.doc_id, target).is_err() {
                return false;
            }
        }
        true
    }

    pub(super) fn handle_unsaved_dialog_action(
        &mut self,
        action: UnsavedDialogAction,
    ) -> Task<Message> {
        let state = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::UnsavedChangesConfirm(s) => s,
            other => {
                self.overlay = other;
                return Task::none();
            }
        };
        match action {
            UnsavedDialogAction::Cancel => self.focus_editor(),
            UnsavedDialogAction::Discard => {
                for doc in &state.docs {
                    self.discard_document_autosave_sync(doc.doc_id);
                }
                match state.action {
                    PendingCloseAction::CloseTab(pane_id, idx) => {
                        self.finish_close_tab(pane_id, idx)
                    }
                    PendingCloseAction::Quit => {
                        self.chrome.quit_committed = true;
                        iced::exit()
                    }
                }
            }
            UnsavedDialogAction::Save => {
                if !self.save_all_listed_docs(&state.docs) {
                    return self.focus_editor();
                }
                match state.action {
                    PendingCloseAction::CloseTab(pane_id, idx) => {
                        self.finish_close_tab(pane_id, idx)
                    }
                    PendingCloseAction::Quit => {
                        self.chrome.quit_committed = true;
                        iced::exit()
                    }
                }
            }
        }
    }

    /// Renders the unified `Save?` confirmation modal listing one or multiple modified documents.
    pub(super) fn view_unsaved_changes_dialog<'a>(
        &'a self,
        state: &'a UnsavedChangesDialogState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let multi = state.docs.len() > 1;
        let heading = match (&state.action, multi) {
            (PendingCloseAction::CloseTab(_, _), _) => {
                let name = state
                    .docs
                    .first()
                    .map_or("this document", |d| d.title.as_str());
                format!("Save changes to \"{name}\" before closing?")
            }
            (PendingCloseAction::Quit, false) => {
                let name = state
                    .docs
                    .first()
                    .map_or("this document", |d| d.title.as_str());
                format!("Save changes to \"{name}\" before quitting?")
            }
            (PendingCloseAction::Quit, true) => {
                format!(
                    "Save changes to {} modified documents before quitting?",
                    state.docs.len()
                )
            }
        };
        let subtitle = if multi {
            "Choosing Don't Save discards your unsaved edits and deletes any autosave backup for these documents."
        } else {
            "Choosing Don't Save discards your unsaved edits and deletes any autosave backup for this document."
        };

        let mut list_col = column![].spacing(4);
        for doc in &state.docs {
            let dot_col = if doc.autosaved { p.muted_ink } else { p.accent };
            let status_txt = if doc.autosaved { "Autosaved" } else { "Unsaved" };
            let row_item = row![
                container(space::horizontal().width(7.0).height(7.0)).style(move |_| {
                    container::Style {
                        background: Some(Background::Color(kit::rgba(dot_col))),
                        border: Border {
                            radius: 3.5.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    }
                }),
                text(&doc.title).size(12.5).color(kit::rgba(p.ink)),
                space::horizontal(),
                text(status_txt).size(11.0).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            list_col = list_col.push(container(row_item).padding([4, 8]));
        }

        let save_label = if multi { "Save All" } else { "Save" };
        let actions = row![
            kit::with_id(
                UNSAVED_DIALOG_DISCARD_ID,
                kit::subtle_button(
                    "Don't Save",
                    Message::UnsavedDialog(UnsavedDialogAction::Discard),
                    p,
                ),
            ),
            space::horizontal(),
            kit::with_id(
                UNSAVED_DIALOG_CANCEL_ID,
                kit::secondary_button(
                    "Cancel",
                    Message::UnsavedDialog(UnsavedDialogAction::Cancel),
                    p,
                ),
            ),
            kit::with_id(
                UNSAVED_DIALOG_SAVE_ID,
                kit::primary_button(
                    save_label,
                    Message::UnsavedDialog(UnsavedDialogAction::Save),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let body = column![
            text(heading)
                .size(15.0)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            text(subtitle).size(12.0).color(kit::rgba(p.muted_ink)),
            container(list_col)
                .width(Length::Fill)
                .padding([6, 4])
                .style(move |_| kit::bordered_card_surface(p)),
            actions,
        ]
        .spacing(12);

        let card = container(body)
            .id(Id::new(UNSAVED_CHANGES_DIALOG_ID))
            .width(Length::Fixed(440.0))
            .padding(20)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.28,
            self.motion.modal_appear.value(),
            Message::UnsavedDialog(UnsavedDialogAction::Cancel),
        )
    }
}
