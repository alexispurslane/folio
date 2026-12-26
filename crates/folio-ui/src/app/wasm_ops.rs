//! Cross-platform surrounding-text IME bridge, hardware Back navigation, and VFS byte
//! open/save operations for `FolioApp`.

use super::autosave_ops::LoadedPathDocument;
use super::widgets::{
    imported_screenplay_title, is_imported_screenplay_path, load_document_from_bytes_checked,
};
use super::{FolioApp, Message};
use crate::doc_widget::{DocumentImeEvent, DocumentSignal, utf8_byte_to_utf16_offset};
#[cfg(not(target_arch = "wasm32"))]
use crate::platform::mobile_document_path;
use crate::platform::{
    notify_platform_theme_pref, set_platform_has_back_target, set_platform_undo_state,
    wasm_vfs_document_path,
};
use crate::workspace::DocId;
#[cfg(target_arch = "wasm32")]
use folio_core::vfs::global_wasm_vfs;
use folio_core::vfs::{ByteStore, WasmVfs};
use folio_core::{AutosaveState, Key, KeyStroke, Modifiers, sha256_hex};
use iced::Task;
use iced_winit::platform_ime::{
    SurroundingEdit, SurroundingText, set_surrounding_text, take_pending_surrounding_edits,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

impl FolioApp {
    /// Returns `true` when the active document editor owns keyboard focus and no overlay blocks
    /// direct editor text input (inline `[@` / `/` autocomplete keeps editor keyboard active).
    ///
    /// NOTE: `!self.overlay.blocks_editor_keyboard()` is defense-in-depth over the invariant
    /// enforced by `open_overlay` and `mark_editor_focused` (`blocks_editor_keyboard() ==>
    /// focused_editor_pane == 0`, checked by `check_internal_invariants()`).
    #[must_use]
    fn is_editor_surrounding_active(&self) -> bool {
        !self.overlay.blocks_editor_keyboard()
            && self.input.focused_editor_pane.load(Ordering::Acquire)
                == self.workspace.focused_pane.0
    }

    /// Returns the focused editor's surrounding block text and UTF-16 selection offsets when
    /// `DocumentWidget` holds keyboard focus and no overlay blocks editor keyboard input.
    #[must_use]
    pub fn platform_surrounding_text(&self) -> Option<SurroundingText> {
        if !self.is_editor_surrounding_active() {
            return None;
        }
        let tab = self.active_tab_model()?;
        let (text, cursor_utf16, anchor_utf16, has_previous_block) = tab.doc.read(|doc| {
            let cur = doc.clamp_pos(tab.session.cursor);
            let block_text = doc.block_text(cur.block).into_owned();
            let cur_u16 = utf8_byte_to_utf16_offset(&block_text, cur.offset);
            let anchor_u16 = match tab.session.mark {
                Some(mark) => {
                    let clamped_mark = doc.clamp_pos(mark);
                    if clamped_mark.block == cur.block {
                        utf8_byte_to_utf16_offset(&block_text, clamped_mark.offset)
                    } else {
                        cur_u16
                    }
                }
                None => cur_u16,
            };
            (block_text, cur_u16, anchor_u16, cur.block > 0)
        });
        Some(SurroundingText {
            text,
            cursor_utf16,
            anchor_utf16,
            has_previous_block,
        })
    }

    /// Synchronizes the platform IME surrounding-text shadow (`iced_winit::platform_ime`),
    /// host Back-target flag, and host Undo/Redo availability with current `FolioApp` state.
    pub fn sync_platform_shell_state(&self) {
        set_surrounding_text(self.platform_surrounding_text());
        set_platform_has_back_target(self.has_platform_back_target());
        let (can_undo, can_redo) = if self.overlay.blocks_editor_keyboard() {
            (false, false)
        } else {
            self.active_undo_redo_availability()
        };
        set_platform_undo_state(can_undo, can_redo);
    }

    /// Dispatches all host-platform `WorkerEvent`s through their single owners.
    pub(super) fn handle_platform_worker_event(&mut self, event: super::WorkerEvent) -> Task<Message> {
        use super::WorkerEvent;
        match event {
            WorkerEvent::PlatformSurroundingEditsReady => self.drain_platform_surrounding_edits(),
            WorkerEvent::PlatformBackPressed => self.handle_platform_back_request_task().1,
            WorkerEvent::PlatformUndo => self.handle_platform_undo(),
            WorkerEvent::PlatformRedo => self.handle_platform_redo(),
            WorkerEvent::PlatformSafeInsetsChanged(i) => self.handle_safe_insets_changed(i),
            WorkerEvent::PlatformSystemAppearanceChanged(a) => {
                self.handle_system_appearance_changed(a)
            }
            WorkerEvent::PlatformClipboardMetaChanged {
                has_text,
                external_changed,
            } => self.handle_platform_clipboard_meta_changed(has_text, external_changed),
            WorkerEvent::PlatformOAuthCallback(url) => self.handle_platform_oauth_callback(url),
            WorkerEvent::PlatformOAuthAuthSheetCancelled => {
                self.handle_platform_oauth_auth_sheet_cancelled()
            }
            WorkerEvent::ExternalBytesOpened { name, bytes } => {
                self.handle_external_bytes_opened(&name, &bytes)
            }
            _ => Task::none(),
        }
    }

    /// Routes a host-shell Undo request through `Message::ContextUndo` when the editor owns focus.
    pub(super) fn handle_platform_undo(&mut self) -> Task<Message> {
        let task = if self.overlay.blocks_editor_keyboard() {
            Task::none()
        } else {
            self.dispatch_update(Message::ContextUndo)
        };
        self.sync_platform_shell_state();
        task
    }

    /// Routes a host-shell Redo request through `Message::ContextRedo` when the editor owns focus.
    pub(super) fn handle_platform_redo(&mut self) -> Task<Message> {
        let task = if self.overlay.blocks_editor_keyboard() {
            Task::none()
        } else {
            self.dispatch_update(Message::ContextRedo)
        };
        self.sync_platform_shell_state();
        task
    }

    /// Publishes the resolved active theme background hex, darkness flag, and system-following
    /// state to the host shell.
    pub fn sync_platform_theme(&self) {
        notify_platform_theme_pref(self.active_theme(), self.settings.theme.follows_system());
    }

    /// Single-owner handler for live OS or browser color-scheme appearance changes.
    pub(super) fn handle_system_appearance_changed(
        &mut self,
        appearance: crate::theme::SystemAppearance,
    ) -> Task<Message> {
        let prev_theme = self.active_theme();
        self.system_appearance = appearance;
        if self.active_theme() != prev_theme {
            self.sync_platform_theme();
            if self.overlay.is_settings() {
                self.ensure_font_preview_fresh();
            } else {
                self.media.font_preview_cache = None;
            }
        }
        Task::none()
    }

    /// Translates and applies queued platform `SurroundingEdit` items into the active editor
    /// through `FolioApp`'s single-owner `handle_document_signal` pipeline.
    pub fn apply_platform_surrounding_edits(
        &mut self,
        edits: Vec<SurroundingEdit>,
    ) -> Task<Message> {
        if edits.is_empty() || !self.is_editor_surrounding_active() {
            return Task::none();
        }
        let pane_id = self.workspace.focused_pane.0;
        let mut tasks = Vec::with_capacity(edits.len());
        for edit in edits {
            if !self.is_editor_surrounding_active() {
                break;
            }
            let sig = match edit {
                SurroundingEdit::Replace {
                    delete_before_chars,
                    delete_after_chars,
                    text,
                } => DocumentSignal::Ime {
                    pane_id,
                    event: DocumentImeEvent::ReplaceSurrounding {
                        delete_before_chars,
                        delete_after_chars,
                        text,
                    },
                },
                SurroundingEdit::MergePreviousBlock => DocumentSignal::KeyStroke {
                    pane_id,
                    stroke: KeyStroke {
                        key: Key::Backspace,
                        mods: Modifiers::NONE,
                    },
                    external_clipboard: None,
                },
                SurroundingEdit::InsertBlockBreak => DocumentSignal::KeyStroke {
                    pane_id,
                    stroke: KeyStroke {
                        key: Key::Enter,
                        mods: Modifiers::NONE,
                    },
                    external_clipboard: None,
                },
            };
            tasks.push(self.handle_document_signal(sig));
        }
        self.sync_platform_shell_state();
        Task::batch(tasks)
    }

    /// Drains all pending `SurroundingEdit` items queued by `iced_winit::platform_ime` and
    /// applies them to the active editor.
    pub fn drain_platform_surrounding_edits(&mut self) -> Task<Message> {
        let edits = take_pending_surrounding_edits();
        self.apply_platform_surrounding_edits(edits)
    }

    /// Returns `true` when pressing hardware/platform Back would dismiss an active overlay,
    /// multi-block selection, or sidebar drawer.
    #[must_use]
    pub fn has_platform_back_target(&self) -> bool {
        self.overlay.is_open()
            || self.active_tab_model().is_some_and(|tab| {
                !tab.selected_blocks.is_empty() || tab.session.selection().is_some()
            })
            || self.settings.panels.outline_open
            || self.settings.panels.right_panel_open
    }

    /// Handles a hardware/platform Back request, dismissing an active modal/popover first, then
    /// an active block or inline text selection, then an open sidebar drawer, and returning
    /// `false` only when nothing dismissible is open.
    pub fn handle_platform_back_request(&mut self) -> bool {
        self.handle_platform_back_request_task().0
    }

    /// Single-owner Back handler returning `(consumed, focus_task)` for `WorkerEvent::PlatformBackPressed`.
    pub(super) fn handle_platform_back_request_task(&mut self) -> (bool, Task<Message>) {
        if self.overlay.is_open() {
            let task = self.dismiss_top_overlay();
            self.sync_platform_shell_state();
            return (true, task);
        }
        if let Some(tab) = self.active_tab_model_mut()
            && (!tab.selected_blocks.is_empty() || tab.session.selection().is_some())
        {
            tab.clear_block_selection();
            tab.session.clear_selection();
            self.sync_platform_shell_state();
            return (true, Task::none());
        }
        if self.settings.panels.right_panel_open {
            self.settings.panels.right_panel_open = false;
            self.persist_settings();
            let task = self.focus_editor();
            self.sync_platform_shell_state();
            return (true, task);
        }
        if self.settings.panels.outline_open {
            self.settings.panels.outline_open = false;
            self.persist_settings();
            self.sync_search_highlights();
            self.doc_map.key = None;
            let task = self.focus_editor();
            self.sync_platform_shell_state();
            return (true, task);
        }
        self.sync_platform_shell_state();
        (false, Task::none())
    }

    /// Opens raw file bytes (`.md`, `.fountain`, `.fdx`, `.fadein`, `.osf`, `.txt`) into a new
    /// tab in the focused pane, persisting Markdown files into `WasmVfs` on `wasm32` or onto real
    /// POSIX disk inside `default_documents_dir()` on native mobile/host targets.
    pub fn open_bytes_as_document(&mut self, name: &str, bytes: &[u8]) -> Result<DocId, String> {
        #[cfg(target_arch = "wasm32")]
        {
            self.open_bytes_as_document_in_vfs(name, bytes, global_wasm_vfs())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target_path = mobile_document_path(name);
            if let Some(parent) = target_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    format!(
                        "Could not create documents directory {}: {err}",
                        parent.display()
                    )
                })?;
            }
            self.open_bytes_as_document_in_store(
                target_path,
                bytes,
                &folio_core::vfs::NativeFs,
            )
        }
    }

    /// Opens raw file bytes into a new tab in the focused pane backed by `vfs`.
    pub fn open_bytes_as_document_in_vfs(
        &mut self,
        name: &str,
        bytes: &[u8],
        vfs: &WasmVfs,
    ) -> Result<DocId, String> {
        self.open_bytes_as_document_in_store(wasm_vfs_document_path(name), bytes, vfs)
    }

    fn open_bytes_as_document_in_store<S: ByteStore>(
        &mut self,
        target_path: PathBuf,
        bytes: &[u8],
        store: &S,
    ) -> Result<DocId, String> {
        let imported = is_imported_screenplay_path(&target_path);
        let buf = load_document_from_bytes_checked(Some(&target_path), bytes)?;

        let (title, open_path, base_sha256) = if imported {
            (imported_screenplay_title(&target_path, &buf), None, None)
        } else {
            store
                .atomic_write_bytes(&target_path, bytes, None)
                .map_err(|err| format!("Could not store {}: {err}", target_path.display()))?;
            let title = target_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Document.md")
                .to_owned();
            (title, Some(target_path.clone()), Some(sha256_hex(bytes)))
        };

        let loaded = LoadedPathDocument {
            title,
            path: open_path,
            buf,
            base_sha256,
            autosave_state: AutosaveState::Clean,
            imported,
            recovered: false,
        };
        let pane_id = self.workspace.focused_pane;
        let _ = self.finish_open_loaded_document(
            pane_id,
            target_path,
            loaded,
            folio_core::DocumentSidecar::default(),
        );
        self.sync_platform_shell_state();
        self.active_doc_id()
            .ok_or_else(|| "Failed to activate opened document".to_owned())
    }

    /// Saves the active document to its VFS path (or `/folio/files/<title>`) inside `vfs`.
    pub fn save_active_document_to_vfs(
        &mut self,
        vfs: &WasmVfs,
    ) -> Result<(PathBuf, Vec<u8>), String> {
        let Some(doc_id) = self.active_doc_id() else {
            return Err("No active document to save".into());
        };
        self.ensure_citations_formatted_sync(doc_id);
        let target_path = {
            let Some(open) = self.documents.get(&doc_id) else {
                return Err("Active document not found".into());
            };
            open.path
                .clone()
                .unwrap_or_else(|| wasm_vfs_document_path(&open.title))
        };
        let bytes = self.write_document_to_store(doc_id, target_path.clone(), vfs)?;
        Ok((target_path, bytes))
    }

    /// Opens external file bytes delivered from the host shell and returns editor focus.
    pub(super) fn handle_external_bytes_opened(
        &mut self,
        name: &str,
        bytes: &[u8],
    ) -> Task<Message> {
        if let Err(err) = self.open_bytes_as_document(name, bytes) {
            self.status_toast = format!("Could not open {name}: {err}");
        }
        self.focus_editor()
    }

    /// Handles `File -> Open…` across desktop (`rfd`), `wasm32`, and native mobile host pickers.
    pub(super) fn open_file_dialog_action(&mut self) -> Task<Message> {
        const OPEN_ACCEPT: &str = ".md,.markdown,.txt,.fountain,.fadein,.osf,.fdx";
        #[cfg(target_arch = "wasm32")]
        {
            self.trigger_wasm_file_open_picker(OPEN_ACCEPT)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if crate::platform::uses_host_file_picker() {
                let _ = crate::platform::trigger_host_file_open_picker(OPEN_ACCEPT);
                return Task::none();
            }
            #[cfg(all(
                not(target_arch = "wasm32"),
                not(target_os = "android"),
                not(target_os = "ios")
            ))]
            if let Some(path) = super::document_ops::pick_open_document_path() {
                let pane = self.workspace.focused_pane;
                return self.open_path_in_pane(pane, path);
            }
            Task::none()
        }
    }

    /// Handles `File -> Import` across desktop (`rfd`), `wasm32`, and native mobile host pickers.
    pub(super) fn run_import_menu_action(
        &mut self,
        label: &'static str,
        extensions: &'static [&'static str],
    ) -> Task<Message> {
        self.overlay.close_chrome_overlay();
        const IMPORT_ACCEPT: &str = ".fountain,.fadein,.osf,.fdx";
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (label, extensions);
            self.trigger_wasm_file_open_picker(IMPORT_ACCEPT)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if crate::platform::uses_host_file_picker() {
                let _ = (label, extensions);
                let _ = crate::platform::trigger_host_file_open_picker(IMPORT_ACCEPT);
                return Task::none();
            }
            #[cfg(all(
                not(target_arch = "wasm32"),
                not(target_os = "android"),
                not(target_os = "ios")
            ))]
            if let Some(path) = super::document_ops::pick_import_script_path(label, extensions) {
                let pane = self.workspace.focused_pane;
                return self.open_path_in_pane(pane, path);
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            let _ = (label, extensions);
            Task::none()
        }
    }

    /// Spawns the async browser/mobile file picker on `wasm32` and routes picked bytes back
    /// through `WorkerEvent::ExternalBytesOpened`.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn trigger_wasm_file_open_picker(&self, accept: &'static str) -> Task<Message> {
        let tx = self.worker_events_tx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            if let Some((name, bytes)) = crate::platform::pick_file_to_open_async(accept).await {
                let _ = tx.send(super::WorkerEvent::ExternalBytesOpened { name, bytes });
            }
        });
        Task::none()
    }
}
