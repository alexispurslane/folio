//! Headless simulation and differential oracle helpers for `FolioApp` tests and PBT.

use super::citations_ops::StoreWriteOp;
use super::update_actions::{forget_domain_blocking, forget_url_blocking};
use super::{
    FolioApp, FolioUiSnapshot, LibraryIndexUpdate, Message, OverlaySnapshot, PaneSnapshot,
};
use crate::doc_map::{DocumentMapCamera, DocumentMapSource};
use crate::doc_widget::{
    DocumentSignal, accept_active_word_ghost_in_tab, check_trigger, insert_typed_text_at_cursor,
    is_buffer_mutating_command,
};
use crate::render_list::{
    CitationFrameCtx, DocumentFrameParams, FrameRenderResources, PaneSurface,
    PreparedDocumentFrame, SpellFrameParams, UiBlockCache, build_document_frame_with_citations,
};
use crate::settings::PanelSettings;
use crate::workspace::PaneId;
use folio_cite::normalize_domain;
use folio_core::{
    BlockData, CommandEffect, DocPos, DocumentBuffer, EditOrigin, EditorCommand, Key, KeyOutcome,
    KeyPrefix, KeyStroke, Modifiers, extract_headings, resolve_citation_label,
};
use folio_spell::{ActiveWordGhost, CheckContext};
use iced::Task;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

impl FolioApp {
    /// Opens `path` as a new tab in the currently focused pane (headless helper matching File -> Open).
    pub fn open_file_in_focused_pane(&mut self, path: PathBuf) -> Task<Message> {
        let pane = self.workspace.focused_pane;
        self.open_path_in_pane(pane, path)
    }

    /// Seeds visible link rectangles on the active tab model for headless simulator click/hover tests.
    pub fn set_visible_links_for_tests(&mut self, links: Vec<crate::render_list::VisibleLinkRect>) {
        if let Some(tab) = self.active_tab_model_mut() {
            tab.visible_links = Arc::from(links);
        }
    }

    /// Seeds visible block rectangles and viewport size on the active tab model for headless tests.
    pub fn set_visible_blocks_for_tests(
        &mut self,
        blocks: Vec<crate::render_list::VisibleBlockRect>,
        vp_w: f32,
        vp_h: f32,
    ) {
        if let Some(tab) = self.active_tab_model_mut() {
            tab.visible_blocks = Arc::from(blocks);
            tab.last_viewport_width = vp_w;
            tab.last_viewport_height = vp_h;
        }
    }

    /// Adds a flag-tagged comment directly on `block_idx` of the active document (for tests).
    pub fn add_block_comment_in_active_pane(
        &mut self,
        block_idx: usize,
        flags: folio_core::BlockFlags,
        text: &str,
    ) {
        self.add_block_comment_with_author_in_active_pane(block_idx, flags, None, text);
    }

    /// Adds a flag-tagged comment with an optional author label on `block_idx` of the active
    /// document (for tests).
    pub fn add_block_comment_with_author_in_active_pane(
        &mut self,
        block_idx: usize,
        flags: folio_core::BlockFlags,
        author: Option<&str>,
        text: &str,
    ) {
        let mut mutated_doc = None;
        if let Some(tab) = self.active_tab_model_mut() {
            let cur = tab.session.cursor;
            let doc_handle = tab.doc.clone();
            let doc_id = tab.doc_id;
            let comment = folio_core::BlockComment::with_author(flags, author, text);
            let changed = doc_handle.edit(EditOrigin::User, |doc| {
                doc.push_block_comment(block_idx, comment, cur)
            });
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            if changed {
                mutated_doc = Some(doc_id);
            }
        }
        if let Some(doc_id) = mutated_doc {
            self.mark_document_dirty(crate::workspace::DocId(doc_id));
            self.refresh_active_doc_map();
        }
    }

    /// Writes the active document directly to `path` without opening an OS file dialog.
    pub fn save_active_document_to_path(&mut self, path: PathBuf) -> Result<(), String> {
        let Some(doc_id) = self.active_doc_id() else {
            return Err("no active document".into());
        };
        self.ensure_citations_formatted_sync(doc_id);
        self.write_document_to_path(doc_id, path)
    }

