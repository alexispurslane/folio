//! Block insertion, conversion, gripper drag reordering, dual-dialogue toggling, and context
//! menu edit handlers for `FolioApp`.

use super::{
    ActiveDrag, ActiveOverlay, BlockDragState, BlockMenuState, BlockPickerMode, FolioApp,
    InsertPickerState, Message,
};
use crate::block_picker::{
    BLOCK_MENU_SEARCH_ID, BlockPickerGridEntry, INSERT_PICKER_SEARCH_ID, build_default_picker_grid,
    grid_index_for_block_type, group_trigger_id, rank_block_types, record_block_type_usage,
};
use crate::popover_dropdown::open_popover_dropdown;
use crate::workspace::PaneId;
use folio_core::{BlockData, BlockType, DocPos, DocumentBuffer, EditOrigin, EditorCommand};
use folio_typo::Rect;
use iced::Task;
use iced::clipboard;
use iced::widget::Id;

impl FolioApp {
    pub(super) fn update_block_actions(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::OpenInsertPicker(pane_id, insert_at, x, y) => {
                self.focus_pane_and_sync(pane_id);
                self.open_overlay(ActiveOverlay::InsertPicker(InsertPickerState {
                    pane_id,
                    mode: BlockPickerMode::Insert { insert_at },
                    x,
                    y,
                    query: String::new(),
                    selected: 0,
                    clipboard_text: None,
                }));
                Task::batch([
                    self.focus_popup_input_for_pointer(INSERT_PICKER_SEARCH_ID),
                    clipboard::read().map(Message::InsertPickerClipboardLoaded),
                ])
            }
            Message::OpenInsertBelowPickerFocused => self.open_insert_below_picker_for_focused_pane(),
            Message::OpenConvertPickerFocused => self.open_convert_picker_for_focused_pane(),
            Message::BlockPickerQueryChanged(query) => self.handle_block_picker_query_changed(query),
            Message::BlockPickerGridStep(dx) => {
                self.step_block_picker_grid_horizontal(dx);
                Task::none()
            }
            Message::BlockPickerSubmit => self.submit_block_picker(),
            Message::InsertBlockType(pane_id, insert_at, block_type) => {
                self.insert_block_type(pane_id, insert_at, block_type)
            }
            Message::ReplaceImageBlock(pane_id, block_idx) => {
                self.replace_image_block(pane_id, block_idx)
            }
            Message::ReplaceTransclusionBlock(pane_id, block_idx) => {
                self.replace_transclusion_block(pane_id, block_idx)
            }
            Message::RefreshTransclusions => {
                self.schedule_transclusion_refresh();
                Task::none()
            }
            Message::ShiftHeldChanged(held) => {
                if self.input.shift_held != held {
                    self.input.shift_held = held;
                    self.sync_wordstar_rail_motion();
                }
                Task::none()
            }
            Message::BlockGripperPress(pane_id, block_idx, anchor_x, anchor_y) => {
                self.handle_block_gripper_press(pane_id, block_idx, anchor_x, anchor_y)
            }
            Message::BlockDragMove(window_y) => {
                self.handle_block_drag_move(window_y, false);
                Task::none()
            }
            Message::TouchBlockDragMove(window_y) => {
                self.handle_block_drag_move(window_y, true);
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
                self.dispatch_update(Message::BlockMenuDelete(pane_id, fallback_idx))
            }
            Message::BlockMenuConvert(pane_id, block_idx, target_type) => {
                if target_type == BlockType::DocumentMetadata {
                    return self.open_convert_to_metadata_confirm(pane_id, block_idx);
                }
                self.overlay.close_block_menu();
                self.overlay.close_insert_picker();
                self.record_block_type_choice(target_type);
                let focus_task = self.focus_editor();
                let op_task =
                    self.apply_block_menu_op(pane_id, block_idx, false, |doc, targets, cur| {
                        match (targets, target_type.script_kind()) {
                            (&[idx], Some(kind)) => doc
                                .convert_script_kind(idx, kind, cur)
                                .map_or(cur, |out| out.new_cursor),
                            (&[idx], None) => {
                                doc.convert_block_type(idx, target_type, cur).new_cursor
                            }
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
            Message::BlockMenuCopy(pane_id, block_idx) => self.handle_block_menu_copy(pane_id, block_idx),
            Message::BlockMenuCut(pane_id, block_idx) => self.handle_block_menu_cut(pane_id, block_idx),
            Message::InsertPickerClipboardLoaded(text) => {
                self.handle_insert_picker_clipboard_loaded(text)
            }
            Message::InsertPickerPasteBlocks(pane_id, insert_at) => {
                self.handle_insert_picker_paste_blocks(pane_id, insert_at)
            }
            Message::PasteBlocksBelow(pane_id, insert_at) => clipboard::read()
                .map(move |text| Message::PasteBlocksBelowReady(pane_id, insert_at, text)),
            Message::PasteBlocksBelowReady(pane_id, insert_at, text) => {
                self.handle_paste_blocks_below_ready(pane_id, insert_at, text)
            }
            Message::BlockMenuDuplicate(pane_id, block_idx) => {
                self.overlay.close_block_menu();
                let focus_task = self.focus_editor();
                let op_task = self.apply_block_menu_op(pane_id, block_idx, false, |doc, targets, cur| {
                    doc.duplicate_blocks(targets, cur).new_cursor
                });
                Task::batch([focus_task, op_task])
            }
            Message::BlockMenuDelete(pane_id, block_idx) => {
                self.overlay.close_block_menu();
                self.clear_block_hover();
                let focus_task = self.focus_editor();
                let op_task = self.apply_block_menu_op(pane_id, block_idx, true, |doc, targets, cur| {
                    doc.delete_blocks(targets, cur).new_cursor
                });
                Task::batch([focus_task, op_task])
            }
            _ => Task::none(),
        }
    }

    fn pick_and_load_image(&mut self, title: &str) -> Option<(String, String)> {
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        {
            let _ = title;
            self.status_toast = "Local image file picker is available on desktop builds".into();
            None
        }
        #[cfg(all(
            not(target_arch = "wasm32"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        {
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
            self.media.image_failed.remove(path_str.trim());
            self.ensure_image_loaded(&path_str, None);
            Some((path_str, alt))
        }
    }

    pub(super) fn record_block_type_choice(&mut self, block_type: BlockType) {
        let now = self.palette_now_secs();
        record_block_type_usage(&mut self.settings.block_type_usage, block_type, now);
        self.persist_settings();
    }

    /// Single authoritative candidate list for both `Insert block` (`is_insert = true`) and
    /// `Turn into` (`is_insert = false`), shared by view, keyboard navigation, and submission.
    pub(super) fn active_block_picker_candidates(
        &self,
        pane_id: PaneId,
        is_insert: bool,
    ) -> Vec<BlockType> {
        if is_insert {
            self.insertable_block_types_for_pane(pane_id)
        } else {
            self.convertible_block_types_for_pane(pane_id)
        }
    }

    pub(super) fn initial_block_menu_selected(&self, pane_id: PaneId, block_idx: usize) -> usize {
        let uniform_type = self.workspace.active_tab_of(pane_id).and_then(|entry| {
            let tab = self.tab_models.get(&entry.tab_id)?;
            tab.doc.read(|doc| {
                let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                    vec![block_idx]
                } else {
                    tab.selected_blocks.iter().copied().collect()
                };
                let first_bt = targets
                    .first()
                    .and_then(|&i| (i < doc.block_count()).then(|| doc.block(i).data.block_type()))?;
                targets
                    .iter()
                    .all(|&i| i < doc.block_count() && doc.block(i).data.block_type() == first_bt)
                    .then_some(first_bt)
            })
        });
        let Some(bt) = uniform_type else {
            return 0;
        };
        let candidates = self.active_block_picker_candidates(pane_id, false);
        let entries = build_default_picker_grid(&candidates);
        grid_index_for_block_type(&entries, bt).unwrap_or(0)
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

    fn handle_block_picker_query_changed(&mut self, query: String) -> Task<Message> {
        if let Some((pane_id, mode)) = self
            .overlay
            .as_insert_picker()
            .map(|p| (p.pane_id, p.mode))
        {
            let is_insert = matches!(mode, BlockPickerMode::Insert { .. });
            self.block_picker_ranked_cache =
                self.compute_block_picker_ranked(pane_id, is_insert, &query);
            let reset_selected = match mode {
                BlockPickerMode::Convert { block_idx } if query.trim().is_empty() => {
                    self.initial_block_menu_selected(pane_id, block_idx)
                }
                _ => 0,
            };
            if let ActiveOverlay::InsertPicker(picker) = &mut self.overlay {
                picker.query = query;
                picker.selected = reset_selected;
            }
        } else if let Some((pane_id, block_idx)) = self
            .overlay
            .as_block_menu()
            .map(|m| (m.pane_id, m.block_idx))
        {
            self.block_picker_ranked_cache =
                self.compute_block_picker_ranked(pane_id, false, &query);
            let reset_selected = if query.trim().is_empty() {
                self.initial_block_menu_selected(pane_id, block_idx)
            } else {
                0
            };
            if let Some(menu) = self.overlay.as_block_menu_mut() {
                menu.query = query;
                menu.selected = reset_selected;
                menu.open_submenu = None;
            }
        }
        Task::none()
    }

    fn open_block_picker_overlay(
        &mut self,
        pane_id: PaneId,
        mode: BlockPickerMode,
        anchor: (f32, f32),
        selected: usize,
    ) -> Task<Message> {
        let is_insert = matches!(mode, BlockPickerMode::Insert { .. });
        self.open_overlay(ActiveOverlay::InsertPicker(InsertPickerState {
            pane_id,
            mode,
            x: anchor.0,
            y: anchor.1,
            query: String::new(),
            selected,
            clipboard_text: None,
        }));
        let focus = self.focus_popup_input(INSERT_PICKER_SEARCH_ID);
        if is_insert {
            Task::batch([focus, clipboard::read().map(Message::InsertPickerClipboardLoaded)])
        } else {
            focus
        }
    }

    fn focused_pane_and_tab(&self) -> Option<(PaneId, &crate::doc_widget::LiveTabModel)> {
        let pane_id = self.workspace.focused_pane;
        let entry = self.workspace.active_tab_of(pane_id)?;
        let tab = self.tab_models.get(&entry.tab_id)?;
        Some((pane_id, tab))
    }

    fn open_insert_below_picker_for_focused_pane(&mut self) -> Task<Message> {
        let Some((pane_id, tab)) = self.focused_pane_and_tab() else {
            return Task::none();
        };
        let (insert_at, anchor) = tab.doc.read(|doc| {
            let count = doc.block_count();
            if count == 0 {
                return (0, (48.0, 48.0));
            }
            let anchor_block = tab
                .selected_blocks
                .iter()
                .rev()
                .copied()
                .find(|&i| i < count)
                .unwrap_or_else(|| tab.session.cursor.block.min(count - 1));
            let insert_at = (anchor_block + 1).min(count);
            let applied = tab.last_applied_parting;
            let anchor = tab
                .visible_blocks
                .iter()
                .find(|br| br.block_idx == anchor_block)
                .map(|br| {
                    let rest_y = br.y - applied.map_or(0.0, |p| p.y_offset_for(br.block_idx));
                    (
                        (br.x + br.width * 0.5 - 158.0).max(24.0),
                        (rest_y + br.height + 4.0).max(24.0),
                    )
                })
                .unwrap_or_else(|| {
                    let caret = tab.current_caret_rect();
                    (caret.x.max(24.0), (caret.y + caret.height + 6.0).max(24.0))
                });
            (insert_at, anchor)
        });
        self.open_block_picker_overlay(pane_id, BlockPickerMode::Insert { insert_at }, anchor, 0)
    }

    fn open_convert_picker_for_focused_pane(&mut self) -> Task<Message> {
        let Some((pane_id, tab)) = self.focused_pane_and_tab() else {
            return Task::none();
        };
        let (block_idx, can_convert, anchor) = tab.doc.read(|doc| {
            if doc.block_count() == 0 {
                return (0, false, (48.0, 48.0));
            }
            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                vec![tab.session.cursor.block.min(doc.block_count() - 1)]
            } else {
                tab.selected_blocks
                    .iter()
                    .copied()
                    .filter(|&i| i < doc.block_count())
                    .collect()
            };
            let Some(&first) = targets.first() else {
                return (0, false, (48.0, 48.0));
            };
            let is_sole_meta = targets.len() == 1
                && doc.block(first).data.block_type() == BlockType::DocumentMetadata;
            let any_transcluded = targets.iter().any(|&i| doc.block(i).transclusion_id.is_some());
            let caret = tab.current_caret_rect();
            let ax = caret.x.max(24.0);
            let ay = (caret.y + caret.height + 6.0).max(24.0);
            (first, !is_sole_meta && !any_transcluded, (ax, ay))
        });
        if !can_convert {
            return Task::none();
        }
        let selected = self.initial_block_menu_selected(pane_id, block_idx);
        self.open_block_picker_overlay(
            pane_id,
            BlockPickerMode::Convert { block_idx },
            anchor,
            selected,
        )
    }

    fn step_block_picker_grid_horizontal(&mut self, dx: isize) {
        let Some((pane_id, is_insert)) = (match &self.overlay {
            ActiveOverlay::InsertPicker(p) if p.query.trim().is_empty() => {
                Some((p.pane_id, p.is_insert()))
            }
            ActiveOverlay::BlockMenu(m) if m.query.trim().is_empty() => Some((m.pane_id, false)),
            _ => None,
        }) else {
            return;
        };
        let candidates = self.active_block_picker_candidates(pane_id, is_insert);
        let count = build_default_picker_grid(&candidates).len();
        if count == 0 {
            return;
        }
        match &mut self.overlay {
            ActiveOverlay::InsertPicker(p) => {
                p.selected = crate::block_picker::step_picker_grid(p.selected, count, dx, 0);
            }
            ActiveOverlay::BlockMenu(m) => {
                m.selected = crate::block_picker::step_picker_grid(m.selected, count, dx, 0);
            }
            _ => {}
        }
    }

    /// Recomputes cached ranked block types when the picker search query changes.
    pub(super) fn compute_block_picker_ranked(
        &self,
        pane_id: PaneId,
        is_insert: bool,
        query: &str,
    ) -> Vec<BlockType> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        let candidates = self.active_block_picker_candidates(pane_id, is_insert);
        rank_block_types(
            &candidates,
            query,
            &self.settings.block_type_usage,
            self.palette_now_secs(),
        )
    }

    fn resolve_block_picker_submit(
        &self,
        pane_id: PaneId,
        is_insert: bool,
        query: &str,
        selected: usize,
    ) -> Option<BlockPickerGridEntry> {
        if query.trim().is_empty() {
            let candidates = self.active_block_picker_candidates(pane_id, is_insert);
            let entries = build_default_picker_grid(&candidates);
            let idx = selected.min(entries.len().saturating_sub(1));
            entries.get(idx).copied()
        } else {
            let ranked = &self.block_picker_ranked_cache;
            let idx = selected.min(ranked.len().saturating_sub(1));
            ranked.get(idx).copied().map(BlockPickerGridEntry::Single)
        }
    }

    fn submit_block_picker(&mut self) -> Task<Message> {
        if let Some(picker) = self.overlay.as_insert_picker() {
            let (pane_id, mode, selected) = (picker.pane_id, picker.mode, picker.selected);
            let is_insert = picker.is_insert();
            let query = picker.query.clone();
            return match self.resolve_block_picker_submit(pane_id, is_insert, &query, selected) {
                Some(BlockPickerGridEntry::Single(bt)) => match mode {
                    BlockPickerMode::Insert { insert_at } => {
                        self.insert_block_type(pane_id, insert_at, bt)
                    }
                    BlockPickerMode::Convert { block_idx } => {
                        self.dispatch_update(Message::BlockMenuConvert(pane_id, block_idx, bt))
                    }
                },
                Some(BlockPickerGridEntry::Group(group)) => {
                    open_popover_dropdown(Id::new(group_trigger_id(group)))
                }
                None => {
                    if let Some((insert_at, _)) = self
                        .overlay
                        .as_insert_picker()
                        .and_then(|p| self.resolve_insert_picker_paste_for_submit(p))
                    {
                        self.handle_insert_picker_paste_blocks(pane_id, insert_at)
                    } else {
                        Task::none()
                    }
                }
            };
        }
        if let Some(menu) = self.overlay.as_block_menu() {
            let (pane_id, block_idx, selected) = (menu.pane_id, menu.block_idx, menu.selected);
            let query = menu.query.clone();
            return match self.resolve_block_picker_submit(pane_id, false, &query, selected) {
                Some(BlockPickerGridEntry::Single(bt)) => {
                    self.dispatch_update(Message::BlockMenuConvert(pane_id, block_idx, bt))
                }
                Some(BlockPickerGridEntry::Group(group)) => {
                    open_popover_dropdown(Id::new(group_trigger_id(group)))
                }
                None => Task::none(),
            };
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
        } else if block_type == BlockType::Transclusion {
            let Some(target) =
                self.pick_transclusion_target(pane_id, "Choose document to transclude")
            else {
                return focus_task;
            };
            BlockData::transclusion(target)
        } else {
            block_type.default_data()
        };
        self.record_block_type_choice(block_type);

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
            tab.clear_block_selection();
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

    /// Focuses a popover filter input on desktop pointers, while leaving it unfocused on touch
    /// screens and mobile targets so the soft keyboard does not cover newly opened popovers.
    pub(super) fn focus_popup_input_for_pointer(&mut self, id: &'static str) -> Task<Message> {
        if self.input.last_input_was_touch || crate::platform::uses_virtual_ime() {
            Task::none()
        } else {
            self.focus_popup_input(id)
        }
    }

    fn handle_block_gripper_press(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        anchor_x: f32,
        anchor_y: f32,
    ) -> Task<Message> {
        self.focus_pane_and_sync(pane_id);
        if self.input.shift_held {
            self.toggle_shift_block_selection(pane_id, block_idx, anchor_x, anchor_y);
            return if self.overlay.is_block_menu() {
                self.focus_popup_input_for_pointer(BLOCK_MENU_SEARCH_ID)
            } else {
                Task::none()
            };
        }
        self.dismiss_pane_popups();
        let start_wy = if self.input.last_input_was_touch {
            None
        } else {
            Some(
                self.workspace
                    .active_tab_of(pane_id)
                    .and_then(|e| self.tab_models.get(&e.tab_id))
                    .map(|t| {
                        if t.last_pointer_window_y > 0.0 {
                            t.last_pointer_window_y
                        } else {
                            t.canvas_origin_y + anchor_y + 12.0
                        }
                    })
                    .unwrap_or(anchor_y + 48.0),
            )
        };
        self.drag = ActiveDrag::Block(BlockDragState {
            pane_id,
            from_block: block_idx,
            anchor_x,
            anchor_y,
            start_window_y: start_wy,
            grab_offset_y: None,
            moved: false,
            drop_idx: block_idx,
            drop_indicator: None,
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
        if let Some(mut menu) = next_menu {
            menu.selected = self.initial_block_menu_selected(menu.pane_id, menu.block_idx);
            self.open_overlay(ActiveOverlay::BlockMenu(menu));
        } else {
            self.overlay.close_block_menu();
        }
    }

    fn handle_block_drag_move(&mut self, window_y: f32, from_touch: bool) {
        if from_touch && !self.input.last_input_was_touch {
            self.input.last_input_was_touch = true;
            if let ActiveDrag::Block(drag) = &mut self.drag
                && !drag.moved
            {
                drag.start_window_y = Some(window_y);
                drag.grab_offset_y = None;
            }
        }
        let threshold = if from_touch || self.input.last_input_was_touch {
            8.0
        } else {
            6.0
        };
        let drag_snapshot = {
            let ActiveDrag::Block(drag) = &mut self.drag else {
                return;
            };
            let start_y = *drag.start_window_y.get_or_insert(window_y);
            if (window_y - start_y).abs() > threshold {
                drag.moved = true;
            }
            if !drag.moved {
                return;
            }
            let Some(tab_entry) = self.workspace.active_tab_of(drag.pane_id) else {
                return;
            };
            let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
                return;
            };
            let local_y = window_y - tab.canvas_origin_y;
            let grab_offset_y = *drag.grab_offset_y.get_or_insert_with(|| {
                let start_local_y = start_y - tab.canvas_origin_y;
                let from_rect = tab
                    .visible_blocks
                    .iter()
                    .copied()
                    .find(|br| br.block_idx == drag.from_block);
                compute_drag_grab_offset_y(start_local_y, from_rect)
            });
            let effective_local_y = local_y - grab_offset_y;
            let vp_h = tab.last_viewport_height.max(120.0);
            let drag_indices = block_drag_indices(tab, drag.from_block);
            let (max_scroll, invalid, source_spans, total_ghost_h, resolved) = {
                let total_blocks = tab.doc.read(DocumentBuffer::block_count);
                let (raw_drop_idx, raw_drop_y) =
                    tab.compute_block_drop_target(effective_local_y, total_blocks);
                let first_drag_idx = drag_indices.iter().copied().min();
                let (max_scroll, spans, total_h, home_top_y) = tab.doc.read(|buf| {
                    let max_s = (buf.total_height() - f64::from(vp_h) + 200.0).max(0.0);
                    let (spans, total_h) = compute_drag_source_spans(buf, &drag_indices);
                    let home_top = resolve_drag_home_top_y(tab, buf, first_drag_idx);
                    (max_s, spans, total_h, home_top)
                });
                let resolved = crate::motion::canonicalize_drag_drop_target(
                    &drag_indices,
                    raw_drop_idx,
                    raw_drop_y,
                    home_top_y,
                );
                let invalid = tab.doc.read(|buf| {
                    super::transclusion_ops::is_drop_gap_invalid_for_drag(
                        buf,
                        &drag_indices,
                        resolved.drop_idx,
                    )
                });
                (max_scroll, invalid, spans, total_h, resolved)
            };
            const EDGE_BAND: f32 = 44.0;
            if max_scroll > 0.0 {
                if local_y < EDGE_BAND && window_y < start_y && tab.scroll_y > 0.0 {
                    let t = ((EDGE_BAND - local_y) / EDGE_BAND).clamp(0.15, 1.0);
                    tab.scroll_y = (tab.scroll_y - f64::from(14.0 * t)).max(0.0);
                } else if local_y > vp_h - EDGE_BAND
                    && window_y > start_y
                    && tab.scroll_y < max_scroll
                {
                    let t = ((local_y - (vp_h - EDGE_BAND)) / EDGE_BAND).clamp(0.15, 1.0);
                    tab.scroll_y = (tab.scroll_y + f64::from(14.0 * t)).min(max_scroll);
                }
            }
            drag.drop_idx = resolved.drop_idx;
            drag.drop_indicator = Some(crate::render_list::DropIndicator {
                y: resolved.drop_y,
                invalid,
            });
            (
                drag.pane_id.0,
                source_spans,
                (!invalid).then_some((resolved.drop_idx, resolved.drop_y)),
                total_ghost_h,
                resolved.is_home_slot,
            )
        };
        self.motion
            .sync_block_drag_parting_target(crate::motion::BlockDragPartingSync {
                pane_id: drag_snapshot.0,
                source_spans: &drag_snapshot.1,
                drop_target: drag_snapshot.2,
                total_ghost_height_px: drag_snapshot.3,
                is_home_slot: drag_snapshot.4,
            });
    }

    fn handle_block_drag_release(&mut self) -> Task<Message> {
        self.motion.clear_block_drag_parting();
        let drag = match std::mem::take(&mut self.drag) {
            ActiveDrag::Block(drag) => drag,
            other => {
                self.drag = other;
                return Task::none();
            }
        };
        if !drag.moved {
            if let Some(tab_id) = self.workspace.active_tab_of(drag.pane_id).map(|e| e.tab_id)
                && let Some(tab) = self.tab_models.get_mut(&tab_id)
            {
                if !tab.selected_blocks.contains(&drag.from_block) {
                    tab.clear_block_selection();
                    tab.selected_blocks.insert(drag.from_block);
                }
                tab.session.clear_selection();
            }
            let selected = self.initial_block_menu_selected(drag.pane_id, drag.from_block);
            self.open_overlay(ActiveOverlay::BlockMenu(BlockMenuState {
                pane_id: drag.pane_id,
                block_idx: drag.from_block,
                x: drag.anchor_x,
                y: drag.anchor_y,
                query: String::new(),
                selected,
                open_submenu: None,
            }));
            return self.focus_popup_input_for_pointer(BLOCK_MENU_SEARCH_ID);
        }
        let Some(tab_entry) = self.workspace.active_tab_of(drag.pane_id).cloned() else {
            return Task::none();
        };
        self.clear_block_hover();
        if drag.drop_indicator.is_some_and(|ind| ind.invalid) {
            if let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) {
                tab.clear_block_selection();
            }
            return self.focus_editor();
        }
        let drag_indices = self
            .tab_models
            .get(&tab_entry.tab_id)
            .map(|tab| block_drag_indices(tab, drag.from_block))
            .unwrap_or_default();
        if self
            .try_route_block_drag_to_transclusion(drag.pane_id, &drag_indices, drag.drop_idx)
            .is_some()
        {
            if let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) {
                tab.clear_block_selection();
            }
            return self.focus_editor();
        }
        let landed_range = self
            .tab_models
            .get_mut(&tab_entry.tab_id)
            .and_then(|tab| commit_block_drag_move(tab, &drag));
        let focus_task = self.focus_editor();
        if let Some((first_block, last_block)) = landed_range {
            self.motion.trigger_range_flash(
                drag.pane_id.0,
                crate::render_list::FlashScope::WholeBlocks {
                    first_block,
                    last_block,
                },
                crate::render_list::FlashKind::ActionChange,
            );
            self.mark_document_dirty(tab_entry.doc_id);
        }
        focus_task
    }

    fn handle_insert_picker_clipboard_loaded(&mut self, text: Option<String>) -> Task<Message> {
        if let ActiveOverlay::InsertPicker(picker) = &mut self.overlay
            && picker.is_insert()
        {
            picker.clipboard_text = text.filter(|s| !s.trim().is_empty());
        }
        Task::none()
    }

    /// Single authority resolving whether `InsertPicker` offers pasting structured blocks from
    /// an in-app Copy/Cut or Markdown parsed from external clipboard text.
    pub(super) fn resolve_insert_picker_paste(
        &self,
        picker: &InsertPickerState,
    ) -> Option<InsertPastePayload> {
        picker
            .is_insert()
            .then(|| {
                resolve_blocks_to_paste(
                    self.copied_blocks.as_ref(),
                    picker.clipboard_text.as_deref(),
                )
            })
            .flatten()
    }

    pub(super) fn resolve_insert_picker_paste_for_submit(
        &self,
        picker: &InsertPickerState,
    ) -> Option<(usize, InsertPastePayload)> {
        let BlockPickerMode::Insert { insert_at } = picker.mode else {
            return None;
        };
        let payload = self.resolve_insert_picker_paste(picker)?;
        let q = picker.query.trim().to_ascii_lowercase();
        let matched = !q.is_empty()
            && ("paste blocks".contains(&q)
                || payload.label().to_ascii_lowercase().contains(&q));
        matched.then_some((insert_at, payload))
    }

    fn handle_paste_blocks_below_ready(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
        text: Option<String>,
    ) -> Task<Message> {
        let Some(payload) = resolve_blocks_to_paste(self.copied_blocks.as_ref(), text.as_deref())
        else {
            self.status_toast = "Clipboard is empty".into();
            return self.focus_editor();
        };
        self.commit_paste_blocks_payload(pane_id, insert_at, payload)
    }

    fn handle_insert_picker_paste_blocks(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
    ) -> Task<Message> {
        let payload = match self.overlay.as_insert_picker() {
            Some(picker) => self.resolve_insert_picker_paste(picker),
            None => resolve_blocks_to_paste(self.copied_blocks.as_ref(), None),
        };
        self.overlay.close_insert_picker();
        let Some(payload) = payload else {
            return self.focus_editor();
        };
        self.commit_paste_blocks_payload(pane_id, insert_at, payload)
    }

    fn commit_paste_blocks_payload(
        &mut self,
        pane_id: PaneId,
        insert_at: usize,
        payload: InsertPastePayload,
    ) -> Task<Message> {
        let focus_task = self.focus_editor();
        let blocks = payload.into_blocks();
        if blocks.is_empty() {
            return focus_task;
        }
        let mut inserted_range: Option<(usize, usize)> = None;
        let mut inserted_meta = false;
        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let prev_block = tab.session.cursor.block;
            if prev_block < doc.block_count() {
                doc.commit_transient_edit(prev_block);
            }
            let before_count = doc.block_count();
            let out = doc.insert_blocks(insert_at, blocks, tab.session.cursor);
            let added = doc.block_count().saturating_sub(before_count);
            if added > 0 {
                let first = out.dirty_blocks.start;
                let last = (first + added - 1).min(doc.block_count().saturating_sub(1));
                inserted_range = Some((first, last));
                inserted_meta = first == 0 && doc.has_metadata_block();
                tab.session.cursor = out.new_cursor;
                tab.session.clear_selection();
                tab.clear_block_selection();
                if inserted_meta {
                    tab.visible_metadata = None;
                    tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
                }
                tab.scroll_caret_into_view(doc);
            }
        });
        if let Some((first_block, last_block)) = inserted_range {
            if inserted_meta {
                self.sync_metadata_abstract_editors();
            }
            self.motion.trigger_range_flash(
                pane_id.0,
                crate::render_list::FlashScope::WholeBlocks {
                    first_block,
                    last_block,
                },
                crate::render_list::FlashKind::ActionChange,
            );
            let count = last_block - first_block + 1;
            self.status_toast = block_action_toast("Pasted", count);
        }
        Task::batch([focus_task, edit_task])
    }

