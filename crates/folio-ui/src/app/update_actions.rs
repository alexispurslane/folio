//! Domain update handlers for Firefox Sync, block actions, context menu, citations,
//! kill-ring picker, and spellcheck.

use super::citations_ops::StoreWriteOp;
use super::widgets::{open_url_in_browser, truncate};
use super::{
    ActiveDrag, ActiveOverlay, BlockDragState, BlockMenuState, CitationEditorState, FolioApp,
    InsertPickerState, LibraryIndexUpdate, Message, RightDrawer,
};
use crate::block_picker::{
    BLOCK_MENU_SEARCH_ID, INSERT_PICKER_SEARCH_ID, rank_block_types, record_block_type_usage,
};
use crate::workspace::{DocId, PaneId};
use folio_cite::{CitationSearchIndex, CitationStore, MetadataUpdate, normalize_domain};
use folio_integrations::firefox_sync::{
    CloudSyncBatch, FirefoxSyncCredentials, PendingFxAuth, SyncEndpoints,
    exchange_code_for_credentials, revoke_refresh_token,
};
use folio_core::{BlockData, BlockType, DocPos, DocumentBuffer, EditOrigin, EditorCommand};
use folio_typo::Rect;
use iced::Task;
use iced::clipboard;
use iced::widget::image;
use std::sync::{Arc, Mutex};

pub(super) fn forget_url_blocking(store: &Arc<Mutex<CitationStore>>, url: &str) {
    let Ok(mut guard) = store.lock() else {
        return;
    };
    let _ = guard.forget_url(url);
}

pub(super) fn forget_domain_blocking(store: &Arc<Mutex<CitationStore>>, dom: &str) -> usize {
    let Ok(mut guard) = store.lock() else {
        return 0;
    };
    guard.forget_domain(dom).unwrap_or(0)
}

fn persist_cloud_sync_batch(
    store: &Arc<Mutex<CitationStore>>,
    batch: &CloudSyncBatch,
) -> (String, Vec<String>, Option<Arc<CitationSearchIndex>>) {
    let mut domains_to_warm: Vec<String> = Vec::new();
    let mut bm_added = 0usize;
    let mut hist_added = 0usize;
    let all_entries = if let Ok(mut guard) = store.lock() {
        if !batch.bookmarks.is_empty()
            && let Ok(st) = guard.upsert_firefox_bookmarks(&batch.bookmarks)
        {
            bm_added = st.inserted;
        }
        if !batch.history.is_empty()
            && let Ok(st) = guard.upsert_history_entries(&batch.history)
        {
            hist_added = st.inserted;
        }
        guard.list_all_with_usage().ok()
    } else {
        None
    };
    let fresh_index = all_entries.map(|all| {
        for e in all.iter().take(24) {
            domains_to_warm.push(e.domain());
        }
        Arc::new(CitationSearchIndex::build(all))
    });
    (
        format!("Firefox Sync archived +{bm_added} bookmarks, +{hist_added} history"),
        domains_to_warm,
        fresh_index,
    )
}

fn apply_patch_to_citation_editor(ed: &mut CitationEditorState, patch: &MetadataUpdate) {
    if let Some(ref t) = patch.title
        && !t.trim().is_empty()
    {
        ed.title = t.trim().to_owned();
    }
    if let Some(ref authors) = patch.authors
        && !authors.is_empty()
    {
        ed.authors = authors.join("; ");
    }
    if let Some(ref d) = patch.date
        && !d.trim().is_empty()
    {
        ed.date = d.trim().to_owned();
    }
    if let Some(et) = patch.entry_type {
        ed.entry_type = et;
    }
    if let Some(ref ct) = patch.container_title
        && !ct.trim().is_empty()
    {
        ed.container_title = ct.trim().to_owned();
    }
    if let Some(ref pub_name) = patch.publisher
        && !pub_name.trim().is_empty()
    {
        ed.publisher = pub_name.trim().to_owned();
    }
    if let Some(ref vol) = patch.volume
        && !vol.trim().is_empty()
    {
        ed.volume = vol.trim().to_owned();
    }
    if let Some(ref iss) = patch.issue
        && !iss.trim().is_empty()
    {
        ed.issue = iss.trim().to_owned();
    }
    if let Some(ref pages) = patch.pages
        && !pages.trim().is_empty()
    {
        ed.pages = pages.trim().to_owned();
    }
    if let Some(ref doi) = patch.doi
        && !doi.trim().is_empty()
    {
        ed.doi = doi.trim().to_owned();
    }
}

impl FolioApp {
    pub(super) fn forget_url_async(&self, url: String) -> Task<Message> {
        let store = Arc::clone(&self.citations_ui.store);
        let label = truncate(&url, 48);
        Task::perform(
            async move {
                let url_for_db = url.clone();
                let _ =
                    tokio::task::spawn_blocking(move || forget_url_blocking(&store, &url_for_db))
                        .await;
                (url, format!("Forgot {label}"))
            },
            |(url, toast)| Message::LibraryReloaded {
                toast,
                domains_to_warm: Vec::new(),
                index_update: Some(LibraryIndexUpdate::RemoveUrl(url)),
            },
        )
    }