    fn apply_active_pane_edit<F>(&mut self, clear_selection: bool, skip_unchanged: bool, edit: F)
    where
        F: FnOnce(&mut folio_core::DocumentBuffer, DocPos) -> Option<folio_core::EditOutcome>,
    {
        let pane_id = self.workspace.focused_pane;
        let Some((doc_id, doc_handle, cursor)) = self
            .active_tab_model()
            .map(|tab| (tab.doc_id, tab.doc.clone(), tab.session.cursor))
        else {
            return;
        };
        let Some((mutated, new_cursor, version, word_count, block_count)) =
            doc_handle.edit(EditOrigin::User, |buf| {
                let prev_ver = buf.version();
                let out = edit(buf, cursor)?;
                Some((
                    !skip_unchanged || buf.version() != prev_ver,
                    out.new_cursor,
                    out.version,
                    buf.total_words(),
                    buf.non_empty_block_count(),
                ))
            })
        else {
            return;
        };
        if let Some(tab) = self.active_tab_model_mut() {
            tab.session.cursor = new_cursor;
            tab.session.reset_kill_yank_chain();
            if clear_selection {
                tab.session.clear_selection();
            }
        }
        if mutated {
            let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
                pane_id: pane_id.0,
                doc_id,
                version,
                word_count,
                block_count,
            }));
        }
    }

    /// Appends `snippet` to the last prose paragraph of the active document (creating a prose
    /// block after a heading-only untitled draft) and routes `DocumentSignal::DocumentMutated`.
    pub fn insert_text_in_active_pane(&mut self, snippet: &str) {
        self.apply_active_pane_edit(false, false, |buf, cursor| {
            let out = if let Some(para_idx) = (0..buf.block_count())
                .rev()
                .find(|&i| matches!(buf.block(i).data, BlockData::Text { .. }))
            {
                let end = DocPos::new(para_idx, buf.block(para_idx).data.editable_len());
                buf.replace_range(end..end, snippet, end)
            } else {
                let end_idx = buf.block_count();
                buf.insert_block(
                    end_idx,
                    BlockData::Text {
                        text: snippet.trim_start().into(),
                    },
                    cursor,
                )
            };
            Some(out)
        });
    }

    /// Appends a typed Markdown heading block to the active document and routes
    /// `DocumentSignal::DocumentMutated`.
    pub fn append_heading_in_active_pane(&mut self, level: u8, title: &str) {
        self.apply_active_pane_edit(false, false, |buf, cursor| {
            let end_idx = buf.block_count();
            Some(buf.insert_block(
                end_idx,
                BlockData::Heading {
                    level: level.clamp(1, 6),
                    text: title.into(),
                },
                cursor,
            ))
        });
    }

    /// Inserts `snippet` at `(block_idx, byte_offset)` inside the active document and routes
    /// `DocumentSignal::DocumentMutated` identically to live typing.
    pub fn type_in_block_at(&mut self, block_idx: usize, byte_offset: usize, snippet: &str) {
        self.apply_active_pane_edit(true, false, |buf, _| {
            if block_idx >= buf.block_count()
                || matches!(
                    buf.block(block_idx).data,
                    BlockData::Divider
                        | BlockData::Table { .. }
                        | BlockData::Image { .. }
                        | BlockData::BibliographyEntry { .. }
                )
            {
                return None;
            }
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.replace_range(pos..pos, snippet, pos))
        });
    }

    /// Invokes `DocumentBuffer::smart_enter` at `(block_idx, byte_offset)` in the active document
    /// and routes `DocumentSignal::DocumentMutated` identically to pressing Enter in the editor.
    pub fn press_enter_at(&mut self, block_idx: usize, byte_offset: usize) {
        self.apply_active_pane_edit(true, false, |buf, _| {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.smart_enter(pos, None))
        });
    }

    /// Invokes `DocumentBuffer::smart_backspace` at `(block_idx, byte_offset)` in the active
    /// document and routes `DocumentSignal::DocumentMutated` identically to pressing Backspace.
    pub fn press_backspace_at(&mut self, block_idx: usize, byte_offset: usize) {
        self.apply_active_pane_edit(true, true, |buf, _| {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.smart_backspace(pos, None))
        });
    }

    /// Reorders `indices` (single or multi-block, contiguous or non-contiguous) to `target_gap`
    /// (`0..=block_count`) through the real UI drag state machine:
    /// `BlockGripperPress` -> `BlockDragMove` -> `BlockDragRelease` -> `commit_block_drag_move`.
    pub fn drag_blocks_to_gap_in_active_pane(&mut self, indices: &[usize], target_gap: usize) {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return;
        };
        let (from_block, total, target_y, start_y) = {
            let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
                return;
            };
            let total = tab.doc.read(DocumentBuffer::block_count);
            let mut sorted: Vec<usize> = indices.iter().copied().filter(|&i| i < total).collect();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.is_empty() || total <= 1 {
                return;
            }
            tab.selected_blocks.clear();
            for &idx in &sorted {
                tab.selected_blocks.insert(idx);
            }
            // Synthesize deterministic non-overlapping block rects covering `0..total` when
            // running headless so `compute_block_drop_target` maps `target_gap` cleanly.
            tab.canvas_origin_y = 0.0;
            let row_h = 40.0_f32;
            tab.visible_blocks = (0..total)
                .map(|i| crate::render_list::VisibleBlockRect {
                    block_idx: i,
                    block_type: tab.doc.read(|d| d.block(i).data.block_type()),
                    x: 80.0,
                    y: 24.0 + (i as f32) * row_h,
                    width: 600.0,
                    height: row_h,
                    content_indent_x: 0.0,
                    content_top_pad_y: 0.0,
                    grip_y: 24.0 + (i as f32) * row_h,
                })
                .collect();
            let from = sorted[0];
            let clamped_gap = target_gap.min(total);
            let start_y = 24.0 + (from as f32) * row_h + 12.0;
            tab.last_pointer_window_y = start_y;
            let target_y = if clamped_gap < total {
                24.0 + (clamped_gap as f32) * row_h + 4.0
            } else {
                24.0 + (total as f32) * row_h + 16.0
            };
            (from, total, target_y, start_y)
        };
        if total <= 1 {
            return;
        }
        let _ = self.update(Message::BlockGripperPress(pane_id, from_block, 48.0, start_y));
        // Cross the 6 px drag threshold explicitly before moving to the final gap Y so
        // every drag gesture commits as a drag rather than opening the Block Menu.
        let _ = self.update(Message::BlockDragMove(start_y + 24.0));
        let _ = self.update(Message::BlockDragMove(target_y));
        let _ = self.update(Message::BlockDragRelease);
    }

    /// Reorders block `from` to index `to` in the active document through the same path as
    /// gripper drag-and-drop (`DocumentBuffer::move_block` + `mark_document_dirty` + citations).
    pub fn move_block_in_active_pane(&mut self, from: usize, to: usize) {
        let Some(tab_entry) = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .cloned()
        else {
            return;
        };
        let mut moved = false;
        if let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) {
            let doc_handle = tab.doc.clone();
            moved = doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                let cur = tab.session.cursor;
                let out = doc.move_block(from, to, cur);
                if doc.version() != prev_ver {
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.session.reset_kill_yank_chain();
                    tab.selected_blocks.clear();
                    true
                } else {
                    false
                }
            });
        }
        if moved {
            self.hover.block = None;
            self.mark_document_dirty(tab_entry.doc_id);
        }
    }

    /// Non-blocking drain of all queued `WorkerEvent`s from the real production receiver,
    /// coalesced and dispatched through `self.update(Message::Worker(ev))`.
    pub fn drain_worker_events_sync(&mut self) -> usize {
        let events = self.worker_events_stream.try_drain_coalesced();
        let count = events.len();
        for ev in events {
            let _ = self.update(Message::Worker(ev));
        }
        count
    }

    /// Returns `true` if a decoded favicon handle is cached for `domain`.
    pub fn has_favicon_handle(&self, domain: &str) -> bool {
        self.citations_ui.favicon_handles.contains_key(domain)
    }

    /// Returns the last `images_layout_epoch` observed by `FolioApp`.
    pub fn last_images_epoch(&self) -> u64 {
        self.media.last_images_epoch
    }

    /// Returns `true` when any OS background worker thread still has queued or running work.
    pub fn has_pending_background_workers(&self) -> bool {
        self.services.spell_worker.has_pending_work()
            || self.services.search_worker.has_pending_work()
            || self.services.citation_worker.has_pending_work()
            || self.services.entity_worker.has_pending_work()
            || self.services.screenplay_pagination_worker.has_pending_work()
            || self.services.height_worker.has_pending_work()
    }

    /// Returns `true` when any persistent `TreeWriteback` is queued waiting for `WritebackReady`.
    pub fn has_pending_writebacks(&self) -> bool {
        self.services.index_hub.has_pending_writebacks()
    }

    /// Deterministically waits for active spellcheck, search, citation, and queued writeback
    /// passes to finish and routes every queued `WorkerEvent` through `Message::Worker`.
    pub fn flush_background_workers_sync(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            let mut spins = 0u32;
            while std::time::Instant::now() < deadline {
                let busy = self.services.spell_worker.has_pending_work()
                    || self.services.search_worker.has_pending_work()
                    || self.services.citation_worker.has_pending_work()
                    || self.services.entity_worker.has_pending_work()
                    || self.services.screenplay_pagination_worker.has_pending_work()
                    || self.services.height_worker.has_pending_work();
                if !busy {
                    break;
                }
                if spins < 64 {
                    spins += 1;
                    thread::yield_now();
                } else {
                    thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            let drained = self.drain_worker_events_sync();
            let pending_writebacks = self.services.index_hub.has_pending_writebacks();
            let pending_events = self.worker_events_stream.has_pending_events();
            if !self.services.spell_worker.has_pending_work()
                && !self.services.search_worker.has_pending_work()
                && !self.services.citation_worker.has_pending_work()
                && !self.services.entity_worker.has_pending_work()
                && !self.services.screenplay_pagination_worker.has_pending_work()
                && !self.services.height_worker.has_pending_work()
                && !pending_writebacks
                && !pending_events
            {
                return;
            }
            if drained == 0 && pending_writebacks && !pending_events {
                thread::yield_now();
            }
        }
        panic!(
            "flush_background_workers_sync timed out (spell={}, search={}, cite={}, entity={}, script_pages={}, height={}, writebacks={}, events={})",
            self.services.spell_worker.has_pending_work(),
            self.services.search_worker.has_pending_work(),
            self.services.citation_worker.has_pending_work(),
            self.services.entity_worker.has_pending_work(),
            self.services.screenplay_pagination_worker.has_pending_work(),
            self.services.height_worker.has_pending_work(),
            self.services.index_hub.has_pending_writebacks(),
            self.worker_events_stream.has_pending_events(),
        );
    }

    /// Deterministically drains all queued SQLite `store_writer` writes without sleeping.
    pub fn flush_store_writer_sync(&self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        if self.citations_ui.store_writer.send(StoreWriteOp::Flush(tx)).is_ok() {
            let _ = rx.recv();
        }
    }

    /// Synchronously executes `ForgetUrl`'s exact production SQLite/index update and routes
    /// `Message::LibraryReloaded` for headless PBT without spawning a Tokio task.
    pub fn forget_url_sync(&mut self, url: &str) {
        forget_url_blocking(&self.citations_ui.store, url);
        let _ = self.update(Message::LibraryReloaded {
            toast: format!("Forgot {url}"),
            domains_to_warm: Vec::new(),
            index_update: Some(LibraryIndexUpdate::RemoveUrl(url.to_owned())),
        });
    }

    /// Synchronously executes `ForgetDomain`'s exact production SQLite/index update and routes
    /// `Message::LibraryReloaded` for headless PBT without spawning a Tokio task.
    pub fn forget_domain_sync(&mut self, url_or_domain: &str) {
        let dom = normalize_domain(url_or_domain);
        self.citations_ui.favicon_handles.remove(&dom);
        let n = forget_domain_blocking(&self.citations_ui.store, &dom);
        let _ = self.update(Message::LibraryReloaded {
            toast: format!("Forgot {n} entries from {dom}"),
            domains_to_warm: Vec::new(),
            index_update: Some(LibraryIndexUpdate::RemoveDomain(dom)),
        });
    }

    /// Positions the active tab's cursor and optional selection mark cleanly (committing any
    /// transient `Image`/`Table` raw edit when moving off a block) and refreshes inline ghosts.
    pub fn set_active_cursor_and_mark(&mut self, cursor: DocPos, mark: Option<DocPos>) {
        self.mark_editor_focused();
        self.overlay.close_autocomplete();
        let spell_enabled = self.settings.spellcheck_enabled && !self.overlay.is_autocomplete();
        let services = Arc::clone(&self.services);
        if let Some(tab) = self.active_tab_model_mut() {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_block = tab.session.cursor.block;
                tab.session.cursor = doc.clamp_pos(cursor);
                tab.session.mark = mark.map(|m| doc.clamp_pos(m));
                tab.session.mark_from_shift = mark.is_some();
                tab.session.reset_kill_yank_chain();
                tab.selected_blocks.clear();
                if tab.session.cursor.block != prev_block && prev_block < doc.block_count() {
                    doc.commit_transient_edit(prev_block);
                }
                tab.active_word_ghost =
                    services.predict_active_ghost(doc, &tab.session, spell_enabled);
            });
        }
    }

    /// Sets whole-block selection indices on the active pane (mirrors Shift-clicking grippers).
    pub fn select_blocks_in_active_pane(&mut self, indices: &[usize]) {
        if let Some(tab) = self.active_tab_model_mut() {
            let count = tab.doc.read(DocumentBuffer::block_count);
            tab.selected_blocks = indices.iter().copied().filter(|&i| i < count).collect();
            tab.session.clear_selection();
        }
    }

    /// Inserts an `Image` block without opening an OS file dialog (headless equivalent of
    /// `InsertBlockType(..., BlockType::Image)`).
    pub fn insert_image_block_in_active_pane(&mut self, after_block: usize, alt: &str, path: &str) {
        let pane_id = self.workspace.focused_pane;
        let data = BlockData::Image {
            alt: alt.to_owned(),
            path: path.to_owned(),
            raw_edit: None,
        };
        let _ = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let prev_block = tab.session.cursor.block;
            if prev_block < doc.block_count() {
                doc.commit_transient_edit(prev_block);
            }
            let cur = tab.session.cursor;
            let out = doc.insert_block(after_block + 1, data, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
        });
    }

    /// Appends a `BibliographyEntry` block to the active document for deterministic UI tests.
    pub fn append_bibliography_entry_in_active_pane(&mut self, cite_key: &str, text: &str) {
        let pane_id = self.workspace.focused_pane;
        let data = BlockData::BibliographyEntry {
            cite_key: cite_key.to_owned(),
            text: folio_core::BlockText::from(text),
        };
        let _ = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let idx = doc.block_count();
            let cur = tab.session.cursor;
            let _ = doc.insert_block(idx, data, cur);
        });
    }

    /// Edits an `Image` or `Table` block's transient `raw_edit` buffer directly and routes
    /// `DocumentSignal::DocumentMutated`.
    pub fn edit_block_raw_transient(
        &mut self,
        block_idx: usize,
        byte_offset: usize,
        snippet: &str,
    ) {
        self.apply_active_pane_edit(true, false, |buf, _| {
            if block_idx >= buf.block_count()
                || !matches!(
                    buf.block(block_idx).data,
                    BlockData::Image { .. }
                        | BlockData::Video { .. }
                        | BlockData::Table { .. }
                )
            {
                return None;
            }
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.replace_range(pos..pos, snippet, pos))
        });
    }

    /// Commits any active transient `raw_edit` on `block_idx` (mirrors blurring/leaving the block).
    pub fn commit_active_transient_edit(&mut self, block_idx: usize) {
        if let Some(tab) = self.active_tab_model() {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                if block_idx < doc.block_count() {
                    doc.commit_transient_edit(block_idx);
                }
            });
        }
    }

    /// Dispatches one editor `KeyStroke` through the active pane's `KeymapDispatcher`,
    /// `EditorSession`, word-ghost acceptance, `[@` citation trigger detection, and
    /// `DocumentSignal` pipeline without requiring an Iced window.
    pub fn dispatch_editor_key_stroke(&mut self, stroke: KeyStroke) {
        let pane_id = self.workspace.focused_pane;
        let has_pending_prefix = self.active_tab_pending_prefix().is_some();
        if !has_pending_prefix
            && self.overlay.is_autocomplete()
            && self.handle_headless_autocomplete_key(pane_id, stroke)
        {
            return;
        }
        if !has_pending_prefix
            && !self.overlay.is_autocomplete()
            && stroke == KeyStroke::new(Key::Tab, Modifiers::NONE)
            && self.try_accept_active_ghost_headless(pane_id)
        {
            return;
        }
        let spell_on = self.settings.spellcheck_enabled;
        let smart_quotes = self.settings.writing.smart_quotes;
        let services = Arc::clone(&self.services);
        let summary = {
            let Some(tab) = self.active_tab_model_mut() else {
                return;
            };
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                let prev_cursor = tab.session.cursor;
                let had_prefix = tab.keymap.pending_prefix();
                let outcome = tab.keymap.dispatch(stroke);
                let now_prefix = tab.keymap.pending_prefix();
                let app_cmd = apply_headless_key_outcome(doc, tab, &outcome, smart_quotes);
                let mutated = doc.version() != prev_ver;
                let cursor_moved = tab.session.cursor != prev_cursor;
                let trigger_evaluated = app_cmd.is_none() && (mutated || cursor_moved);
                let trigger = trigger_evaluated
                    .then(|| check_trigger(doc, tab.session.cursor))
                    .flatten();
                tab.active_word_ghost =
                    services.predict_active_ghost(doc, &tab.session, spell_on && trigger.is_none());
                (
                    mutated,
                    tab.doc_id,
                    doc.version(),
                    doc.total_words(),
                    doc.non_empty_block_count(),
                    app_cmd,
                    had_prefix != now_prefix,
                    now_prefix,
                    trigger_evaluated,
                    trigger,
                    tab.last_caret_rect,
                )
            })
        };
        let (
            mutated,
            doc_id,
            version,
            word_count,
            block_count,
            app_cmd,
            prefix_changed,
            now_prefix,
            trigger_evaluated,
            trigger,
            caret_rect,
        ) = summary;
        if let Some(command) = app_cmd {
            let _ = self.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: pane_id.0,
                command,
            }));
        }
        if prefix_changed {
            let _ = self.update(Message::Document(DocumentSignal::StatusChanged {
                pane_id: pane_id.0,
                prefix: now_prefix,
                isearch_query: None,
            }));
        }
        if trigger_evaluated && (trigger.is_some() || self.overlay.is_autocomplete()) {
            let _ = self.update(Message::Document(DocumentSignal::CitationTriggerChanged {
                pane_id: pane_id.0,
                trigger,
                caret_rect,
            }));
        }
        if mutated {
            let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
                pane_id: pane_id.0,
                doc_id,
                version,
                word_count,
                block_count,
            }));
        }
    }

    fn handle_headless_autocomplete_key(&mut self, pane_id: PaneId, stroke: KeyStroke) -> bool {
        let sig = match stroke.key {
            Key::Tab | Key::Enter => {
                DocumentSignal::AcceptCitationAutocomplete { pane_id: pane_id.0 }
            }
            Key::Escape => DocumentSignal::CloseAutocomplete { pane_id: pane_id.0 },
            Key::ArrowDown => DocumentSignal::AutocompleteMove {
                pane_id: pane_id.0,
                delta: 1,
            },
            Key::ArrowUp => DocumentSignal::AutocompleteMove {
                pane_id: pane_id.0,
                delta: -1,
            },
            _ => return false,
        };
        let _ = self.update(Message::Document(sig));
        true
    }

    fn try_accept_active_ghost_headless(&mut self, pane_id: PaneId) -> bool {
        let services = Arc::clone(&self.services);
        let typewriter_scroll = self.settings.typewriter_scroll;
        let Some(tab) = self.active_tab_model_mut() else {
            return false;
        };
        let mutation = accept_active_word_ghost_in_tab(tab, &services, typewriter_scroll);
        if let Some(m) = mutation {
            let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
                pane_id: pane_id.0,
                doc_id: m.doc_id,
                version: m.version,
                word_count: m.word_count,
                block_count: m.block_count,
            }));
            return true;
        }
        false
    }

    /// Returns `(cursor, mark)` of the focused pane's active tab.
    pub fn active_tab_cursor_and_mark(&self) -> Option<(DocPos, Option<DocPos>)> {
        let tab = self.active_tab_model()?;
        Some((tab.session.cursor, tab.session.mark))
    }

    /// Returns any pending chord prefix (`C-x` / `C-c`) on the focused pane's active tab.
    pub fn active_tab_pending_prefix(&self) -> Option<KeyPrefix> {
        let tab = self.active_tab_model()?;
        tab.keymap.pending_prefix()
    }

    /// Returns the kill-ring entries (newest first) of the focused pane's active tab.
    pub fn active_tab_kill_ring(&self) -> Vec<String> {
        self.active_tab_model()
            .map(|t| t.session.kill_ring.entries().iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns the active word completion / autocorrect ghost on the focused pane's active tab.
    pub fn active_tab_word_ghost(&self) -> Option<ActiveWordGhost> {
        self.active_tab_model()
            .and_then(|t| t.active_word_ghost.clone())
    }

    /// Returns `(scroll_y, viewport_height)` of the focused pane's active tab.
    pub fn active_tab_scroll_and_viewport(&self) -> Option<(f64, f32)> {
        let tab = self.active_tab_model()?;
        Some((tab.scroll_y, tab.last_viewport_height))
    }

    /// Returns the active document's block IDs in block-index order.
    pub fn active_doc_block_ids(&self) -> Vec<u64> {
        self.active_document()
            .map(|open| {
                open.doc
                    .read(|buf| (0..buf.block_count()).map(|i| buf.block(i).id).collect())
            })
            .unwrap_or_default()
    }

    /// Returns a copy of the active document's collapsed heading block IDs.
    pub fn active_collapsed_headings_copy(&self) -> BTreeSet<u64> {
        self.active_document()
            .map(|open| (*open.collapsed_headings).clone())
            .unwrap_or_default()
    }

    /// Returns the latest `DocumentMapSource` published for the active document.
    pub fn active_doc_map_source(&self) -> Arc<DocumentMapSource> {
        Arc::clone(&self.doc_map.source)
    }

    /// Returns the active pane's authoritative `DocumentMapCamera`.
    pub fn active_doc_map_camera_snapshot(&self) -> DocumentMapCamera {
        self.active_doc_map_camera()
    }

    /// Returns `(selected_index, candidate_keys)` when unified autocomplete is open.
    pub fn active_autocomplete_snapshot(&self) -> Option<(usize, Vec<String>)> {
        self.overlay
            .as_autocomplete()
            .map(|ac| (ac.selected, ac.snapshot_keys()))
    }

    /// Returns `true` when the Citation Editor modal is open.
    pub fn is_citation_editor_open(&self) -> bool {
        self.overlay.is_citation_editor()
    }

    /// Returns `true` when the Session Timer popover is open.
    pub fn is_session_timer_popover_open(&self) -> bool {
        self.overlay.is_session_timer_popover()
    }

    /// Returns the active pane's ephemeral `FocusFilter` (`None`, `Entity`, or `Flags`).
    pub fn active_focus_filter(&self) -> crate::render_list::FocusFilter {
        self.active_tab_model()
            .map(|t| t.focus_filter.clone())
            .unwrap_or_default()
    }

    /// Returns the effective right drawer rendered for the active document.
    pub fn effective_right_drawer(&self) -> super::RightDrawer {
        self.settings.right_drawer_tab
    }

    /// Returns the active document's `O(1)` screenplay block count.
    pub fn active_doc_script_block_count(&self) -> usize {
        self.active_document()
            .map_or(0, |open| open.doc.read(DocumentBuffer::script_block_count))
    }

    /// Returns `true` when the Kill-Ring Picker modal is open.
    pub fn is_kill_ring_picker_open(&self) -> bool {
        self.overlay.is_kill_ring_picker()
    }

    /// Returns `(query, selected_index, result_count)` while the Unicode/Emoji picker is open.
    pub fn active_unicode_picker_snapshot(&self) -> Option<(String, usize, usize)> {
        let picker = self.overlay.as_unicode_picker()?;
        let count = crate::unicode_picker::rank_unicode_entries(
            &picker.query,
            picker.category,
            crate::unicode_picker::UNICODE_PICKER_MAX_RESULTS,
        )
        .len();
        Some((picker.query.clone(), picker.selected, count))
    }

    /// Returns `true` when the Spotlight Command Palette overlay is open.
    pub fn is_command_palette_open(&self) -> bool {
        self.overlay.is_command_palette()
    }

    /// Returns `true` when the editor right-click context menu is open.
    pub fn is_context_menu_open(&self) -> bool {
        self.overlay.is_context_menu()
    }

    /// Returns the pane and target URL of the currently hovered unfocused link, if any.
    pub fn hovered_link(&self) -> Option<(PaneId, &str)> {
        self.hover.link
            .as_ref()
            .map(|(pid, target)| (*pid, target.as_str()))
    }

    /// Returns the live right-sidebar Library search query string.
    pub fn bookmarks_query_text(&self) -> &str {
        &self.citations_ui.bookmarks_query
    }

    /// Returns the cached current-page hits shown in the right-sidebar Library drawer.
    pub fn bookmarks_page_hits(&self) -> &[folio_cite::SearchHit] {
        &self.citations_ui.bookmarks_page_hits
    }

    /// Overrides the Unix timestamp (seconds) used by Command Palette frecency recording and
    /// ranking so headless stateful property tests run deterministically without wall-clock drift.
    pub fn set_palette_clock_secs(&mut self, now_secs: Option<u64>) {
        self.test_hooks.palette_clock_override = now_secs;
    }

    /// Returns a snapshot of the live `PaletteContext` used for availability and dispatch.
    pub fn command_palette_context_snapshot(&self) -> crate::command_palette::PaletteContext {
        self.palette_context()
    }

    /// Overrides the local calendar date (`YYYY-MM-DD`) used when inferring new Document Metadata.
    pub fn set_today_ymd_for_tests(&mut self, ymd: Option<String>) {
        self.test_hooks.today_ymd_override = ymd;
    }

    /// Returns the active document's singleton `DocumentMetadata` payload if present.
    pub fn active_doc_metadata_snapshot(&self) -> Option<(usize, u64, folio_core::DocumentMetadata)> {
        let doc_id = self.active_doc_id()?;
        let open = self.documents.get(&doc_id)?;
        open.doc.read(|doc| {
            let idx = doc.metadata_block_index()?;
            let blk = doc.block(idx);
            match &blk.data {
                BlockData::DocumentMetadata(meta) => Some((idx, blk.id, (**meta).clone())),
                _ => None,
            }
        })
    }

    /// Returns a clone of the live persisted Command Palette frecency table.
    pub fn command_palette_usage_snapshot(
        &self,
    ) -> std::collections::BTreeMap<String, crate::command_palette::PaletteUsageEntry> {
        self.settings.command_palette_usage.clone()
    }

    pub fn block_type_usage_snapshot(
        &self,
    ) -> std::collections::BTreeMap<String, crate::command_palette::PaletteUsageEntry> {
        self.settings.block_type_usage.clone()
    }

    pub fn settings_snapshot(&self) -> crate::settings::AppSettings {
        self.snapshot_settings()
    }

    /// Returns `(query, selected_index, ranked_matches)` when the Command Palette is open.
    pub fn active_command_palette_snapshot(
        &self,
    ) -> Option<(String, usize, Vec<crate::command_palette::PaletteMatch>)> {
        let palette = self.overlay.as_command_palette()?;
        let ctx = self.palette_context();
        let matches = crate::command_palette::rank_palette_commands(
            &palette.query,
            &ctx,
            &self.settings.command_palette_usage,
            self.palette_now_secs(),
        );
        Some((palette.query.clone(), palette.selected, matches))
    }

    /// Returns the active filter tab inside the right Library drawer.
    pub fn active_library_filter(&self) -> folio_cite::LibraryFilter {
        self.citations_ui.library_filter
    }

    /// Returns the currently selected Settings tab.
    pub fn active_settings_tab(&self) -> super::SettingsTab {
        self.chrome.settings_tab
    }

    /// Returns how many whole blocks are currently selected in the focused pane.
    pub fn active_selected_block_count(&self) -> usize {
        self.active_tab_model()
            .map(|t| t.selected_blocks.len())
            .unwrap_or(0)
    }

    /// Returns `true` when keyboard focus currently belongs to an editor pane rather than a chrome input.
    pub fn is_editor_focused(&self) -> bool {
        self.input.focused_editor_pane.load(Ordering::Acquire) != 0
    }

    /// Returns `true` when the focused pane's live cursor currently sits on an active `[@` citation trigger.
    pub fn active_cursor_has_valid_citation_trigger(&self) -> bool {
        let Some(tab) = self.active_tab_model() else {
            return false;
        };
        let doc_handle = tab.doc.clone();
        let cur = tab.session.cursor;
        doc_handle.read(|buf| check_trigger(buf, cur).is_some())
    }

    /// Returns a copy of the personal dictionary words currently loaded in `SpellWorker`.
    pub fn active_personal_words(&self) -> HashSet<String> {
        (*self.services.spell_worker.personal()).clone()
    }

    /// Returns a copy of the session-ignored words currently loaded in `SpellWorker`.
    pub fn active_session_ignored_words(&self) -> HashSet<String> {
        (*self.services.spell_worker.session_ignore()).clone()
    }

    /// Returns a copy of the cited author surname tokens currently loaded in `SpellWorker`.
    pub fn active_cited_authors(&self) -> HashSet<String> {
        (*self.services.spell_worker.cited_authors()).clone()
    }

    /// Verifies `EditorSession::check_invariants` on every live `LiveTabModel` across all panes.
    /// Runs `WorkspaceLayout::check_invariants()`, verifies `tab_models` matches live workspace
    /// tabs 1-to-1, and checks every open `DocumentBuffer`'s and `UiBlockCache`'s invariants.
    pub fn check_internal_invariants(&self) {
        self.workspace.check_invariants();
        self.check_integrations_invariants();
        let live_tabs: std::collections::HashSet<crate::workspace::TabId> = self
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
        assert_eq!(
            self.tab_models.len(),
            live_tabs.len(),
            "tab_models map leaked or missed tabs relative to workspace"
        );
        for tid in &live_tabs {
            assert!(
                self.tab_models.contains_key(tid),
                "workspace tab {tid:?} missing LiveTabModel"
            );
        }
        for open in self.documents.values() {
            open.doc.read(DocumentBuffer::check_invariants);
            assert_eq!(
                open.dirty,
                open.autosave_state.is_dirty(),
                "OpenDocument {:?} dirty flag out of sync with autosave_state {:?}",
                open.id,
                open.autosave_state
            );
        }
        let mut live_paths = std::collections::HashSet::new();
        let mut live_untitled_slots = std::collections::HashSet::new();
        for doc_id in self.live_open_doc_ids() {
            if let Some(open) = self.documents.get(&doc_id) {
                if let Some(ref p) = open.path {
                    let canon = std::fs::canonicalize(p).unwrap_or_else(|_| p.clone());
                    assert!(
                        live_paths.insert(canon.clone()),
                        "duplicate live OpenDocument for canonical path {}",
                        canon.display()
                    );
                }
                if let Some(ref slot) = open.untitled_slot {
                    assert!(
                        live_untitled_slots.insert(slot.clone()),
                        "duplicate live OpenDocument for untitled slot {slot}"
                    );
                }
                assert!(
                    open.sidecar.is_empty()
                        || open.path.is_some()
                        || open.untitled_slot.is_some(),
                    "live OpenDocument {:?} has non-empty sidecar without path or untitled_slot",
                    open.id
                );
            }
        }
        for pid in self.workspace.pane_ids() {
            for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                if let Some(open) = self.documents.get(&tab.doc_id) {
                    assert_eq!(
                        tab.save_state,
                        open.autosave_state.tab_save_state(),
                        "TabEntry {:?} save_state out of sync with OpenDocument {:?}",
                        tab.tab_id,
                        open.id
                    );
                }
            }
        }
        if let Some(palette) = self.overlay.as_command_palette() {
            let count = crate::command_palette::rank_palette_commands(
                &palette.query,
                &self.palette_context(),
                &self.settings.command_palette_usage,
                self.palette_now_secs(),
            )
            .len();
            assert!(
                (count == 0 && palette.selected == 0) || palette.selected < count,
                "CommandPaletteState::selected ({}) out of bounds for {count} matches",
                palette.selected
            );
        }
        if let Some((_, hb)) = self.hover.block {
            assert!(
                hb.insert_edge != crate::render_list::BlockInsertEdge::Top || hb.rect.block_idx == 0,
                "HoverState::block has Top insert_edge on non-zero block {}",
                hb.rect.block_idx
            );
        }
        for (tid, tab) in &self.tab_models {
            if let Some((idx, edge)) = tab.hovered_block {
                assert!(
                    edge != crate::render_list::BlockInsertEdge::Top || idx == 0,
                    "LiveTabModel {tid:?} has Top insert_edge on non-zero block {idx}"
                );
            }
        }
        self.services.check_invariants();
    }

    pub fn check_all_tab_session_invariants(&self) {
        for tab in self.tab_models.values() {
            let doc_handle = tab.doc.clone();
            doc_handle.read(|buf| tab.session.check_invariants(buf));
        }
    }

    fn pane_frame_params(
        &self,
        pane_id: PaneId,
        tab: &crate::doc_widget::LiveTabModel,
        viewport_w: f32,
        viewport_h: f32,
    ) -> DocumentFrameParams {
        let labels_epoch = self.services.citation_cache.labels_epoch();
        let is_focused = self.workspace.focused_pane == pane_id;
        DocumentFrameParams {
            viewport_width: viewport_w.max(1.0),
            viewport_height: viewport_h.max(1.0),
            scroll_y: tab.scroll_y,
            scale_factor: 1.0,
            theme: self.settings.theme,
            surface: PaneSurface::Paper,
            typo: self.typo.clone(),
            raster_mode: self.settings.raster_mode,
            focus_dimming: self.settings.focus_dimming,
            focus_filter: tab.focus_filter.clone(),
            typewriter_scroll: self.settings.typewriter_scroll,
            show_page_breaks: self.settings.canvas_guides.show_page_breaks,
            ime_preedit: None,
            show_caret: is_focused
                && self.input.focused_editor_pane.load(Ordering::Acquire) == pane_id.0,
            drop_indicator_y: None,
            dragging_block: None,
            selected_blocks: tab.selected_blocks.clone(),
            image_dimensions: HashMap::new(),
            labels_epoch,
            spell: SpellFrameParams {
                cache: Some(Arc::clone(&self.services.spell_cache)),
                dict_epoch: self.services.spell_worker.dict_epoch(),
                enabled: self.settings.spellcheck_enabled,
                focused_issue: is_focused
                    .then(|| self.spelling.focused_issue.clone())
                    .flatten(),
                active_ghost: None,
            },
            search_highlights: {
                let ov = self.services.search_highlights.load_full();
                (ov.doc_id == tab.doc_id && !ov.is_empty()).then_some(ov)
            },
            metadata_card_height_px: tab
                .doc
                .read(|doc| self.metadata_card_height_for_doc(crate::workspace::DocId(tab.doc_id), doc)),
            screenplay_page_breaks: self
                .screenplay_page_breaks_for_doc(crate::workspace::DocId(tab.doc_id)),
        }
    }

    fn with_pane_render_ctx<R, F>(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
        f: F,
    ) -> Option<R>
    where
        F: FnOnce(
            &mut folio_core::DocumentBuffer,
            &crate::doc_widget::LiveTabModel,
            &mut folio_typo::ParagraphLayoutEngine,
            &mut folio_typo::GlyphAtlas,
            &DocumentFrameParams,
            &dyn Fn(&[folio_core::CitationToken]) -> Option<String>,
        ) -> R,
    {
        let active_entry = self.workspace.active_tab_of(pane_id)?;
        let tab = self.tab_models.get(&active_entry.tab_id)?;
        let mut layout_engine = self.services.layout.lock().ok()?;
        let mut atlas = self.services.atlas.0.lock().ok()?;
        let labels = self.services.citation_labels_for_doc(tab.doc_id);
        let params = self.pane_frame_params(pane_id, tab, viewport_w, viewport_h);
        let resolve = |items: &[folio_core::CitationToken]| resolve_citation_label(items, &labels);
        Some(tab.doc.edit(EditOrigin::DerivedLayout, |doc| {
            f(doc, tab, &mut layout_engine, &mut atlas, &params, &resolve)
        }))
    }

    /// Renders `pane_id` through the real shared `UiBlockCache`, `SharedSpellCache`, and
    /// `SharedCitationCache`, returning the prepared frame for differential cache checking.
    pub fn render_pane_frame(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<PreparedDocumentFrame> {
        self.with_pane_render_ctx(
            pane_id,
            viewport_w,
            viewport_h,
            |doc, tab, layout_engine, atlas, params, resolve| {
                build_document_frame_with_citations(
                    doc,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas,
                        block_cache: &self.services.block_cache,
                    },
                    params,
                    CitationFrameCtx {
                        doc_id: tab.doc_id,
                        cache: Some(&self.services.citation_cache),
                        resolve,
                    },
                )
            },
        )
    }

    /// Renders `pane_id` twice on identical copies of its `DocumentBuffer`: once through the real
    /// shared `UiBlockCache` + `GlyphAtlas`, and once through a fresh uncached `UiBlockCache` +
    /// `GlyphAtlas`. Any cross-document generation collision or stale cached quad immediately
    /// causes `(cached, uncached)` to diverge!
    pub fn render_pane_cached_vs_uncached(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<(PreparedDocumentFrame, PreparedDocumentFrame)> {
        self.with_pane_render_ctx(
            pane_id,
            viewport_w,
            viewport_h,
            |doc, tab, layout_engine, atlas, params, resolve| {
                let make_cite_ctx = || CitationFrameCtx {
                    doc_id: tab.doc_id,
                    cache: Some(&self.services.citation_cache),
                    resolve,
                };
                // Pass 1: warm the shared UiBlockCache and settle height estimates on the live buffer.
                let _ = build_document_frame_with_citations(
                    doc,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas,
                        block_cache: &self.services.block_cache,
                    },
                    params,
                    make_cite_ctx(),
                );

                // Pass 2 & 3: compare shared-cache render vs brand-new uncached render on IDENTICAL
                // DocumentBuffer snapshots so height-estimate drift in lookahead blocks cannot create
                // false divergence while any real cache bug diverges immediately.
                let mut doc_cached = doc.clone();
                let mut doc_uncached = doc.clone();
                let cached = build_document_frame_with_citations(
                    &mut doc_cached,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas,
                        block_cache: &self.services.block_cache,
                    },
                    params,
                    make_cite_ctx(),
                );
                let mut fresh_atlas = folio_typo::GlyphAtlas::new(2048, 2048);
                let fresh_cache = UiBlockCache::new();
                let uncached = build_document_frame_with_citations(
                    &mut doc_uncached,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas: &mut fresh_atlas,
                        block_cache: &fresh_cache,
                    },
                    params,
                    make_cite_ctx(),
                );
                (cached, uncached)
            },
        )
    }

    /// Captures a read-only snapshot of observable UI state for stateful model-checking tests.
    pub fn inspect_ui_state(&self) -> FolioUiSnapshot {
        let panes = self
            .workspace
            .pane_rects()
            .into_iter()
            .map(|(pid, rect)| {
                let tab_slice = self.workspace.tabs_of(pid).unwrap_or(&[]);
                let tabs = tab_slice
                    .iter()
                    .map(|t| (t.title.clone(), t.is_dirty()))
                    .collect();
                let tab_save_states = tab_slice
                    .iter()
                    .map(|t| (t.tab_id, t.save_state))
                    .collect();
                let active_tab = self.workspace.active_tab_index_of(pid).unwrap_or(0);
                PaneSnapshot {
                    pane_id: pid,
                    rect,
                    tabs,
                    tab_save_states,
                    active_tab,
                }
            })
            .collect();
        let active_doc = self.active_document();
        let (active_doc_blocks, active_doc_block_ids, active_doc_block_annotations) = active_doc
            .map(|d| {
                d.doc.read(|buf| {
                    let mut blocks = Vec::with_capacity(buf.block_count());
                    let mut ids = Vec::with_capacity(buf.block_count());
                    let mut annotations = Vec::with_capacity(buf.block_count());
                    for i in 0..buf.block_count() {
                        let b = buf.block(i);
                        blocks.push((b.data.block_type(), b.data.editable_text().into_owned()));
                        ids.push(b.id);
                        annotations.push(buf.block_annotations_or_empty(b.id).clone());
                    }
                    (blocks, ids, annotations)
                })
            })
            .unwrap_or_default();
        FolioUiSnapshot {
            panes,
            focused_pane: self.workspace.focused_pane,
            is_single_pane: self.workspace.is_single_pane(),
            active_doc_id: active_doc.map(|d| d.id),
            active_doc_title: active_doc.map(|d| d.title.clone()),
            active_doc_path: active_doc.and_then(|d| d.path.clone()),
            active_doc_dirty: active_doc.is_some_and(|d| d.dirty),
            active_doc_save_state: active_doc
                .map_or(folio_core::TabSaveState::Clean, |d| {
                    d.autosave_state.tab_save_state()
                }),
            active_doc_blocks,
            active_doc_block_ids,
            active_doc_block_annotations,
            active_doc_word_count: active_doc.map_or(0, |d| d.word_count),
            active_doc_paragraph_count: active_doc.map_or(0, |d| d.paragraph_count),
            active_scroll_percent: self
                .active_tab_model()
                .map(crate::doc_widget::LiveTabModel::progress_percent)
                .unwrap_or(0),
            words_typed_today: self.words_typed_today,
            active_doc_citation_style: active_doc.map(|d| d.citation_style),
            active_doc_placement: active_doc.map(|d| d.placement),
            active_doc_has_custom_citations: active_doc
                .is_some_and(|d| d.has_custom_citation_settings),
            active_doc_headings: active_doc
                .map(|d| {
                    d.headings
                        .iter()
                        .map(|h| (h.level, h.title.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            default_citation_style: self.settings.citation_style,
            default_placement: self.settings.placement,
            panels: PanelSettings {
                outline_open: self.settings.panels.outline_open,
                right_panel_open: self.settings.panels.right_panel_open,
            },
            left_drawer_tab: self.settings.left_drawer_tab,
            right_drawer_tab: self.settings.right_drawer_tab,
            overlays: OverlaySnapshot {
                settings_open: self.overlay.is_settings(),
                file_menu_open: self.overlay.is_file_menu(),
                is_dragging_tab: self.drag.is_tab(),
            },
            settings_tab: self.chrome.settings_tab,
            file_menu_sub: self.overlay.file_menu_submenu(),
            recent_files: self.settings.recent_files.clone(),
            spell_issue_count: if self.settings.spellcheck_enabled {
                self.services.spell_cache.doc_issues().len()
            } else {
                0
            },
            spell_issues: if self.settings.spellcheck_enabled {
                self.services
                    .spell_cache
                    .doc_issues()
                    .iter()
                    .map(|i| (i.block, i.raw_range.clone(), i.word.clone()))
                    .collect()
            } else {
                Vec::new()
            },
            status_toast: self.status_toast.clone(),
            persisted_settings: self.snapshot_settings(),
        }
    }

    /// Returns the fresh independent headings extracted directly from the active document buffer.
    pub fn recompute_active_headings(&self) -> Vec<(u8, String)> {
        self.active_document()
            .map(|d| {
                d.doc.read(|buf| {
                    extract_headings(buf)
                        .into_iter()
                        .map(|h| (h.level, h.title))
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    /// Recomputes every `(block_idx, raw_range, word)` spelling + script-lint issue directly from
    /// the active `DocumentBuffer`, bypassing `SharedSpellCache`, as an independent differential oracle.
    pub fn recompute_active_spell_issues(&self) -> Vec<(usize, std::ops::Range<usize>, String)> {
        if !self.settings.spellcheck_enabled {
            return Vec::new();
        }
        let Some(open) = self.active_document() else {
            return Vec::new();
        };
        let dict_empty = self.services.spell_dict.is_empty();
        let personal = self.services.spell_worker.personal();
        let ignore = self.services.spell_worker.session_ignore();
        let authors = self.services.spell_worker.cited_authors();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        open.doc.read(|buf| {
            let snap = buf.snapshot();
            let mut script_by_block: HashMap<usize, Vec<folio_spell::DocSpellIssue>> =
                HashMap::new();
            for issue in folio_spell::compute_script_lints_uncached(&snap) {
                script_by_block.entry(issue.block).or_default().push(issue);
            }
            let mut out = Vec::new();
            for idx in 0..buf.block_count() {
                let dict_spans = if dict_empty {
                    Vec::new()
                } else {
                    folio_spell::check_block_spelling(
                        &buf.block(idx).data,
                        &self.services.spell_dict,
                        &ctx,
                    )
                    .0
                };
                let script_issues = script_by_block.remove(&idx).unwrap_or_default();
                merge_block_spell_and_script_issues(idx, dict_spans, &script_issues, &mut out);
            }
            out
        })
    }
}

fn spell_issue_sort_rank(kind: folio_spell::SpellIssueKind) -> u8 {
    use folio_spell::{ScriptLintKind, SpellIssueKind};
    match kind {
        SpellIssueKind::Spelling => 0,
        SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue) => 1,
        SpellIssueKind::ScriptLint(ScriptLintKind::OrphanParenthetical) => 2,
        SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift) => 3,
        SpellIssueKind::ScriptLint(ScriptLintKind::ConsecutiveSpaces) => 4,
    }
}

fn is_shadowed_by_script_lint(
    sp: &folio_spell::SpellSpan,
    script_issues: &[folio_spell::DocSpellIssue],
) -> bool {
    let drift = folio_spell::SpellIssueKind::ScriptLint(
        folio_spell::ScriptLintKind::SpeakerCasingDrift,
    );
    script_issues.iter().any(|lint| {
        lint.raw_range == sp.raw_range
            || (lint.kind == drift
                && lint.raw_range.start < sp.raw_range.end
                && sp.raw_range.start < lint.raw_range.end)
    })
}

fn merge_block_spell_and_script_issues(
    idx: usize,
    dict_spans: Vec<folio_spell::SpellSpan>,
    script_issues: &[folio_spell::DocSpellIssue],
    out: &mut Vec<(usize, std::ops::Range<usize>, String)>,
) {
    if script_issues.is_empty() {
        for sp in dict_spans {
            out.push((idx, sp.raw_range, sp.word));
        }
        return;
    }
    let mut merged: Vec<(std::ops::Range<usize>, String, folio_spell::SpellIssueKind)> =
        script_issues
            .iter()
            .map(|i| (i.raw_range.clone(), i.word.clone(), i.kind))
            .collect();
    for sp in dict_spans {
        if !is_shadowed_by_script_lint(&sp, script_issues) {
            merged.push((sp.raw_range, sp.word, sp.kind));
        }
    }
    merged.sort_by_key(|(r, _, k)| (r.start, r.end, spell_issue_sort_rank(*k)));
    merged.dedup_by(|a, b| a.0 == b.0 && a.2 == b.2);
    for (range, word, _) in merged {
        out.push((idx, range, word));
    }
}

fn apply_headless_key_outcome(
    doc: &mut DocumentBuffer,
    tab: &mut crate::doc_widget::LiveTabModel,
    outcome: &KeyOutcome,
    smart_quotes: bool,
) -> Option<EditorCommand> {
    match outcome {
        KeyOutcome::InsertText(s) => {
            insert_typed_text_at_cursor(doc, tab, s, smart_quotes);
            None
        }
        KeyOutcome::Command(cmd) => {
            let cur = doc.clamp_pos(tab.session.cursor);
            if matches!(
                doc.block(cur.block).data,
                BlockData::BibliographyEntry { .. }
            ) && is_buffer_mutating_command(*cmd)
            {
                return None;
            }
            match tab.session.execute(doc, *cmd) {
                CommandEffect::AppAction(app_cmd) => Some(app_cmd),
                CommandEffect::Handled | CommandEffect::CopiedToClipboard(_) => None,
            }
        }
        KeyOutcome::PendingPrefix(_) | KeyOutcome::Unhandled => None,
    }
}