    /// Captures selected blocks (or `block_idx`) as structured `BlockData` plus Markdown without
    /// clearing `tab.selected_blocks`, so `Cut` can reuse the intact selection for deletion.
    fn capture_blocks_for_clipboard(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Option<(Vec<BlockData>, String, usize)> {
        let tab_id = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id)?;
        let (blocks, markdown, count) = self.tab_models.get_mut(&tab_id).and_then(|tab| {
            let targets: Vec<usize> = if tab.selected_blocks.is_empty() {
                vec![block_idx]
            } else {
                tab.selected_blocks.iter().copied().collect()
            };
            let (blocks, md) = tab.doc.read(|doc| capture_blocks_from_doc(doc, &targets));
            if blocks.is_empty() && md.is_empty() {
                return None;
            }
            if !md.is_empty() {
                tab.session.kill_ring.push(md.clone(), false, false);
            }
            let count = if !blocks.is_empty() {
                blocks.len()
            } else {
                targets.len()
            };
            Some((blocks, md, count))
        })?;
        self.copied_blocks = (!blocks.is_empty()).then(|| super::CopiedBlocksClipboard {
            blocks: blocks.clone(),
            markdown: markdown.clone(),
        });
        Some((blocks, markdown, count))
    }

    fn handle_block_menu_copy(&mut self, pane_id: PaneId, block_idx: usize) -> Task<Message> {
        self.overlay.close_block_menu();
        let focus_task = self.focus_editor();
        let captured = self.capture_blocks_for_clipboard(pane_id, block_idx);
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|e| e.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
        {
            tab.clear_block_selection();
        }
        if let Some((_, md, count)) = captured {
            self.status_toast = block_action_toast("Copied", count);
            return Task::batch([focus_task, clipboard::write(md)]);
        }
        focus_task
    }