    pub(super) fn forget_domain_async(&mut self, url_or_domain: String) -> Task<Message> {
        let dom = normalize_domain(&url_or_domain);
        self.citations_ui.favicon_handles.remove(&dom);
        let store = Arc::clone(&self.citations_ui.store);
        Task::perform(
            async move {
                let dom_for_db = dom.clone();
                let removed = tokio::task::spawn_blocking(move || {
                    forget_domain_blocking(&store, &dom_for_db)
                })
                .await
                .unwrap_or(0);
                let toast = format!("Forgot {removed} entries from {dom}");
                (dom, toast)
            },
            |(dom, toast)| Message::LibraryReloaded {
                toast,
                domains_to_warm: Vec::new(),
                index_update: Some(LibraryIndexUpdate::RemoveDomain(dom)),
            },
        )
    }

    pub(super) fn update_firefox_sync(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::StartFirefoxSyncSignIn => {
                match PendingFxAuth::begin(SyncEndpoints::default()) {
                    Ok(pending) => {
                        let url = pending.auth_url.clone();
                        open_url_in_browser(&url);
                        self.citations_ui.cloud_sync.pending_fxa = Some(pending);
                        self.citations_ui.cloud_sync.fxa_redirect_input.clear();
                        self.status_toast =
                            "Browser opened for Mozilla Accounts. Paste redirect URL in Settings."
                                .into();
                        return self.focus_chrome_input("fxa-redirect-input");
                    }
                    Err(e) => {
                        self.status_toast = format!("Could not start Firefox Sync sign-in: {e}");
                    }
                }
                Task::none()
            }
            Message::FxaRedirectInputChanged(v) => {
                self.citations_ui.cloud_sync.fxa_redirect_input = v;
                Task::none()
            }
            Message::CopyFirefoxAuthUrl => {
                if let Some(ref pending) = self.citations_ui.cloud_sync.pending_fxa {
                    self.status_toast = "Copied Mozilla Accounts sign-in URL".into();
                    return clipboard::write(pending.auth_url.clone());
                }
                Task::none()
            }
            Message::CancelFirefoxSyncSignIn => {
                self.citations_ui.cloud_sync.pending_fxa = None;
                self.citations_ui.cloud_sync.fxa_redirect_input.clear();
                Task::none()
            }
            Message::CompleteFirefoxSyncSignIn => self.complete_firefox_sync_signin(),
            Message::FirefoxSignInFinished(res) => self.handle_firefox_signin_finished(res),
            Message::TriggerCloudSync => self.spawn_cloud_sync(),
            Message::CloudSyncFinished(res) => self.handle_cloud_sync_finished(res),
            Message::DisconnectFirefoxSync => self.disconnect_firefox_sync(),
            Message::FaviconFetched(domain, png_opt) => {
                self.citations_ui.favicon_fetching.remove(&domain);
                if let Some(png) = png_opt {
                    let _ = self.citations_ui.store_writer.send(StoreWriteOp::UpsertFavicon {
                        domain: domain.clone(),
                        png_bytes: png.clone(),
                    });
                    self.citations_ui.favicon_missing.remove(&domain);
                    self.citations_ui.favicon_handles
                        .insert(domain, image::Handle::from_bytes(png));
                } else {
                    self.citations_ui.favicon_missing.insert(domain);
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn complete_firefox_sync_signin(&mut self) -> Task<Message> {
        let Some(pending) = self.citations_ui.cloud_sync.pending_fxa.clone() else {
            return Task::none();
        };
        let input = self.citations_ui.cloud_sync.fxa_redirect_input.trim().to_owned();
        if input.is_empty() {
            self.status_toast = "Paste the redirect URL or code from your browser".into();
            return Task::none();
        }
        self.citations_ui.cloud_sync.in_flight = true;
        self.status_toast = "Connecting Mozilla Accounts…".into();
        let client = self.citations_ui.http_client.clone();
        Task::perform(
            async move {
                exchange_code_for_credentials(&client, &pending, &input)
                    .await
                    .map_err(|e| e.to_string())
            },
            Message::FirefoxSignInFinished,
        )
    }

    fn handle_firefox_signin_finished(
        &mut self,
        res: Result<FirefoxSyncCredentials, String>,
    ) -> Task<Message> {
        self.citations_ui.cloud_sync.in_flight = false;
        match res {
            Ok(creds) => {
                if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
                    let _ = creds.save(path);
                }
                let label = creds
                    .email
                    .clone()
                    .unwrap_or_else(|| "Mozilla Account".to_owned());
                self.citations_ui.cloud_sync.creds = Some(creds);
                self.citations_ui.cloud_sync.pending_fxa = None;
                self.citations_ui.cloud_sync.fxa_redirect_input.clear();
                self.status_toast = format!("Connected {label}; syncing history…");
                self.spawn_cloud_sync()
            }
            Err(err) => {
                self.status_toast = format!("Firefox Sync sign-in failed: {err}");
                Task::none()
            }
        }
    }

    fn handle_cloud_sync_finished(
        &mut self,
        res: Result<(FirefoxSyncCredentials, CloudSyncBatch), String>,
    ) -> Task<Message> {
        self.citations_ui.cloud_sync.in_flight = false;
        match res {
            Ok((updated_creds, batch)) => {
                if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
                    let _ = updated_creds.save(path);
                }
                self.citations_ui.cloud_sync.creds = Some(updated_creds);
                let store = Arc::clone(&self.citations_ui.store);
                Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            persist_cloud_sync_batch(&store, &batch)
                        })
                        .await
                        .unwrap_or_else(|_| ("Firefox Sync finished".into(), Vec::new(), None))
                    },
                    |(toast, domains_to_warm, fresh_index)| Message::LibraryReloaded {
                        toast,
                        domains_to_warm,
                        index_update: fresh_index.map(LibraryIndexUpdate::Replace),
                    },
                )
            }
            Err(err) => {
                self.status_toast = format!("Firefox Sync error: {err}");
                Task::none()
            }
        }
    }

    fn disconnect_firefox_sync(&mut self) -> Task<Message> {
        self.citations_ui.cloud_sync.pending_fxa = None;
        self.citations_ui.cloud_sync.fxa_redirect_input.clear();
        let Some(creds) = self.citations_ui.cloud_sync.creds.take() else {
            return Task::none();
        };
        if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
            let _ = FirefoxSyncCredentials::delete(path);
        }
        let client = self.citations_ui.http_client.clone();
        self.status_toast = "Disconnected Firefox Sync (local history archive kept)".into();
        Task::future(async move {
            let _ = revoke_refresh_token(&client, &creds).await;
        })
        .discard()
    }

    pub(super) fn update_block_actions(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenInsertPicker(pane_id, insert_at, x, y) => {
                let pane_changed = self.workspace.focused_pane != pane_id;
                self.workspace.focused_pane = pane_id;
                if pane_changed {
                    self.sync_active_document_views();
                }
                self.open_overlay(ActiveOverlay::InsertPicker(InsertPickerState {
                    pane_id,
                    insert_at,
                    x,
                    y,
                    query: String::new(),
                    selected: 0,
                }));
                self.focus_popup_input(INSERT_PICKER_SEARCH_ID)
            }
            Message::BlockPickerQueryChanged(query) => {
                if let Some(picker) = self.overlay.as_insert_picker_mut() {
                    picker.query = query;
                    picker.selected = 0;
                } else if let Some(menu) = self.overlay.as_block_menu_mut() {
                    menu.query = query;
                    menu.selected = 0;
                    menu.open_submenu = None;
                }
                Task::none()
            }
            Message::BlockPickerSubmit => self.submit_block_picker(),
            Message::InsertBlockType(pane_id, insert_at, block_type) => {
                self.insert_block_type(pane_id, insert_at, block_type)
            }
            Message::ReplaceImageBlock(pane_id, block_idx) => {
                self.replace_image_block(pane_id, block_idx)
            }
            Message::ShiftHeldChanged(held) => {
                self.input.shift_held = held;
                Task::none()
            }
            Message::BlockGripperPress(pane_id, block_idx, anchor_x, anchor_y) => {
                self.handle_block_gripper_press(pane_id, block_idx, anchor_x, anchor_y)
            }
            Message::BlockDragMove(window_y) => {
                self.handle_block_drag_move(window_y);
                Task::none()
            }
            Message::BlockDragRelease => self.handle_block_drag_release(),
            Message::DeleteSelectedBlocks => {
                let (pane_id, fallback_idx) = self
                    .overlay
                    .as_block_menu()
                    .map_or((self.workspace.focused_pane, 0), |m| {
                        (m.pane_id, m.block_idx)
                    });
                self.update(Message::BlockMenuDelete(pane_id, fallback_idx))
            }
            Message::BlockMenuConvert(pane_id, block_idx, target_type) => {
                if target_type == BlockType::DocumentMetadata {
                    return self.open_convert_to_metadata_confirm(pane_id, block_idx);
                }
                self.overlay.close_block_menu();
                self.record_block_type_choice(target_type);
                let focus_task = self.focus_editor();
                let op_task = self.apply_block_menu_op(pane_id, block_idx, |doc, targets, cur| {
                    match (targets, target_type.script_kind()) {
                        (&[idx], Some(kind)) => doc
                            .convert_script_kind(idx, kind, cur)
                            .map_or(cur, |out| out.new_cursor),
                        (&[idx], None) => doc.convert_block_type(idx, target_type, cur).new_cursor,
                        (many, _) => doc.convert_blocks_type(many, target_type, cur).new_cursor,
                    }
                });
                Task::batch([focus_task, op_task])
            }
            Message::ConfirmConvertToMetadata => self.confirm_convert_to_metadata(),
            Message::CancelConvertToMetadata => self.cancel_convert_to_metadata(),
            Message::ToggleConvertToMetadataChoice => self.toggle_convert_to_metadata_choice(),
            Message::SubmitConvertToMetadataChoice => self.submit_convert_to_metadata_choice(),
            Message::ToggleDualDialogue(block_idx) => self.handle_toggle_dual_dialogue(block_idx),
            Message::BlockMenuDuplicate(pane_id, block_idx) => {
                self.overlay.close_block_menu();
                let focus_task = self.focus_editor();
                let op_task = self.apply_block_menu_op(pane_id, block_idx, |doc, targets, cur| {
                    doc.duplicate_blocks(targets, cur).new_cursor
                });
                Task::batch([focus_task, op_task])
            }
            Message::BlockMenuDelete(pane_id, block_idx) => {
                self.overlay.close_block_menu();
                self.clear_block_hover();
                let focus_task = self.focus_editor();
                let op_task = self.apply_block_menu_op(pane_id, block_idx, |doc, targets, cur| {
                    doc.delete_blocks(targets, cur).new_cursor
                });
                Task::batch([focus_task, op_task])
            }
            _ => Task::none(),
        }
    }

    fn pick_and_load_image(&mut self, title: &str) -> Option<(String, String)> {
        let picked = rfd::FileDialog::new()
            .set_title(title)
            .add_filter("Images", &["png", "jpg", "jpeg", "webp", "gif", "bmp"])
            .pick_file()?;
        let path_str = picked.to_string_lossy().into_owned();
        let alt = picked
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Image")
            .to_owned();
        self.ensure_image_loaded(&path_str, None);
        Some((path_str, alt))
    }

    pub(super) fn record_block_type_choice(&mut self, block_type: BlockType) {
        let now = self.palette_now_secs();
        record_block_type_usage(&mut self.settings.block_type_usage, block_type, now);
        self.persist_settings();
    }

    pub(super) fn insertable_block_types_for_pane(&self, pane_id: PaneId) -> Vec<BlockType> {
        let has_meta = self.pane_has_metadata_block(pane_id);
        BlockType::insertable_all()
            .iter()
            .copied()
            .filter(|&bt| !(has_meta && bt == BlockType::DocumentMetadata))
            .collect()
    }

    pub(super) fn convertible_block_types_for_pane(&self, pane_id: PaneId) -> Vec<BlockType> {
        let mut out = BlockType::convertible_all().to_vec();
        if !self.pane_has_metadata_block(pane_id) {
            out.push(BlockType::DocumentMetadata);
        }
        out
    }

    pub(super) fn pane_has_metadata_block(&self, pane_id: PaneId) -> bool {
        self.workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.documents.get(&e.doc_id))
            .is_some_and(|open| open.doc.read(|doc| doc.has_metadata_block()))
    }

    fn submit_block_picker(&mut self) -> Task<Message> {
        let now = self.palette_now_secs();
        if let Some(picker) = self.overlay.as_insert_picker() {
            if picker.query.trim().is_empty() {
                return Task::none();
            }
            let candidates = self.insertable_block_types_for_pane(picker.pane_id);
            let ranked = rank_block_types(
                &candidates,
                &picker.query,
                &self.settings.block_type_usage,
                now,
            );
            let Some(&bt) = ranked.get(picker.selected).or_else(|| ranked.first()) else {
                return Task::none();
            };
            let (pane_id, insert_at) = (picker.pane_id, picker.insert_at);
            return self.insert_block_type(pane_id, insert_at, bt);
        }
        if let Some(menu) = self.overlay.as_block_menu() {
            if menu.query.trim().is_empty() {
                return Task::none();
            }
            let candidates = self.convertible_block_types_for_pane(menu.pane_id);
            let ranked = rank_block_types(
                &candidates,
                &menu.query,
                &self.settings.block_type_usage,
                now,
            );
            let Some(&bt) = ranked.get(menu.selected).or_else(|| ranked.first()) else {
                return Task::none();
            };
            let (pane_id, block_idx) = (menu.pane_id, menu.block_idx);
            return self.update(Message::BlockMenuConvert(pane_id, block_idx, bt));
        }
        Task::none()
    }

    fn insert_block_type(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
        block_type: BlockType,
    ) -> Task<Message> {
        self.overlay.close_insert_picker();
        if block_type == BlockType::DocumentMetadata && self.pane_has_metadata_block(pane_id) {
            self.status_toast = "This document already has a Metadata block".into();
            return self.focus_editor();
        }
        self.record_block_type_choice(block_type);
        let focus_task = self.focus_editor();
        let block_data = if block_type == BlockType::DocumentMetadata {
            let seeded = self
                .workspace
                .active_tab_of(pane_id)
                .and_then(|entry| {
                    let open = self.documents.get(&entry.doc_id)?;
                    Some(
                        open.doc
                            .read(|doc| self.infer_metadata_for_doc(doc, entry.doc_id)),
                    )
                })
                .unwrap_or_default();
            BlockData::document_metadata(seeded)
        } else if block_type == BlockType::Image {
            let Some((path, alt)) = self.pick_and_load_image("Insert Image") else {
                return focus_task;
            };
            BlockData::Image {
                alt,
                path,
                raw_edit: None,
            }
        } else if block_type == BlockType::Video {
            let Some(picked) = super::video_ops::pick_video_file_dialog() else {
                return focus_task;
            };
            let path = picked.to_string_lossy().to_string();
            let caption = picked
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Video")
                .to_owned();
            self.ensure_video_loaded(&path, None);
            BlockData::Video {
                caption,
                path,
                raw_edit: None,
            }
        } else {
            block_type.default_data()
        };

        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let prev_block = tab.session.cursor.block;
            if prev_block < doc.block_count() {
                doc.commit_transient_edit(prev_block);
            }
            let cur = tab.session.cursor;
            let idx = insert_at.min(doc.block_count());
            let out = doc.insert_block(idx, block_data, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            if block_type == BlockType::DocumentMetadata {
                tab.visible_metadata = None;
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            }
            tab.scroll_caret_into_view(doc);
        });
        if block_type == BlockType::DocumentMetadata {
            self.sync_metadata_abstract_editors();
            let title_focus = self.focus_popup_input(super::METADATA_FIELD_TITLE_ID);
            return Task::batch([edit_task, title_focus]);
        }
        Task::batch([focus_task, edit_task])
    }

    fn replace_image_block(&mut self, pane_id: PaneId, block_idx: usize) -> Task<Message> {
        self.dismiss_pane_popups();
        let focus_task = self.focus_editor();
        let Some((path_str, alt)) = self.pick_and_load_image("Replace Image") else {
            return focus_task;
        };

        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let cur = tab.session.cursor;
            let out = doc.set_image_block(block_idx, path_str, alt, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
        });
        Task::batch([focus_task, edit_task])
    }

    fn handle_block_gripper_press(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        anchor_x: f32,
        anchor_y: f32,
    ) -> Task<Message> {
        let pane_changed = self.workspace.focused_pane != pane_id;
        self.workspace.focused_pane = pane_id;
        if pane_changed {
            self.sync_active_document_views();
        }
        if self.input.shift_held {
            self.toggle_shift_block_selection(pane_id, block_idx, anchor_x, anchor_y);
            return if self.overlay.is_block_menu() {
                self.focus_popup_input(BLOCK_MENU_SEARCH_ID)
            } else {
                Task::none()
            };
        }
        self.dismiss_pane_popups();
        let start_wy = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map(|t| {
                if t.last_pointer_window_y > 0.0 {
                    t.last_pointer_window_y
                } else {
                    t.canvas_origin_y + anchor_y + 12.0
                }
            })
            .unwrap_or(anchor_y + 48.0);
        self.drag = ActiveDrag::Block(BlockDragState {
            pane_id,
            from_block: block_idx,
            anchor_x,
            anchor_y,
            start_window_y: start_wy,
            moved: false,
            drop_idx: block_idx,
            drop_indicator_y: None,
        });
        self.hover.drop = None;
        Task::none()
    }

    fn toggle_shift_block_selection(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        anchor_x: f32,
        anchor_y: f32,
    ) {
        let next_menu = {
            let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id) else {
                return;
            };
            let Some(tab) = self.tab_models.get_mut(&tab_id) else {
                return;
            };
            if tab.selected_blocks.contains(&block_idx) {
                tab.selected_blocks.remove(&block_idx);
            } else {
                tab.selected_blocks.insert(block_idx);
            }
            tab.session.clear_selection();
            let anchor_blk = if tab.selected_blocks.contains(&block_idx) {
                Some(block_idx)
            } else {
                tab.selected_blocks.iter().next_back().copied()
            };
            anchor_blk.map(|blk| {
                let (mx, my) = tab
                    .visible_blocks
                    .iter()
                    .find(|br| br.block_idx == blk)
                    .map_or((anchor_x, anchor_y), |br| {
                        ((br.x - 4.0).max(44.0), br.grip_y.max(16.0))
                    });
                BlockMenuState {
                    pane_id,
                    block_idx: blk,
                    x: mx,
                    y: my,
                    query: String::new(),
                    selected: 0,
                    open_submenu: None,
                }
            })
        };
        if let Some(menu) = next_menu {
            self.open_overlay(ActiveOverlay::BlockMenu(menu));
        } else {
            self.overlay.close_block_menu();
        }
    }

    fn handle_block_drag_move(&mut self, window_y: f32) {
        let Some(drag) = self.drag.as_block_mut() else {
            return;
        };
        if (window_y - drag.start_window_y).abs() > 6.0 {
            drag.moved = true;
        }
        if drag.moved
            && let Some(tab_entry) = self.workspace.active_tab_of(drag.pane_id)
            && let Some(tab) = self.tab_models.get(&tab_entry.tab_id)
        {
            let local_y = window_y - tab.canvas_origin_y;
            let total_blocks = tab.doc.read(DocumentBuffer::block_count);
            let (drop_idx, drop_y) = tab.compute_block_drop_target(local_y, total_blocks);
            drag.drop_idx = drop_idx;
            drag.drop_indicator_y = Some(drop_y);
        }
    }

    fn handle_block_drag_release(&mut self) -> Task<Message> {
        let Some(drag) = self.drag.take_block() else {
            return Task::none();
        };
        if !drag.moved {
            if let Some(tab_id) = self.workspace.active_tab_of(drag.pane_id).map(|e| e.tab_id)
                && let Some(tab) = self.tab_models.get_mut(&tab_id)
            {
                if !tab.selected_blocks.contains(&drag.from_block) {
                    tab.selected_blocks.clear();
                    tab.selected_blocks.insert(drag.from_block);
                }
                tab.session.clear_selection();
            }
            self.open_overlay(ActiveOverlay::BlockMenu(BlockMenuState {
                pane_id: drag.pane_id,
                block_idx: drag.from_block,
                x: drag.anchor_x,
                y: drag.anchor_y,
                query: String::new(),
                selected: 0,
                open_submenu: None,
            }));
            return self.focus_popup_input(BLOCK_MENU_SEARCH_ID);
        }
        let Some(tab_entry) = self.workspace.active_tab_of(drag.pane_id).cloned() else {
            return Task::none();
        };
        let moved_any = self
            .tab_models
            .get_mut(&tab_entry.tab_id)
            .is_some_and(|tab| commit_block_drag_move(tab, &drag));
        self.clear_block_hover();
        let focus_task = self.focus_editor();
        if moved_any {
            self.mark_document_dirty(tab_entry.doc_id);
        }
        focus_task
    }

    fn apply_block_menu_op<F>(&mut self, pane_id: PaneId, block_idx: usize, op: F) -> Task<Message>
    where
        F: FnOnce(&mut DocumentBuffer, &[usize], DocPos) -> DocPos,
    {
        self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let cur = tab.session.cursor;
            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                vec![block_idx]
            } else {
                tab.selected_blocks.iter().copied().collect()
            };
            let new_cursor = op(doc, &targets, cur);
            tab.session.cursor = new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
        })
    }

    fn handle_toggle_dual_dialogue(&mut self, block_idx: usize) -> Task<Message> {
        self.overlay.close_block_menu();
        let pane_id = self.workspace.focused_pane;
        let (changed, outcome) = self.mutate_comment_block(pane_id, |doc, cur| {
            let Some(out) = doc.toggle_dual_dialogue(block_idx, cur) else {
                return (false, None);
            };
            let now_dual = doc.block(out.dirty_blocks.start).data.is_dual_character();
            (true, Some((out.new_cursor, now_dual)))
        });
        if changed && let Some((next_cursor, now_dual)) = outcome {
            if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
                && let Some(tab) = self.tab_models.get_mut(&tab_id)
            {
                tab.session.cursor = next_cursor;
                tab.session.reset_kill_yank_chain();
                tab.selected_blocks.clear();
            }
            self.status_toast = if now_dual {
                "Enabled dual dialogue".into()
            } else {
                "Disabled dual dialogue".into()
            };
        } else {
            self.status_toast =
                "Dual dialogue applies to Character, Parenthetical, or Dialogue blocks".into();
        }
        self.focus_editor()
    }

    pub(super) fn update_context_menu(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ContextCut => self.run_context_command(EditorCommand::KillRegion, true),
            Message::ContextCopy => self.run_context_command(EditorCommand::CopyRegion, false),
            Message::ContextPaste => {
                self.overlay.close_context_menu();
                Task::batch([
                    self.focus_editor(),
                    clipboard::read().map(Message::ContextPasteReady),
                ])
            }
            Message::ContextPasteReady(clip) => self.paste_clipboard_into_focused_pane(clip),
            Message::ContextSelectAll => {
                self.run_context_command(EditorCommand::MarkWholeBuffer, false)
            }
            Message::ContextUndo => self.run_context_command(EditorCommand::Undo, true),
            Message::ContextRedo => self.run_context_command(EditorCommand::Redo, true),
            Message::ContextInsertCitation => self.insert_citation_trigger_in_focused_pane(),
            Message::ContextOpenLink(pane_id, target) => {
                self.overlay.close_context_menu();
                self.handle_link_activated(pane_id, &target)
            }
            _ => Task::none(),
        }
    }

    fn paste_clipboard_into_focused_pane(&mut self, clip: Option<String>) -> Task<Message> {
        let pane = self.workspace.focused_pane;
        let Some(tab_entry) = self.workspace.active_tab_of(pane).cloned() else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
            return Task::none();
        };
        let (pasted, trigger_out, caret_rect) = apply_paste_to_tab(tab, clip);
        if pasted {
            self.mark_document_dirty(tab_entry.doc_id);
            if let Some(trig) = trigger_out {
                return self.open_or_update_unified_autocomplete(pane, trig, caret_rect);
            }
        }
        Task::none()
    }

    fn insert_citation_trigger_in_focused_pane(&mut self) -> Task<Message> {
        let Some((pane, doc_id, tab_id)) = self.prepare_focused_context_tab() else {
            return Task::none();
        };
        let mut trigger_out = None;
        let mut caret_rect = Rect {
            x: 120.0,
            y: 120.0,
            width: 2.0,
            height: 24.0,
        };
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                tab.session.insert_text(doc, "[@");
                let pos = doc.clamp_pos(tab.session.cursor);
                let text = doc.block_text(pos.block);
                if let Some(mut trig) =
                    folio_core::detect_active_citation_trigger(&text, pos.offset)
                {
                    trig.block_idx = pos.block;
                    trigger_out = Some(super::AutocompleteTrigger::from_citation(trig));
                }
                caret_rect = tab.current_caret_rect();
            });
        }
        self.mark_document_dirty(doc_id);
        if let Some(trig) = trigger_out {
            return self.open_or_update_unified_autocomplete(pane, trig, caret_rect);
        }
        Task::none()
    }

    pub(super) fn update_citations(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::AcceptAutocompleteIndex(idx) => self.accept_autocomplete(idx),
            Message::CloseAutocomplete => {
                self.overlay.close_autocomplete();
                Task::none()
            }
            Message::TriggerEnrich(cite_key) => self.spawn_enrichment(&cite_key, None),
            Message::EnrichmentFinished { cite_key, result } => {
                self.handle_enrichment_finished(cite_key, result)
            }
            Message::OpenCitationEditor(cite_key) => self.open_citation_editor(cite_key),
            Message::CloseCitationEditor => {
                self.overlay.close_citation_editor();
                self.focus_editor()
            }
            Message::EnrichFromEditor => {
                if let Some(ed) = self.overlay.as_citation_editor_mut() {
                    ed.enriching = true;
                    let key = ed.cite_key.clone();
                    let doi_override =
                        (!ed.doi.trim().is_empty()).then(|| ed.doi.trim().to_owned());
                    return self.spawn_enrichment(&key, doi_override);
                }
                Task::none()
            }
            Message::SaveCitationEditor => self.save_citation_editor(),
            Message::LibraryReloaded {
                toast,
                domains_to_warm,
                index_update,
            } => {
                if let Some(update) = index_update {
                    match update {
                        LibraryIndexUpdate::Replace(fresh) => {
                            self.citations_ui.search_index.store(fresh);
                        }
                        LibraryIndexUpdate::RemoveUrl(url) => {
                            self.citations_ui
                                .search_index
                                .rcu(|current| current.with_removed_url(&url));
                        }
                        LibraryIndexUpdate::RemoveDomain(dom) => {
                            self.citations_ui
                                .search_index
                                .rcu(|current| current.with_removed_domain(&dom));
                        }
                    }
                }
                self.status_toast = toast;
                self.services.citation_worker.notify_library_updated();
                let mut tasks = Vec::new();
                if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                    tasks.push(self.refresh_bookmarks_drawer_cache());
                }
                if !domains_to_warm.is_empty() {
                    tasks.push(self.queue_missing_favicons(domains_to_warm));
                }
                Task::batch(tasks)
            }
            other => {
                self.update_citation_editor_field(other);
                Task::none()
            }
        }
    }

    fn update_citation_editor_field(&mut self, message: Message) {
        let Some(ed) = self.overlay.as_citation_editor_mut() else {
            return;
        };
        match message {
            Message::EditorTitleChanged(v) => ed.title = v,
            Message::EditorAuthorsChanged(v) => ed.authors = v,
            Message::EditorDateChanged(v) => ed.date = v,
            Message::EditorAccessedChanged(v) => ed.accessed_at = v,
            Message::EditorEntryTypeSelected(kind) => ed.entry_type = kind,
            Message::EditorContainerChanged(v) => ed.container_title = v,
            Message::EditorPublisherChanged(v) => ed.publisher = v,
            Message::EditorVolumeChanged(v) => ed.volume = v,
            Message::EditorIssueChanged(v) => ed.issue = v,
            Message::EditorPagesChanged(v) => ed.pages = v,
            Message::EditorDoiChanged(v) => ed.doi = v,
            _ => {}
        }
    }

    fn handle_enrichment_finished(
        &mut self,
        cite_key: String,
        result: Result<MetadataUpdate, String>,
    ) -> Task<Message> {
        if let Some(ed) = self.overlay.as_citation_editor_mut()
            && ed.cite_key == cite_key
        {
            ed.enriching = false;
        }
        match result {
            Ok(patch) => {
                if let Some(ed) = self.overlay.as_citation_editor_mut()
                    && ed.cite_key == cite_key
                {
                    apply_patch_to_citation_editor(ed, &patch);
                }
                self.citations_ui.search_index.rcu(|current| {
                    current
                        .with_patched_key(&cite_key, &patch)
                        .map_or_else(|| Arc::clone(current), Arc::new)
                });
                let _ = self.citations_ui.store_writer.send(StoreWriteOp::UpdateMetadata {
                    cite_key: cite_key.clone(),
                    patch: Box::new(patch),
                });
                if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                    let _ = self.refresh_bookmarks_drawer_cache();
                }
                self.status_toast = format!("Enriched scholarly metadata for @{cite_key}");
                self.services.citation_worker.notify_library_updated();
                Task::none()
            }
            Err(err) => {
                self.status_toast = format!("Offline fallback for @{cite_key}: {err}");
                Task::none()
            }
        }
    }

    fn open_citation_editor(&mut self, cite_key: String) -> Task<Message> {
        if let Some(cite) = self.citations_ui.search_index.load().get_by_key(&cite_key).cloned() {
            self.open_overlay(ActiveOverlay::CitationEditor(Box::new(
                CitationEditorState {
                    cite_key: cite.cite_key,
                    url: cite.url,
                    title: cite.title,
                    authors: cite.authors.join("; "),
                    date: cite.date.unwrap_or_default(),
                    accessed_at: cite.accessed_at,
                    entry_type: cite.entry_type,
                    container_title: cite.container_title.unwrap_or_default(),
                    publisher: cite.publisher.unwrap_or_default(),
                    volume: cite.volume.unwrap_or_default(),
                    issue: cite.issue.unwrap_or_default(),
                    pages: cite.pages.unwrap_or_default(),
                    doi: cite.doi.unwrap_or_default(),
                    enriching: false,
                },
            )));
            return self.focus_chrome_input("citation-editor-title");
        }
        self.status_toast = format!("Could not find citation @{cite_key} in library");
        Task::none()
    }

    fn save_citation_editor(&mut self) -> Task<Message> {
        let Some(ed) = self.overlay.take_citation_editor() else {
            return Task::none();
        };
        let authors: Vec<String> = ed
            .authors
            .split(';')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let patch = MetadataUpdate {
            title: Some(ed.title),
            authors: Some(authors),
            date: Some(ed.date),
            publisher: Some(ed.publisher),
            doi: Some(ed.doi),
            entry_type: Some(ed.entry_type),
            container_title: Some(ed.container_title),
            volume: Some(ed.volume),
            issue: Some(ed.issue),
            pages: Some(ed.pages),
            accessed_at: (!ed.accessed_at.trim().is_empty()).then_some(ed.accessed_at),
            enriched: Some(true),
        };
        self.citations_ui.search_index.rcu(|current| {
            current
                .with_patched_key(&ed.cite_key, &patch)
                .map_or_else(|| Arc::clone(current), Arc::new)
        });
        let _ = self.citations_ui.store_writer.send(StoreWriteOp::UpdateMetadata {
            cite_key: ed.cite_key.clone(),
            patch: Box::new(patch),
        });
        if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
            let _ = self.refresh_bookmarks_drawer_cache();
        }
        let focus_task = self.focus_editor();
        self.status_toast = format!("Saved citation metadata for @{}", ed.cite_key);
        self.services.citation_worker.notify_library_updated();
        focus_task
    }

    pub(super) fn update_kill_ring(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::KillRingQueryChanged(q) => {
                if let Some(picker) = self.overlay.as_kill_ring_picker_mut() {
                    picker.query = q;
                }
                Task::none()
            }
            Message::KillRingPick(ring_index) => self.pick_kill_ring_entry(ring_index),
            Message::CloseKillRingPicker => {
                self.overlay.close_kill_ring_picker();
                self.focus_editor()
            }
            _ => Task::none(),
        }
    }

    fn pick_kill_ring_entry(&mut self, ring_index: usize) -> Task<Message> {
        let focus_task = self.focus_editor();
        let Some(picker) = self.overlay.take_kill_ring_picker() else {
            return focus_task;
        };
        let Some(tab_entry) = self.workspace.active_tab_of(picker.pane_id).cloned() else {
            return focus_task;
        };
        let doc_id = tab_entry.doc_id;
        if let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                tab.session.yank_from_kill_ring(doc, ring_index);
            });
        }
        self.mark_document_dirty(doc_id);
        focus_task
    }

    pub(super) fn update_spellcheck(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::ToggleSpellcheck => self.apply_spellcheck_enabled(!self.settings.spellcheck_enabled),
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
                    self.status_toast = format!("Added \"{word}\" to personal dictionary");
                }
                self.focus_editor()
            }
            Message::IgnoreWordInSession(word) => {
                self.overlay.close_context_menu();
                let normalized = folio_spell::normalize_word_entry(&word);
                let inserted = !normalized.is_empty()
                    && (self.spelling.session_ignore_words.insert(normalized.clone())
                        | self.spelling.session_ignore_words.insert(normalized.to_lowercase()));
                if inserted {
                    self.services
                        .spell_worker
                        .set_session_ignore(Arc::new(self.spelling.session_ignore_words.clone()));
                    self.spelling.focused_issue = None;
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
                    && self.settings.left_drawer_tab == super::LeftDrawer::Spelling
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
        self.spelling.fix_all_in_flight = Some(super::FixAllProgressState {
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

fn commit_block_drag_move(
    tab: &mut crate::doc_widget::LiveTabModel,
    drag: &BlockDragState,
) -> bool {
    let doc_handle = tab.doc.clone();
    let cur = tab.session.cursor;
    let moved_any = doc_handle.edit(EditOrigin::User, |doc| {
        if tab.selected_blocks.len() > 1 && tab.selected_blocks.contains(&drag.from_block) {
            let indices: Vec<usize> = tab.selected_blocks.iter().copied().collect();
            let prev_ver = doc.version();
            let out = doc.move_blocks(&indices, drag.drop_idx, cur);
            if doc.version() == prev_ver {
                return false;
            }
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            return true;
        }
        let from = drag.from_block;
        let gap = drag.drop_idx;
        if gap == from || gap == from + 1 {
            return false;
        }
        let target = gap.saturating_sub(usize::from(gap > from + 1));
        let prev_ver = doc.version();
        let out = doc.move_block(from, target, cur);
        if doc.version() == prev_ver {
            return false;
        }
        tab.session.cursor = out.new_cursor;
        tab.session.clear_selection();
        true
    });
    tab.selected_blocks.clear();
    moved_any
}

fn apply_paste_to_tab(
    tab: &mut crate::doc_widget::LiveTabModel,
    clip: Option<String>,
) -> (bool, Option<super::AutocompleteTrigger>, Rect) {
    let mut pasted = false;
    let mut trigger_out = None;
    let mut caret_rect = Rect {
        x: 120.0,
        y: 120.0,
        width: 2.0,
        height: 24.0,
    };
    let doc_handle = tab.doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        if let Some(text) = clip.filter(|s| !s.is_empty()) {
            if tab.session.kill_ring.current() != Some(text.as_str()) {
                tab.session.kill_ring.push(text, false, false);
            }
            let _ = tab.session.execute(doc, EditorCommand::Yank);
            tab.scroll_caret_into_view(doc);
            pasted = true;
        } else if tab.session.kill_ring.current().is_some() {
            let _ = tab.session.execute(doc, EditorCommand::Yank);
            tab.scroll_caret_into_view(doc);
            pasted = true;
        }
        if pasted {
            trigger_out = super::detect_active_autocomplete_trigger(doc, tab.session.cursor);
            caret_rect = tab.current_caret_rect();
        }
    });
    (pasted, trigger_out, caret_rect)
}
