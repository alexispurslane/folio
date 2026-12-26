//! Headless simulation and differential oracle helpers for `FolioApp` tests and PBT.

use super::citations_ops::StoreWriteOp;
use super::update_actions::{forget_domain_blocking, forget_url_blocking};
use super::{FolioApp, LibraryIndexUpdate, Message};
use crate::doc_map::{DocumentMapCamera, DocumentMapSource};
use crate::doc_widget::{
    DocumentSignal, accept_active_word_ghost_in_tab, check_trigger, insert_typed_text_at_cursor,
    is_buffer_mutating_command,
};
use crate::render_list::{
    CitationFrameCtx, DocumentFrameParams, FrameRenderResources, PaneSurface,
    PreparedDocumentFrame, SpellFrameParams, UiBlockCache, build_document_frame_with_citations,
};
use crate::workspace::PaneId;
use folio_cite::normalize_domain;
use folio_core::{
    BlockData, CommandEffect, DocPos, DocumentBuffer, EditOrigin, EditorCommand, Key, KeyOutcome,
    KeyPrefix, KeyStroke, Modifiers, resolve_citation_label,
};
use folio_spell::ActiveWordGhost;
use iced::Task;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl FolioApp {
    /// Opens `path` as a new tab in the currently focused pane (headless helper matching File -> Open).
    pub fn open_file_in_focused_pane(&mut self, path: PathBuf) -> Task<Message> {
        let pane = self.workspace.focused_pane;
        self.open_path_in_pane(pane, path)
    }

    /// Seeds visible link rectangles on the active tab model for headless simulator click/hover tests.
    pub fn set_visible_links_for_tests(&mut self, links: Vec<crate::render_list::VisibleLinkRect>) {
        if let Some(tab) = self.active_tab_model_mut() {
            tab.clear_shared_drawn_geometry();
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
            tab.clear_shared_drawn_geometry();
            tab.visible_blocks = Arc::from(blocks);
            tab.last_viewport_width = vp_w;
            tab.last_viewport_height = vp_h;
        }
    }

    /// Resolves the image, video, and metadata overlay rects that `view()` uses for the active tab.
    pub fn resolved_overlays_for_active_tab(
        &self,
    ) -> (
        Vec<crate::render_list::VisibleImageRect>,
        Vec<crate::render_list::VisibleVideoRect>,
        Option<crate::render_list::VisibleMetadataRect>,
    ) {
        let Some(tab) = self.active_tab_model() else {
            return (Vec::new(), Vec::new(), None);
        };
        let (images, videos) = self.visible_media_for_tab(tab);
        let meta = self.visible_metadata_for_tab(tab).map(|(rect, _)| rect);
        (images, videos, meta)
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
        } else if self.overlay.is_autocomplete()
            && new_cursor != cursor
            && doc_handle.read(|buf| check_trigger(buf, new_cursor).is_none())
        {
            self.overlay.close_autocomplete();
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
        let pane_id = self.workspace.focused_pane;
        if matches!(
            self.route_transclusion_edit_at(pane_id, block_idx, byte_offset, |tbuf, tpos| {
                let out = tbuf.replace_range(tpos..tpos, snippet, tpos);
                Some((out.new_cursor, None))
            }),
            super::transclusion_ops::TransclusionRouteOutcome::Handled { .. }
        ) {
            return;
        }
        self.apply_active_pane_edit(true, false, |buf, _| {
            if block_idx >= buf.block_count()
                || matches!(
                    buf.block(block_idx).data,
                    BlockData::Divider
                        | BlockData::Table { .. }
                        | BlockData::Image { .. }
                        | BlockData::Video { .. }
                        | BlockData::Transclusion { .. }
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
        let pane_id = self.workspace.focused_pane;
        if matches!(
            self.route_transclusion_edit_at(pane_id, block_idx, byte_offset, |tbuf, tpos| {
                let out = tbuf.smart_enter(tpos, None);
                Some((out.new_cursor, None))
            }),
            super::transclusion_ops::TransclusionRouteOutcome::Handled { .. }
        ) {
            return;
        }
        self.apply_active_pane_edit(true, false, |buf, _| {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.smart_enter(pos, None))
        });
    }

    /// Invokes `DocumentBuffer::smart_backspace` at `(block_idx, byte_offset)` in the active
    /// document and routes `DocumentSignal::DocumentMutated` identically to pressing Backspace.
    pub fn press_backspace_at(&mut self, block_idx: usize, byte_offset: usize) {
        let pane_id = self.workspace.focused_pane;
        if matches!(
            self.route_transclusion_edit_at(pane_id, block_idx, byte_offset, |tbuf, tpos| {
                let out = tbuf.smart_backspace(tpos, None);
                Some((out.new_cursor, None))
            }),
            super::transclusion_ops::TransclusionRouteOutcome::Handled { .. }
        ) {
            return;
        }
        self.apply_active_pane_edit(true, true, |buf, _| {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.smart_backspace(pos, None))
        });
    }

    /// Reorders `indices` (single or multi-block, contiguous or non-contiguous) to `target_gap`
    /// Starts and hovers a block drag over `target_gap` (`0..=block_count`) without releasing,
    /// so tests can inspect active drag state (such as invalid drop indicators).
    pub fn hover_block_drag_at_gap_in_active_pane(&mut self, indices: &[usize], target_gap: usize) {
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
            if sorted.len() > 1 {
                for &idx in &sorted {
                    tab.selected_blocks.insert(idx);
                }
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
    }

    /// Returns whether the currently active block drag is hovering over an invalid drop gap.
    pub fn active_block_drag_drop_invalid_for_tests(&self) -> Option<bool> {
        self.drag.as_block().map(|d| d.drop_indicator.is_some_and(|ind| ind.invalid))
    }
    /// Returns the currently active block drag's canonical drop gap index, if any.
    pub fn active_block_drag_drop_idx_for_tests(&self) -> Option<usize> {
        self.drag.as_block().map(|d| d.drop_idx)
    }

    /// Drags one or more blocks (`indices`) in the focused pane's active document to `target_gap`
    /// (`0..=block_count`) through the real UI drag state machine:
    /// `BlockGripperPress` -> `BlockDragMove` -> `BlockDragRelease` -> `commit_block_drag_move`.
    pub fn drag_blocks_to_gap_in_active_pane(&mut self, indices: &[usize], target_gap: usize) {
        self.hover_block_drag_at_gap_in_active_pane(indices, target_gap);
        if self.drag.as_block().is_some() {
            let _ = self.update(Message::BlockDragRelease);
        }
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
            self.clear_block_hover();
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

    /// Non-blocking drain returning queued coalesced `WorkerEvent`s without dispatching them.
    pub fn take_queued_worker_events_sync(&self) -> Vec<super::WorkerEvent> {
        self.worker_events_stream.try_drain_coalesced()
    }

    /// Returns `true` if a decoded favicon handle is cached for `domain`.
    pub fn has_favicon_handle(&self, domain: &str) -> bool {
        self.citations_ui.favicon_handles.contains_key(domain)
    }

    /// Returns `true` if `domain` is cached as having no available favicon.
    pub fn is_favicon_missing(&self, domain: &str) -> bool {
        self.citations_ui.favicon_missing.contains(domain)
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
            || self.services.file_sync_worker.has_pending_work()
            || self.services.transclusion_worker.has_pending_work()
            || self.services.height_worker.has_pending_work()
    }

    /// Returns `true` when any persistent `TreeWriteback` is queued waiting for `WritebackReady`.
    pub fn has_pending_writebacks(&self) -> bool {
        self.services.index_hub.has_pending_writebacks()
    }

    /// Deterministically waits for active spellcheck, search, citation, and queued writeback
    /// passes to finish and routes every queued `WorkerEvent` through `Message::Worker`.
    pub fn flush_background_workers_sync(&mut self) {
        let timeout_secs = if std::env::var("FOLIO_PBT_SHRINK_ITERS").as_deref() == Ok("0")
            || std::env::var("FOLIO_MUTATION_TESTING").as_deref() == Ok("1")
        {
            3
        } else {
            30
        };
        let deadline = crate::platform::Instant::now() + crate::platform::Duration::from_secs(timeout_secs);
        while crate::platform::Instant::now() < deadline {
            let mut spins = 0u32;
            while crate::platform::Instant::now() < deadline {
                let busy = self.has_pending_background_workers()
                    || !self.media.image_loading.is_empty()
                    || !self.media.video_loading.is_empty()
                    || !self.media.file_loading.is_empty()
                    || self.media.focus_filter_in_flight.is_some();
                if !busy {
                    break;
                }
                crate::platform::spin_or_sleep_1ms(&mut spins);
                if !self.media.image_loading.is_empty()
                    || !self.media.video_loading.is_empty()
                    || !self.media.file_loading.is_empty()
                    || self.media.focus_filter_in_flight.is_some()
                {
                    let _ = self.drain_worker_events_sync();
                }
                if crate::platform::is_web_platform() {
                    break;
                }
            }
            let drained = self.drain_worker_events_sync();
            let pending_writebacks = self.services.index_hub.has_pending_writebacks();
            let pending_events = self.worker_events_stream.has_pending_events();
            if !self.has_pending_background_workers()
                && self.media.image_loading.is_empty()
                && self.media.video_loading.is_empty()
                && self.media.file_loading.is_empty()
                && self.media.focus_filter_in_flight.is_none()
                && !pending_writebacks
                && !pending_events
            {
                return;
            }
            if drained == 0 && pending_writebacks && !pending_events {
                crate::platform::yield_now();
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
        self.sync_selection_toolbar_on_change();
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
            tab.resume_typewriter();
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                let prev_cursor = tab.session.cursor;
                let had_prefix = tab.keymap.pending_prefix();
                let outcome = tab.keymap.dispatch(stroke);
                let now_prefix = tab.keymap.pending_prefix();
                let (app_cmd, copied_text) =
                    apply_headless_key_outcome(doc, tab, &outcome, smart_quotes);
                let mutated = doc.version() != prev_ver;
                let cursor_moved = tab.session.cursor != prev_cursor;
                let trigger_evaluated = app_cmd.is_none() && (mutated || cursor_moved);
                let trigger = trigger_evaluated
                    .then(|| check_trigger(doc, tab.session.cursor))
                    .flatten();
                tab.active_word_ghost =
                    services.predict_active_ghost(doc, &tab.session, spell_on && trigger.is_none());
                (
                    mutated, tab.doc_id, doc.version(), doc.total_words(),
                    doc.non_empty_block_count(), app_cmd, copied_text,
                    had_prefix != now_prefix, now_prefix, trigger_evaluated,
                    trigger, tab.current_caret_rect(),
                )
            })
        };
        let (
            mutated, doc_id, version, word_count, block_count, app_cmd,
            copied_text, prefix_changed, now_prefix, trigger_evaluated, trigger, caret_rect,
        ) = summary;
        if let Some(text) = copied_text {
            self.clipboard.record_text_copy(&text);
        }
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
        if trigger_evaluated {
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
        let preference_on = self.settings.typewriter_scroll;
        let Some(tab) = self.active_tab_model_mut() else {
            return false;
        };
        tab.resume_typewriter();
        let typewriter_scroll = tab.typewriter_engaged(preference_on);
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
        self.active_tab_model()?.keymap.pending_prefix()
    }

    /// Returns the kill-ring entries (newest first) of the focused pane's active tab.
    pub fn active_tab_kill_ring(&self) -> Vec<String> {
        self.active_tab_model()
            .map(|t| t.session.kill_ring.entries().iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Returns the active word completion / autocorrect ghost on the focused pane's active tab.
    pub fn active_tab_word_ghost(&self) -> Option<ActiveWordGhost> {
        self.active_tab_model().and_then(|t| t.active_word_ghost.clone())
    }

    /// Returns the last rendered pane-local bounding rect of the active inline word ghost.
    pub fn active_tab_word_ghost_rect(&self) -> Option<folio_typo::Rect> {
        self.active_tab_model().and_then(|t| t.word_ghost_rect)
    }

    /// Returns whether the focused pane's active tab is typewriter-suspended.
    pub fn active_tab_typewriter_suspended(&self) -> bool {
        self.active_tab_model().is_some_and(|t| t.typewriter_suspended)
    }

    /// Returns `(scroll_y, viewport_height)` of the focused pane's active tab.
    pub fn active_tab_scroll_and_viewport(&self) -> Option<(f64, f32)> {
        let tab = self.active_tab_model()?;
        Some((tab.scroll_y, tab.last_viewport_height))
    }

    /// Returns the active document's block IDs in block-index order.
    pub fn active_doc_block_ids(&self) -> Vec<u64> {
        self.active_document()
            .map(|open| open.doc.read(|buf| (0..buf.block_count()).map(|i| buf.block(i).id).collect()))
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

    /// Returns how many times `MetadataEditorsCache` was reconstructed for metadata cards.
    pub fn metadata_editor_rebuild_count(&self) -> u64 {
        self.media.metadata_editor_rebuilds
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

    /// Returns `(block_text, raw_range)` when the open popup is a slash-command popup, where
    /// `block_text` is the full text of the trigger's block and `raw_range` is the byte range of
    /// its `/query` text.
    pub fn active_slash_trigger_text(&self) -> Option<(String, std::ops::Range<usize>)> {
        let ac = self.overlay.as_autocomplete()?;
        if !matches!(ac.trigger, super::AutocompleteTrigger::Slash { .. }) {
            return None;
        }
        let tab = self.active_tab_model()?;
        let block_idx = ac.trigger.block_idx();
        let text = tab.doc.read(|doc| {
            (block_idx < doc.block_count()).then(|| doc.block_text(block_idx).to_string())
        })?;
        Some((text, ac.trigger.raw_range()))
    }

    /// Returns `true` when the Citation Editor modal is open.
    pub fn is_citation_editor_open(&self) -> bool {
        matches!(self.overlay, super::ActiveOverlay::CitationEditor(_))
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
        matches!(self.overlay, super::ActiveOverlay::KillRingPicker(_))
    }

    /// Returns `(query, selected_index, result_count)` while the Unicode/Emoji picker is open.
    pub fn active_unicode_picker_snapshot(&self) -> Option<(String, usize, usize)> {
        let picker = self.overlay.as_unicode_picker()?;
        Some((
            picker.query.clone(),
            picker.selected,
            picker.cached_matches.len(),
        ))
    }

    /// Returns the stored viewport `scroll_y` offset of the open Unicode/Emoji picker, if any.
    pub fn active_unicode_picker_scroll_y(&self) -> Option<f32> {
        self.overlay.as_unicode_picker().map(|p| p.scroll_y)
    }

    /// Returns `true` when the Spotlight Command Palette overlay is open.
    pub fn is_command_palette_open(&self) -> bool {
        self.overlay.is_command_palette()
    }

    /// Returns `true` when the editor right-click context menu is open.
    pub fn is_context_menu_open(&self) -> bool {
        matches!(self.overlay, super::ActiveOverlay::ContextMenu(_))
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

    /// Overrides whether local desktop browser SQLite archive settings are supported in tests.
    pub fn set_local_browser_archive_supported_for_tests(&mut self, supported: Option<bool>) {
        self.test_hooks.local_browser_archive_override = supported;
        self.sync_local_browser_watcher();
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

    /// Returns `true` when the focused pane's live cursor currently sits on any active autocomplete trigger (citation, entity, screenplay or slash).
    pub fn active_cursor_has_valid_autocomplete_trigger(&self) -> bool {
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
    /// Runs `WorkspaceLayout::check_invariants()`, verifies `tab_models` and `documents` match
    /// live workspace tabs 1-to-1, and checks per-doc/per-pane stores and cache caps.
    pub fn check_internal_invariants(&self) {
        self.workspace.check_invariants();
        self.motion.check_invariants();
        assert!(self.chrome.safe_insets.is_valid(), "invalid safe_insets {:?}", self.chrome.safe_insets);
        self.check_integrations_invariants();
        self.check_workspace_doc_bijection_invariants();
        self.check_document_durability_invariants();
        self.check_media_and_cache_invariants();
        assert!(
            !self.overlay.blocks_editor_keyboard() || !self.is_editor_focused(),
            "keyboard-blocking overlay must clear focused_editor_pane"
        );
        assert!(
            self.overlay.is_settings() || !self.overlay.is_settings_compact_detail_open(),
            "settings compact detail state must stay unrepresentable when Settings is closed"
        );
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

    fn check_workspace_doc_bijection_invariants(&self) {
        let live_panes: std::collections::HashSet<PaneId> =
            self.workspace.pane_ids().into_iter().collect();
        let mut live_tabs = std::collections::HashSet::new();
        let mut live_docs = std::collections::HashSet::new();
        for &pid in &live_panes {
            for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                live_tabs.insert(tab.tab_id);
                live_docs.insert(tab.doc_id);
            }
        }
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
        assert_eq!(
            self.documents.len(),
            live_docs.len(),
            "documents map leaked or missed documents relative to live workspace tabs"
        );
        for doc_id in &live_docs {
            assert!(
                self.documents.contains_key(doc_id),
                "live workspace doc {doc_id:?} missing OpenDocument"
            );
        }
        if let Ok(tags) = self.services.doc_usage_tags.read() {
            for &raw_id in tags.keys() {
                assert!(
                    live_docs.contains(&crate::workspace::DocId(raw_id)),
                    "doc_usage_tags leaked closed doc {raw_id}"
                );
            }
        }
        for &doc_id in self.media.metadata_editors.keys() {
            assert!(
                live_docs.contains(&doc_id),
                "metadata_editors leaked closed doc {doc_id:?}"
            );
        }
        for &doc_id in self.media.metadata_secondary_expanded.keys() {
            assert!(
                live_docs.contains(&doc_id),
                "metadata_secondary_expanded leaked closed doc {doc_id:?}"
            );
        }
        for &(tab_id, _) in self.media.video_players.keys() {
            assert!(
                live_tabs.contains(&tab_id),
                "video_players leaked closed tab {tab_id:?}"
            );
        }
        for &(tab_id, _) in self.media.video_block_hints.keys() {
            assert!(
                live_tabs.contains(&tab_id),
                "video_block_hints leaked closed tab {tab_id:?}"
            );
        }
        if let Some((doc_id, _, _)) = self.doc_map.key {
            assert!(
                live_docs.contains(&doc_id),
                "doc_map.key leaked closed doc {doc_id:?}"
            );
        }
        if let Ok(cpu_cache) = self.services.cpu_doc_cache.lock() {
            assert!(
                cpu_cache.all_panes_satisfy(|pid| live_panes.contains(&PaneId(pid))),
                "cpu_doc_cache leaked closed pane strip cache"
            );
        }
    }

    fn check_document_durability_invariants(&self) {
        let mut live_paths = std::collections::HashSet::new();
        let mut live_untitled_slots = std::collections::HashSet::new();
        for open in self.documents.values() {
            open.doc.read(DocumentBuffer::check_invariants);
            assert_eq!(
                open.dirty,
                open.autosave_state.is_dirty(),
                "OpenDocument {:?} dirty flag out of sync with autosave_state {:?}",
                open.id,
                open.autosave_state
            );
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
    }

    fn check_media_and_cache_invariants(&self) {
        assert!(
            self.media.image_cache.len() <= super::MediaState::MAX_CACHED_IMAGES,
            "image_cache exceeded cap ({})",
            self.media.image_cache.len()
        );
        assert!(
            self.media.video_cache.len() <= super::MediaState::MAX_CACHED_VIDEOS,
            "video_cache exceeded cap ({})",
            self.media.video_cache.len()
        );
        assert!(
            self.media.video_failed.len() <= super::MediaState::MAX_FAILED_VIDEOS,
            "video_failed exceeded cap ({})",
            self.media.video_failed.len()
        );
        assert!(
            self.citations_ui.favicon_handles.len() <= super::CitationsUiState::MAX_FAVICON_HANDLES,
            "favicon_handles exceeded cap ({})",
            self.citations_ui.favicon_handles.len()
        );
        assert!(
            self.citations_ui.favicon_missing.len() <= super::CitationsUiState::MAX_FAVICON_MISSING,
            "favicon_missing exceeded cap ({})",
            self.citations_ui.favicon_missing.len()
        );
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
            theme: self.active_theme(),
            surface: PaneSurface::Paper,
            typo: self.typo.clone(),
            raster_mode: self.settings.raster_mode,
            focus_dimming: self.settings.focus_dimming,
            focus_filter: tab.focus_filter.clone(),
            typewriter_scroll: tab.typewriter_engaged(self.settings.typewriter_scroll),
            show_page_breaks: self.settings.canvas_guides.show_page_breaks,
            ime_preedit: None,
            show_caret: is_focused
                && self.input.focused_editor_pane.load(Ordering::Acquire) == pane_id.0,
            drop_indicator: None,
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
                active_ghost: (is_focused && !self.overlay.is_autocomplete()).then(|| tab.active_word_ghost.clone()).flatten(),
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
            motion: crate::render_list::CanvasMotionParams::default(),
            transclusion: crate::render_list::TransclusionFrameParams {
                doc_id: tab.doc_id,
                hovered_block: tab.hovered_block.map(|(idx, _)| idx),
            },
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
                let snap = doc.snapshot();
                let cs = crate::render_list::FrameCursorState::from_session(&tab.session)
                    .with_touch_handles(tab.touch_selection_active);
                let frame = crate::render_list::build_document_frame_from_snapshot(
                    &snap, &cs,
                    FrameRenderResources { layout_engine, math_engine: self.services.math.as_ref(), atlas, block_cache: &self.services.block_cache },
                    params,
                    CitationFrameCtx { doc_id: tab.doc_id, cache: Some(&self.services.citation_cache), resolve },
                );
                if !frame.measured_heights.is_empty() {
                    doc.apply_measured_heights(&frame.measured_heights);
                }
                frame
            },
        )
    }

    /// Draws one frame of the focused pane and applies its geometry to the active tab the way
    /// `DocumentWidget::draw` does: `scroll_y` follows the typewriter target only while
    /// typewriter centering is engaged for that tab. Returns the frame's drawn `scroll_y`.
    pub fn pump_focused_pane_frame(&mut self, viewport_w: f32, viewport_h: f32) -> Option<f64> {
        let pane_id = self.workspace.focused_pane;
        let frame = self.render_pane_frame(pane_id, viewport_w, viewport_h)?;
        let tab_id = self.workspace.active_tab_of(pane_id)?.tab_id;
        let preference_on = self.settings.typewriter_scroll;
        let tab = self.tab_models.get_mut(&tab_id)?;
        tab.last_viewport_width = viewport_w;
        tab.last_viewport_height = viewport_h;
        tab.visible_blocks = Arc::from(frame.block_rects);
        tab.word_ghost_rect = frame.word_ghost_viewport_rect;
        if tab.typewriter_engaged(preference_on) {
            tab.scroll_y = frame.target_scroll_y;
        }
        tab.last_drawn_scroll_y = frame.target_scroll_y;
        Some(frame.target_scroll_y)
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
                // Compare the LIVE shared UiBlockCache render (frame 1, with NO pre-warm pass that
                // could mask frame-1 staleness) against a brand-new uncached render on IDENTICAL
                // cloned DocumentBuffer snapshots.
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
}

fn apply_headless_key_outcome(
    doc: &mut DocumentBuffer,
    tab: &mut crate::doc_widget::LiveTabModel,
    outcome: &KeyOutcome,
    smart_quotes: bool,
) -> (Option<EditorCommand>, Option<String>) {
    match outcome {
        KeyOutcome::InsertText(s) => {
            insert_typed_text_at_cursor(doc, tab, s, smart_quotes);
            (None, None)
        }
        KeyOutcome::Command(cmd) => {
            let cur = doc.clamp_pos(tab.session.cursor);
            if matches!(doc.block(cur.block).data, BlockData::BibliographyEntry { .. })
                && is_buffer_mutating_command(*cmd)
            {
                return (None, None);
            }
            match tab.session.execute(doc, *cmd) {
                CommandEffect::AppAction(app_cmd) => (Some(app_cmd), None),
                CommandEffect::CopiedToClipboard(s) => (None, Some(s)),
                CommandEffect::Handled => (None, None),
            }
        }
        KeyOutcome::PendingPrefix(_) | KeyOutcome::Unhandled => (None, None),
    }
}