    fn handle_block_menu_cut(&mut self, pane_id: PaneId, block_idx: usize) -> Task<Message> {
        self.overlay.close_block_menu();
        self.clear_block_hover();
        let captured = self.capture_blocks_for_clipboard(pane_id, block_idx);
        let focus_task = self.focus_editor();
        let delete_task = self.apply_block_menu_op(pane_id, block_idx, true, |doc, targets, cur| {
            doc.delete_blocks(targets, cur).new_cursor
        });
        if let Some((_, md, count)) = captured {
            self.status_toast = block_action_toast("Cut", count);
            return Task::batch([focus_task, delete_task, clipboard::write(md)]);
        }
        Task::batch([focus_task, delete_task])
    }

    fn apply_block_menu_op<F>(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        allow_full_span_parent: bool,
        op: F,
    ) -> Task<Message>
    where
        F: FnOnce(&mut DocumentBuffer, &[usize], DocPos) -> DocPos,
    {
        let targets: Vec<usize> = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map_or_else(
                || vec![block_idx],
                |tab| {
                    if tab.selected_blocks.is_empty() {
                        vec![block_idx]
                    } else {
                        tab.selected_blocks.iter().copied().collect()
                    }
                },
            );
        let mut op_slot = Some(op);
        let routed = self.try_route_block_menu_op_to_transclusion(
            pane_id,
            &targets,
            allow_full_span_parent,
            |doc, t_targets, cur| op_slot.take().map_or(cur, |f| f(doc, t_targets, cur)),
        );
        if routed {
            return Task::none();
        }
        let Some(op) = op_slot.take() else {
            return Task::none();
        };
        let mut flash_blocks: Option<(usize, usize)> = None;
        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let cur = tab.session.cursor;
            let new_cursor = op(doc, &targets, cur);
            tab.session.cursor = new_cursor;
            tab.session.clear_selection();
            tab.clear_block_selection();
            if doc.block_count() > 0 {
                let first = targets
                    .first()
                    .copied()
                    .unwrap_or(new_cursor.block)
                    .min(doc.block_count() - 1);
                let last = targets
                    .last()
                    .copied()
                    .unwrap_or(new_cursor.block)
                    .max(new_cursor.block)
                    .min(doc.block_count() - 1);
                flash_blocks = Some((first.min(last), first.max(last)));
            }
        });
        if let Some((first_block, last_block)) = flash_blocks {
            self.motion.trigger_range_flash(
                pane_id.0,
                crate::render_list::FlashScope::WholeBlocks {
                    first_block,
                    last_block,
                },
                crate::render_list::FlashKind::ActionChange,
            );
        }
        edit_task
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
                tab.clear_block_selection();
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
            Message::ContextCut => self
                .try_route_context_command_to_transclusion(EditorCommand::KillRegion)
                .unwrap_or_else(|| self.run_context_command(EditorCommand::KillRegion, true)),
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
            Message::ContextUndo => self
                .try_route_context_command_to_transclusion(EditorCommand::Undo)
                .unwrap_or_else(|| self.run_context_command(EditorCommand::Undo, true)),
            Message::ContextRedo => self
                .try_route_context_command_to_transclusion(EditorCommand::Redo)
                .unwrap_or_else(|| self.run_context_command(EditorCommand::Redo, true)),
            Message::ContextInsertCitation => self.insert_citation_trigger_in_focused_pane(),
            Message::ContextOpenLink(pane_id, target) => {
                self.overlay.close_context_menu();
                self.handle_link_activated(pane_id, &target)
            }
            _ => Task::none(),
        }
    }

    fn paste_clipboard_into_focused_pane(&mut self, clip: Option<String>) -> Task<Message> {
        if let Some(task) = self.try_route_paste_to_transclusion(clip.clone()) {
            return task;
        }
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
}

