//! Cross-platform surrounding-text IME bridge, hardware Back navigation, and VFS byte
//! open/save operations for `FolioApp`.

use super::autosave_ops::LoadedPathDocument;
use super::widgets::{
    imported_screenplay_title, is_imported_screenplay_path, load_document_from_bytes_checked,
};
use super::{FolioApp, Message};
use crate::doc_widget::{DocumentImeEvent, DocumentSignal, utf8_byte_to_utf16_offset};
#[cfg(not(target_arch = "wasm32"))]
use crate::platform::{mobile_document_path, mobile_host_mirror_path, trigger_save_to_host_uri};
#[cfg(target_arch = "wasm32")]
use crate::platform::wasm_vfs_host_mirror_path;
use crate::platform::{
    HostDocSaveRef, HostDocumentUri, HostSaveOutcome, notify_platform_theme_pref,
    sanitize_leaf_filename, set_platform_has_back_target, set_platform_undo_state,
    trigger_save_or_export_bytes_for_doc, wasm_vfs_document_path,
};
use crate::workspace::{DocId, PaneId};
#[cfg(target_arch = "wasm32")]
use folio_core::vfs::global_wasm_vfs;
use folio_core::vfs::{ByteStore, WasmVfs};
use folio_core::{AutosaveState, DocumentBuffer, Key, KeyStroke, Modifiers, TreeWriteback, sha256_hex};
use iced::Task;
use iced_winit::platform_ime::{
    SurroundingEdit, SurroundingText, set_surrounding_text, take_pending_surrounding_edits,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

struct HostUriTabMatch {
    pane_id: PaneId,
    tab_idx: usize,
    doc_id: DocId,
    title: String,
}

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
            WorkerEvent::PlatformLifecycleSuspended => self.handle_platform_lifecycle_suspended(),
            WorkerEvent::PlatformHostSaveCompleted {
                doc_id,
                doc_version,
                outcome,
            } => self.handle_platform_host_save_completed(doc_id, doc_version, outcome),
            WorkerEvent::ExternalBytesOpened {
                name,
                bytes,
                host_uri,
            } => self.handle_external_bytes_opened(&name, &bytes, host_uri),
            _ => Task::none(),
        }
    }

    /// Immediately flushes every dirty document's crash-recovery autosave snapshot (bypassing the
    /// 1 s debounce delay) and persists settings when the host enters background suspend.
    pub(super) fn handle_platform_lifecycle_suspended(&mut self) -> Task<Message> {
        let _ = self.force_flush_all_dirty_autosaves_sync();
        self.persist_settings();
        Task::none()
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
        self.open_bytes_as_document_with_uri(name, bytes, None)
    }

    /// Opens raw file bytes optionally bound to a validated [`HostDocumentUri`]. Reuses and
    /// switches to any already-open document bound to the same URI (reloading cleanly when clean
    /// and bytes changed) instead of duplicating tabs.
    pub fn open_bytes_as_document_with_uri(
        &mut self,
        name: &str,
        bytes: &[u8],
        host_uri: Option<HostDocumentUri>,
    ) -> Result<DocId, String> {
        #[cfg(target_arch = "wasm32")]
        {
            let target_path = host_uri.as_ref().map_or_else(
                || wasm_vfs_document_path(name),
                |uri| wasm_vfs_host_mirror_path(name, uri),
            );
            self.open_bytes_with_uri_in_store(target_path, bytes, host_uri, global_wasm_vfs())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target_path = host_uri.as_ref().map_or_else(
                || mobile_document_path(name),
                |uri| mobile_host_mirror_path(name, uri),
            );
            if let Some(parent) = target_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    format!(
                        "Could not create documents directory {}: {err}",
                        parent.display()
                    )
                })?;
            }
            self.open_bytes_with_uri_in_store(
                target_path,
                bytes,
                host_uri,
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
        self.open_bytes_with_uri_in_store(wasm_vfs_document_path(name), bytes, None, vfs)
    }

    fn find_open_tab_for_host_uri(
        &self,
        preferred_pane: PaneId,
        uri: &HostDocumentUri,
    ) -> Option<(PaneId, usize, DocId, String)> {
        let matched = |doc_id: DocId| {
            self.documents
                .get(&doc_id)
                .filter(|open| open.host_uri.as_ref() == Some(uri))
                .map(|open| open.title.clone())
        };
        std::iter::once(preferred_pane)
            .chain(
                self.workspace
                    .pane_ids()
                    .into_iter()
                    .filter(|&pid| pid != preferred_pane),
            )
            .find_map(|pid| {
                self.workspace
                    .tabs_of(pid)?
                    .iter()
                    .enumerate()
                    .find_map(|(idx, entry)| {
                        matched(entry.doc_id).map(|title| (pid, idx, entry.doc_id, title))
                    })
            })
    }

    fn open_bytes_with_uri_in_store<S: ByteStore>(
        &mut self,
        target_path: PathBuf,
        bytes: &[u8],
        host_uri: Option<HostDocumentUri>,
        store: &S,
    ) -> Result<DocId, String> {
        let imported = is_imported_screenplay_path(&target_path);
        if !imported
            && let Some(ref uri) = host_uri
            && let Some((existing_pane, tab_idx, existing_doc_id, title)) =
                self.find_open_tab_for_host_uri(self.workspace.focused_pane, uri)
        {
            return self.switch_or_reload_host_uri_doc(
                HostUriTabMatch {
                    pane_id: existing_pane,
                    tab_idx,
                    doc_id: existing_doc_id,
                    title,
                },
                &target_path,
                bytes,
                store,
            );
        }
        let doc_id = self.open_bytes_as_document_in_store(target_path, bytes, store)?;
        if !imported
            && let Some(uri) = host_uri
            && let Some(open) = self.documents.get_mut(&doc_id)
        {
            open.host_uri = Some(uri);
        }
        Ok(doc_id)
    }

    fn switch_or_reload_host_uri_doc<S: ByteStore>(
        &mut self,
        target: HostUriTabMatch,
        fallback_path: &std::path::Path,
        bytes: &[u8],
        store: &S,
    ) -> Result<DocId, String> {
        let HostUriTabMatch {
            pane_id,
            tab_idx,
            doc_id,
            title,
        } = target;
        self.workspace.select_tab(pane_id, tab_idx);
        self.dismiss_all_modals_and_popups();
        let new_sha = sha256_hex(bytes);
        let should_reload = self.documents.get(&doc_id).is_some_and(|open| {
            !open.dirty && open.base_sha256.as_deref() != Some(new_sha.as_str())
        });
        if should_reload {
            let buf = load_document_from_bytes_checked(Some(fallback_path), bytes)?;
            let mirror_path = self
                .documents
                .get(&doc_id)
                .and_then(|open| open.path.clone())
                .unwrap_or_else(|| fallback_path.to_path_buf());
            store
                .atomic_write_bytes(&mirror_path, bytes, None)
                .map_err(|err| format!("Could not store {}: {err}", mirror_path.display()))?;
            let doc_handle = self.documents[&doc_id].doc.clone();
            let base = doc_handle.snapshot();
            let reloaded = buf.snapshot();
            let wb =
                TreeWriteback::reload_from_disk(doc_id.0, &base, reloaded, new_sha.clone(), true);
            let _ = doc_handle.apply_writeback(wb);
            self.on_external_disk_reload_committed(doc_id, new_sha);
            self.status_toast = format!("Reloaded {title}");
        } else {
            self.status_toast = format!("Switched to {title}");
        }
        self.on_active_document_changed();
        self.sync_platform_shell_state();
        Ok(doc_id)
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

    /// Saves the local sandbox mirror first, then either writes back directly to the document's
    /// bound [`HostDocumentUri`] or falls back to the host Save As picker.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn save_active_document_via_host(&mut self, doc_id: DocId, force_dialog: bool) {
        let Some((target_path, host_uri, name, doc_version)) = self.documents.get(&doc_id).map(|open| {
            let name = sanitize_leaf_filename(&open.title);
            let target_path = if let Some(ref uri) = open.host_uri {
                mobile_host_mirror_path(&name, uri)
            } else {
                open.path
                    .clone()
                    .unwrap_or_else(|| mobile_document_path(&name))
            };
            let doc_version = open.doc.read(DocumentBuffer::version);
            (target_path, open.host_uri.clone(), name, doc_version)
        }) else {
            return;
        };
        if let Some(parent) = target_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(bytes) =
            self.write_document_to_store(doc_id, target_path, &folio_core::vfs::NativeFs)
        else {
            return;
        };
        let save_ref = HostDocSaveRef {
            doc_id: doc_id.0,
            doc_version,
        };
        let mime = "text/markdown;charset=utf-8".to_owned();
        if !force_dialog
            && let Some(uri) = host_uri
        {
            if trigger_save_to_host_uri(save_ref, &uri, &bytes) {
                self.status_toast = format!("Saving {name}…");
            } else {
                trigger_save_or_export_bytes_for_doc(save_ref, name, mime, bytes);
            }
        } else if force_dialog {
            trigger_save_or_export_bytes_for_doc(save_ref, name, mime, bytes);
        }
    }

    /// Exhaustively handles asynchronous completion outcomes reported by host document saves.
    fn handle_platform_host_save_completed(
        &mut self,
        doc_id: u64,
        doc_version: u64,
        outcome: HostSaveOutcome,
    ) -> Task<Message> {
        let id = DocId(doc_id);
        match outcome {
            HostSaveOutcome::Written {
                host_uri,
                display_name,
            } => self.apply_host_save_written(id, doc_version, host_uri, display_name),
            HostSaveOutcome::FallbackToSaveAs => {
                if self.documents.contains_key(&id) {
                    self.ensure_citations_formatted_sync(id);
                    let (name, bytes, current_version) = {
                        let open = &self.documents[&id];
                        let name = sanitize_leaf_filename(&open.title);
                        let (bytes, ver) = open
                            .doc
                            .read(|d| (d.to_markdown().into_bytes(), d.version()));
                        (name, bytes, ver)
                    };
                    trigger_save_or_export_bytes_for_doc(
                        HostDocSaveRef {
                            doc_id,
                            doc_version: current_version,
                        },
                        name,
                        "text/markdown;charset=utf-8".to_owned(),
                        bytes,
                    );
                }
            }
            HostSaveOutcome::Cancelled => {
                self.status_toast.clear();
            }
            HostSaveOutcome::Failed(err) => {
                if self.documents.contains_key(&id) {
                    self.on_document_edited_for_autosave(id);
                }
                self.status_toast = format!("Save failed: {err}");
            }
        }
        self.sync_platform_shell_state();
        Task::none()
    }

    fn apply_host_save_written(
        &mut self,
        doc_id: DocId,
        doc_version: u64,
        host_uri: Option<HostDocumentUri>,
        display_name: Option<String>,
    ) {
        if !self.documents.contains_key(&doc_id) {
            return;
        }
        if let Some(ref new_uri) = host_uri {
            for (&other_id, other) in &mut self.documents {
                if other_id != doc_id && other.host_uri.as_ref() == Some(new_uri) {
                    other.host_uri = None;
                }
            }
        }
        let (title, current_version) = {
            let open = self.documents.get_mut(&doc_id).expect("checked present");
            if let Some(uri) = host_uri {
                open.host_uri = Some(uri);
            }
            if let Some(raw_name) = display_name.as_deref() {
                let trimmed = raw_name.trim();
                if !trimmed.is_empty() {
                    open.title = sanitize_leaf_filename(trimmed);
                }
            }
            (open.title.clone(), open.doc.read(DocumentBuffer::version))
        };
        if current_version == doc_version {
            self.discard_document_autosave_sync(doc_id);
        }
        let save_state = self.documents[&doc_id].autosave_state.tab_save_state();
        self.workspace
            .update_doc_save_state(doc_id, Some(&title), save_state);
        self.register_doc_citation_meta(doc_id);
        self.status_toast = format!("Saved {title}");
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
        host_uri: Option<HostDocumentUri>,
    ) -> Task<Message> {
        if let Err(err) = self.open_bytes_as_document_with_uri(name, bytes, host_uri) {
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
                let _ = tx.send(super::WorkerEvent::ExternalBytesOpened {
                    name,
                    bytes,
                    host_uri: None,
                });
            }
        });
        Task::none()
    }
}
