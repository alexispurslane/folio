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

/// Stable semantic widget IDs for the block-deletion confirmation dialog.
pub const CONFIRM_DELETE_BLOCKS_MODAL_ID: &str = "confirm-delete-blocks-modal";
pub const CONFIRM_DELETE_BLOCKS_DONT_ASK_ID: &str = "confirm-delete-blocks-dont-ask";
pub const CONFIRM_DELETE_BLOCKS_CONFIRM_ID: &str = "confirm-delete-blocks-confirm";
pub const CONFIRM_DELETE_BLOCKS_CANCEL_ID: &str = "confirm-delete-blocks-cancel";

/// Injectable Save As file picker for deterministic headless tests of `Save?` on untitled drafts.
pub type SaveAsPickerOverride = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// Pending close, quit, or update-restart operation gated by `ActiveOverlay::UnsavedChangesConfirm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingCloseAction {
    CloseTab(PaneId, usize),
    ClosePane(PaneId),
    KeepOnlyPane(PaneId),
    Quit,
    RestartAppImage,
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

/// Modal state for the block-deletion confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeleteBlocksConfirmState {
    pub(super) pane_id: PaneId,
    pub(super) block_idx: usize,
    pub(super) count: usize,
    pub(super) dont_ask_again: bool,
    pub(super) preserve_selection_on_cancel: bool,
}

/// User action inside the unified `Save?` confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedDialogAction {
    Save,
    Discard,
    Cancel,
}

impl FolioApp {
    /// Returns `true` while the block-deletion confirmation modal is open.
    #[must_use]
    pub fn is_delete_blocks_confirm_open(&self) -> bool {
        self.overlay.is_confirm_delete_blocks()
    }

    pub(super) fn set_confirm_block_delete(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.confirmations.confirm_block_delete != enabled {
            self.settings.confirmations.confirm_block_delete = enabled;
            self.persist_settings();
        }
        Task::none()
    }

    pub(super) fn handle_request_delete_blocks(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Task<Message> {
        if !self.settings.confirmations.confirm_block_delete {
            return self.execute_block_menu_delete(pane_id, block_idx);
        }
        let (count, has_selected_blocks) = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map_or((1, false), |t| {
                if t.selected_blocks.is_empty() {
                    (1, false)
                } else {
                    (t.selected_blocks.len(), true)
                }
            });
        let preserve_selection_on_cancel = match self.overlay.as_block_menu() {
            Some(menu) => menu.origin.preserves_selection_on_dismiss(),
            None => has_selected_blocks,
        };
        self.open_overlay(ActiveOverlay::ConfirmDeleteBlocks(
            DeleteBlocksConfirmState {
                pane_id,
                block_idx,
                count,
                dont_ask_again: false,
                preserve_selection_on_cancel,
            },
        ));
        Task::none()
    }

    pub(super) fn handle_toggle_delete_blocks_dont_ask_again(
        &mut self,
        checked: bool,
    ) -> Task<Message> {
        if let Some(state) = self.overlay.as_confirm_delete_blocks_mut() {
            state.dont_ask_again = checked;
        }
        Task::none()
    }

    pub(super) fn handle_confirm_delete_blocks(&mut self) -> Task<Message> {
        let Some(state) = self.overlay.take_confirm_delete_blocks() else {
            return Task::none();
        };
        self.sync_wordstar_rail_motion();
        if state.dont_ask_again {
            self.settings.confirmations.confirm_block_delete = false;
            self.persist_settings();
        }
        self.execute_block_menu_delete(state.pane_id, state.block_idx)
    }

    pub(super) fn handle_cancel_delete_blocks(&mut self) -> Task<Message> {
        if let Some(state) = self.overlay.take_confirm_delete_blocks() {
            if !state.preserve_selection_on_cancel {
                self.clear_active_block_selection();
            }
            self.sync_wordstar_rail_motion();
            return self.focus_editor();
        }
        Task::none()
    }

    /// Renders the centered block-deletion confirmation dialog with a persisted
    /// "Don't ask again" checkbox.
    pub(super) fn view_delete_blocks_confirm_dialog<'a>(
        &'a self,
        state: &'a DeleteBlocksConfirmState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let heading = if state.count <= 1 {
            "Delete block?".to_owned()
        } else {
            format!("Delete {} blocks?", state.count)
        };
        let subtitle = "You can undo this deletion at any time.";
        let dont_ask = kit::with_id(
            CONFIRM_DELETE_BLOCKS_DONT_ASK_ID,
            kit::checkbox_option(
                state.dont_ask_again,
                "Don't ask again",
                Message::ToggleDeleteBlocksDontAskAgain,
                p,
            ),
        );
        let actions = row![
            space::horizontal(),
            kit::with_id(
                CONFIRM_DELETE_BLOCKS_CANCEL_ID,
                kit::subtle_button("Cancel", Message::CancelDeleteBlocks, p),
            ),
            kit::with_id(
                CONFIRM_DELETE_BLOCKS_CONFIRM_ID,
                kit::danger_primary_button("Delete", Message::ConfirmDeleteBlocks, true, p),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(360.0);
        let pad = resp.modal_padding();
        let body = column![
            text(heading)
                .size(15.0)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            text(subtitle).size(12.0).color(kit::rgba(p.muted_ink)),
            dont_ask,
            actions,
        ]
        .spacing(if resp.is_short_height() { 8 } else { 12 });

        let card = container(body)
            .id(Id::new(CONFIRM_DELETE_BLOCKS_MODAL_ID))
            .width(Length::Fixed(card_w))
            .padding(pad)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.28,
            self.motion.modal_appear.value(),
            Message::CancelDeleteBlocks,
        )
    }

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