pub(super) enum InsertPastePayload {
    StructuredBlocks {
        blocks: Vec<BlockData>,
        label: String,
    },
    ClipboardMarkdown {
        text: String,
        label: String,
    },
}

impl InsertPastePayload {
    pub(super) fn label(&self) -> &str {
        match self {
            Self::StructuredBlocks { label, .. } | Self::ClipboardMarkdown { label, .. } => label,
        }
    }

    fn into_blocks(self) -> Vec<BlockData> {
        match self {
            Self::StructuredBlocks { blocks, .. } => blocks,
            Self::ClipboardMarkdown { text, .. } => folio_core::parse_markdown_to_blocks(&text),
        }
    }
}

fn resolve_blocks_to_paste(
    copied: Option<&super::CopiedBlocksClipboard>,
    external_clipboard: Option<&str>,
) -> Option<InsertPastePayload> {
    let ext = external_clipboard.filter(|s| !s.trim().is_empty());
    if let Some(c) = copied
        && !c.blocks.is_empty()
        && ext.is_none_or(|clip| clip.trim() == c.markdown.trim())
    {
        return Some(InsertPastePayload::StructuredBlocks {
            label: block_action_toast("Paste", c.blocks.len()),
            blocks: c.blocks.clone(),
        });
    }
    let clip = ext?;
    let parsed = folio_core::parse_markdown_to_blocks(clip);
    (!parsed.is_empty()).then(|| InsertPastePayload::ClipboardMarkdown {
        label: block_action_toast("Paste", parsed.len()),
        text: clip.to_owned(),
    })
}

fn capture_blocks_from_doc(doc: &DocumentBuffer, targets: &[usize]) -> (Vec<BlockData>, String) {
    let mut captured = Vec::with_capacity(targets.len());
    for &i in targets {
        if i >= doc.block_count() {
            continue;
        }
        let blk = doc.block(i);
        if blk.transclusion_id.is_none() && !matches!(blk.data, BlockData::DocumentMetadata(_)) {
            captured.push(blk.data.clone());
        }
    }
    let md = crate::doc_widget::selected_blocks_to_markdown(doc, targets);
    (captured, md)
}

fn block_action_toast(verb: &str, count: usize) -> String {
    if count == 1 {
        format!("{verb} block")
    } else {
        format!("{verb} {count} blocks")
    }
}

fn resolve_drag_home_top_y(
    tab: &crate::doc_widget::LiveTabModel,
    buf: &DocumentBuffer,
    first_drag_idx: Option<usize>,
) -> Option<f32> {
    let first = first_drag_idx?;
    if let Some(br) = tab.visible_blocks.iter().find(|br| br.block_idx == first) {
        return Some(br.y);
    }
    (first < buf.block_count()).then(|| {
        (buf.block_y_offset(first)
            + f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)
            - tab.scroll_y) as f32
    })
}

fn compute_drag_grab_offset_y(
    start_local_y: f32,
    from_block_rect: Option<crate::render_list::VisibleBlockRect>,
) -> f32 {
    let Some(br) = from_block_rect else {
        return 0.0;
    };
    let lo = br.y + 4.0;
    let hi = (br.y + br.height - 4.0).max(lo);
    start_local_y - start_local_y.clamp(lo, hi)
}