    /// Requests closing pane `pane_id` (`C-x 0`): closes immediately when no dirty document
    /// loses its last live tab; opens `UnsavedChangesConfirm` otherwise.
    pub(super) fn request_close_pane(&mut self, pane_id: PaneId) -> Task<Message> {
        if self.workspace.pane_ids().len() <= 1 {
            return Task::none();
        }
        let docs = self.dirty_docs_closed_by_panes(|pid| pid != pane_id);
        if !docs.is_empty() {
            self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
                UnsavedChangesDialogState {
                    action: PendingCloseAction::ClosePane(pane_id),
                    docs,
                },
            ));
            return Task::none();
        }
        self.finish_close_pane(pane_id)
    }

    /// Requests keeping only pane `keep_pane_id` (`C-x 1`): collapses immediately when no dirty
    /// document in the other panes loses its last live tab; opens `UnsavedChangesConfirm` otherwise.
    pub(super) fn request_keep_only_pane(&mut self, keep_pane_id: PaneId) -> Task<Message> {
        if self.workspace.pane_ids().len() <= 1 {
            return Task::none();
        }
        let docs = self.dirty_docs_closed_by_panes(|pid| pid == keep_pane_id);
        if !docs.is_empty() {
            self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
                UnsavedChangesDialogState {
                    action: PendingCloseAction::KeepOnlyPane(keep_pane_id),
                    docs,
                },
            ));
            return Task::none();
        }
        self.finish_keep_only_pane(keep_pane_id)
    }

    fn finish_close_tab(&mut self, pane_id: PaneId, idx: usize) -> Task<Message> {
        if self.workspace.close_tab(pane_id, idx).is_some() {
            self.reconcile_closed_tabs_and_docs();
        }
        self.status_toast.clear();
        self.on_active_document_changed();
        self.focus_editor()
    }

    fn finish_close_pane(&mut self, pane_id: PaneId) -> Task<Message> {
        if self.workspace.close_pane(pane_id) {
            self.reconcile_closed_tabs_and_docs();
            self.on_active_document_changed();
        }
        self.focus_editor()
    }

    fn finish_keep_only_pane(&mut self, keep_pane_id: PaneId) -> Task<Message> {
        self.workspace.keep_only_pane(keep_pane_id);
        self.reconcile_closed_tabs_and_docs();
        self.on_active_document_changed();
        self.focus_editor()
    }

    pub(super) fn collect_open_dirty_summaries(&self) -> Vec<UnsavedDocSummary> {
        self.dirty_docs_closed_by_panes(|_| false)
    }

    pub(super) fn collect_dirty_summaries_for_ids(&self, ids: &[DocId]) -> Vec<UnsavedDocSummary> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &doc_id in ids {
            if !seen.insert(doc_id) {
                continue;
            }
            if let Some(open) = self.documents.get(&doc_id)
                && open.autosave_state.is_dirty()
            {
                out.push(UnsavedDocSummary {
                    doc_id,
                    title: open.title.clone(),
                    autosaved: matches!(open.autosave_state, AutosaveState::Autosaved { .. }),
                });
            }
        }
        out
    }

    fn dirty_docs_closed_by_panes(&self, keep_pane: impl Fn(PaneId) -> bool) -> Vec<UnsavedDocSummary> {
        let pane_ids = self.workspace.pane_ids();
        let mut surviving_docs = HashSet::new();
        for &pid in &pane_ids {
            if keep_pane(pid) {
                for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                    surviving_docs.insert(tab.doc_id);
                }
            }
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for &pid in &pane_ids {
            if keep_pane(pid) {
                continue;
            }
            for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                if surviving_docs.contains(&tab.doc_id) || !seen.insert(tab.doc_id) {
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

    fn commit_pending_close_action(&mut self, action: PendingCloseAction) -> Task<Message> {
        match action {
            PendingCloseAction::CloseTab(pane_id, idx) => self.finish_close_tab(pane_id, idx),
            PendingCloseAction::ClosePane(pane_id) => self.finish_close_pane(pane_id),
            PendingCloseAction::KeepOnlyPane(pane_id) => self.finish_keep_only_pane(pane_id),
            PendingCloseAction::Quit => {
                self.chrome.quit_committed = true;
                iced::exit()
            }
            PendingCloseAction::RestartAppImage => self.finish_restart_updated_appimage(),
        }
    }

    fn pick_save_as_path_for_doc(&self, doc_id: DocId) -> Option<PathBuf> {
        let open = self.documents.get(&doc_id)?;
        if let Some(ref picker) = self.test_hooks.save_as_picker {
            return picker(&open.title);
        }
        #[cfg(target_arch = "wasm32")]
        {
            Some(crate::platform::wasm_vfs_document_path(&open.title))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if crate::platform::uses_host_file_picker() {
                let target = crate::platform::mobile_document_path(&open.title);
                if let Some(parent) = target.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                return Some(target);
            }
            #[cfg(all(
                not(target_arch = "wasm32"),
                not(target_os = "android"),
                not(target_os = "ios")
            ))]
            {
                let mut dialog = rfd::FileDialog::new()
                    .set_file_name(&open.title)
                    .add_filter("Markdown", &["md", "markdown"]);
                if let Some(parent) = open.path.as_ref().and_then(|p| p.parent()) {
                    dialog = dialog.set_directory(parent);
                }
                dialog.save_file()
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            {
                None
            }
        }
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
        self.sync_wordstar_rail_motion();
        match action {
            UnsavedDialogAction::Cancel => self.focus_editor(),
            UnsavedDialogAction::Discard => {
                for doc in &state.docs {
                    self.discard_document_autosave_sync(doc.doc_id);
                }
                self.commit_pending_close_action(state.action)
            }
            UnsavedDialogAction::Save => {
                if !self.save_all_listed_docs(&state.docs) {
                    return self.focus_editor();
                }
                self.commit_pending_close_action(state.action)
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
        let single_name = state
            .docs
            .first()
            .map_or("this document", |d| d.title.as_str());
        let heading = match (&state.action, multi) {
            (
                PendingCloseAction::CloseTab(_, _)
                | PendingCloseAction::ClosePane(_)
                | PendingCloseAction::KeepOnlyPane(_),
                false,
            ) => format!("Save changes to \"{single_name}\" before closing?"),
            (
                PendingCloseAction::CloseTab(_, _)
                | PendingCloseAction::ClosePane(_)
                | PendingCloseAction::KeepOnlyPane(_),
                true,
            ) => format!(
                "Save changes to {} modified documents before closing?",
                state.docs.len()
            ),
            (PendingCloseAction::Quit, false) => {
                format!("Save changes to \"{single_name}\" before quitting?")
            }
            (PendingCloseAction::Quit, true) => {
                format!(
                    "Save changes to {} modified documents before quitting?",
                    state.docs.len()
                )
            }
            (PendingCloseAction::RestartAppImage, false) => {
                format!("Save changes to \"{single_name}\" before restarting to update?")
            }
            (PendingCloseAction::RestartAppImage, true) => {
                format!(
                    "Save changes to {} modified documents before restarting to update?",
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

        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(440.0);
        let pad = resp.modal_padding();
        let max_card_h = (resp.window_size.height - 16.0).max(180.0);
        let max_list_h = (max_card_h - f32::from(pad) * 2.0 - 156.0).clamp(48.0, 220.0);

        let body = column![
            text(heading)
                .size(15.0)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            text(subtitle).size(12.0).color(kit::rgba(p.muted_ink)),
            container(iced::widget::scrollable(list_col).height(Length::Shrink))
                .width(Length::Fill)
                .max_height(max_list_h)
                .padding([6, 4])
                .style(move |_| kit::bordered_card_surface(p)),
            actions,
        ]
        .spacing(if resp.is_short_height() { 8 } else { 12 });

        let card = container(body)
            .id(Id::new(UNSAVED_CHANGES_DIALOG_ID))
            .width(Length::Fixed(card_w))
            .max_height(max_card_h)
            .padding(pad)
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