fn block_drag_indices(tab: &crate::doc_widget::LiveTabModel, from_block: usize) -> Vec<usize> {
    if tab.selected_blocks.len() > 1 && tab.selected_blocks.contains(&from_block) {
        tab.selected_blocks.iter().copied().collect()
    } else {
        vec![from_block]
    }
}

fn compute_drag_source_spans(
    doc: &DocumentBuffer,
    drag_indices: &[usize],
) -> (Vec<(usize, f32)>, f32) {
    let mut sorted: Vec<usize> = drag_indices
        .iter()
        .copied()
        .filter(|&i| i < doc.block_count())
        .collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut spans: Vec<(usize, f32)> = Vec::new();
    let mut total_h = 0.0_f32;
    let mut i = 0usize;
    while i < sorted.len() {
        let mut end = sorted[i];
        let mut run_h = doc.block(end).height().max(24.0);
        while i + 1 < sorted.len() && sorted[i + 1] == end + 1 {
            i += 1;
            end = sorted[i];
            run_h += doc.block(end).height().max(24.0);
        }
        total_h += run_h;
        spans.push((end + 1, run_h));
        i += 1;
    }
    (spans, total_h)
}

fn commit_block_drag_move(
    tab: &mut crate::doc_widget::LiveTabModel,
    drag: &BlockDragState,
) -> Option<(usize, usize)> {
    let doc_handle = tab.doc.clone();
    let cur = tab.session.cursor;
    let landed = doc_handle.edit(EditOrigin::User, |doc| {
        if tab.selected_blocks.len() > 1 && tab.selected_blocks.contains(&drag.from_block) {
            let indices: Vec<usize> = tab.selected_blocks.iter().copied().collect();
            let count = indices.len();
            let before_count = indices.iter().filter(|&&i| i < drag.drop_idx).count();
            let prev_ver = doc.version();
            let out = doc.move_blocks(&indices, drag.drop_idx, cur);
            if doc.version() == prev_ver {
                return None;
            }
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            let first = drag.drop_idx.saturating_sub(before_count);
            let last = (first + count.saturating_sub(1)).min(doc.block_count().saturating_sub(1));
            return Some((first.min(last), last));
        }
        let from = drag.from_block;
        let gap = drag.drop_idx;
        if gap == from || gap == from + 1 {
            return None;
        }
        let target = gap.saturating_sub(usize::from(gap > from + 1));
        let prev_ver = doc.version();
        let out = doc.move_block(from, target, cur);
        if doc.version() == prev_ver {
            return None;
        }
        tab.session.cursor = out.new_cursor;
        tab.session.clear_selection();
        let clamped = target.min(doc.block_count().saturating_sub(1));
        Some((clamped, clamped))
    });
    tab.clear_block_selection();
    landed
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
