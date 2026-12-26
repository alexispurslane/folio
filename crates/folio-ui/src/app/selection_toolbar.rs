//! Notion-style floating selection formatting toolbar (Bold, Italic, Underline, Strikethrough,
//! and inline-expanding Link URL editor) pinned above highlighted prose in the active pane.

use super::{ActiveOverlay, FolioApp, Message};
use crate::PANE_HEADER_SLOT_HEIGHT_PX;
use crate::doc_widget::{LiveTabModel, UnclampedPin};
use crate::icons;
use crate::kit;
use crate::workspace::PaneId;
use folio_core::{ActiveInlineFormats, BlockType, DocPos, InlineFormatKind, word_range_at};
use folio_typo::Rect;
use iced::widget::{Id, container, row};
use iced::{Alignment, Element, Length, Task};

/// Iced widget ID for the floating selection formatting toolbar.
pub const SELECTION_TOOLBAR_ID: &str = "selection-format-toolbar";

/// Iced widget ID for the compact floating multi-block selection pill (`⋮⋮ | N blocks ▾`).
pub const MULTI_BLOCK_SELECTION_PILL_ID: &str = "multi-block-selection-pill";

/// Iced widget ID for the drag gripper (`⋮⋮`) inside the compact multi-block selection pill.
pub const MULTI_BLOCK_GRIPPER_ID: &str = "multi-block-drag-gripper";

/// Iced widget ID for the Copy button inside the floating selection toolbar.
pub const SELECTION_COPY_BUTTON_ID: &str = "selection-copy-button";

/// Iced widget ID for the Cut button inside the floating selection toolbar.
pub const SELECTION_CUT_BUTTON_ID: &str = "selection-cut-button";

/// Iced widget ID for the Paste button inside the floating selection toolbar.
pub const SELECTION_PASTE_BUTTON_ID: &str = "selection-paste-button";

/// Iced widget ID for the Bold toggle button inside the floating selection toolbar.
pub const SELECTION_BOLD_BUTTON_ID: &str = "selection-bold-button";

/// Iced widget ID for the Italic toggle button inside the floating selection toolbar.
pub const SELECTION_ITALIC_BUTTON_ID: &str = "selection-italic-button";

/// Iced widget ID for the Underline toggle button inside the floating selection toolbar.
pub const SELECTION_UNDERLINE_BUTTON_ID: &str = "selection-underline-button";

/// Iced widget ID for the Strikethrough toggle button inside the floating selection toolbar.
pub const SELECTION_STRIKE_BUTTON_ID: &str = "selection-strike-button";

/// Iced widget ID for the Link icon toggle button inside the floating selection toolbar.
pub const SELECTION_LINK_BUTTON_ID: &str = "selection-link-button";

/// Iced widget ID for the inline Link URL text input when Link is expanded.
pub const SELECTION_LINK_INPUT_ID: &str = "selection-link-url-input";

/// Iced widget ID for the Unlink button inside the expanded Link editor.
pub const SELECTION_UNLINK_BUTTON_ID: &str = "selection-unlink-button";

/// User interactions emitted by the floating selection formatting toolbar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionFormatAction {
    Copy,
    Cut,
    Paste,
    Toggle(InlineFormatKind),
    OpenLinkEditor,
    LinkUrlChanged(String),
    ApplyLink,
    RemoveLink,
    CloseLinkEditor,
}

/// Resolved active text selection eligible for the floating selection toolbar.
pub(super) struct ActiveSelectionInfo {
    pub(super) pane_id: PaneId,
    pub(super) end_block: usize,
    pub(super) formats: ActiveInlineFormats,
    /// `true` for single-block prose supporting inline Markdown formatting and links; `false`
    /// for cross-block partial selections or non-prose editable blocks (clipboard actions only).
    pub(super) inline_formatting_allowed: bool,
    /// `true` when the selection touches a read-only block (`BibliographyEntry` or
    /// `DocumentMetadata`), restricting Bubble C strictly to `Copy`.
    pub(super) read_only: bool,
    pub(super) anchor_rect: Rect,
    pub(super) min_window_x: f32,
    pub(super) min_window_y: f32,
}

/// Resolved active whole-block selection eligible for the floating multi-block bubble.
pub(super) struct MultiBlockPillInfo {
    pub(super) pane_id: PaneId,
    pub(super) anchor_block: usize,
    pub(super) last_block: usize,
    pub(super) is_sole_metadata: bool,
    /// `true` when the selected blocks form a contiguous span starting on an inline-pasteable
    /// block type with no read-only (`BibliographyEntry` / `DocumentMetadata`) blocks included.
    pub(super) inline_paste_allowed: bool,
    /// Pane-local anchor rectangle of the first visible selected block.
    pub(super) local_anchor: Rect,
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) min_window_x: f32,
    pub(super) min_window_y: f32,
}

impl FolioApp {
    pub(super) fn active_window_multi_block_pill(&self) -> Option<MultiBlockPillInfo> {
        if !self.uses_active_block_handle()
            || self.drag.is_active()
            || self.overlay.is_open()
            || self.is_wordstar_hud_visible()
        {
            return None;
        }
        let pane_id = self.workspace.focused_pane;
        let tab = self.active_tab_model()?;
        if tab.is_drag_selecting()
            || tab.touch_handle_anchor.is_some()
            || tab.selected_blocks.is_empty()
        {
            return None;
        }
        let first_block = *tab.selected_blocks.iter().next()?;
        let last_block = *tab.selected_blocks.iter().next_back()?;
        let selected_count = tab.selected_blocks.len();
        let vp_w = tab
            .last_viewport_width
            .max(self.pane_effective_viewport_size(pane_id).width)
            .max(200.0);
        let vp_h = tab
            .last_viewport_height
            .max(self.pane_effective_viewport_size(pane_id).height)
            .max(120.0);
        let local_anchor = tab
            .visible_blocks
            .iter()
            .copied()
            .find(|br| br.block_idx == first_block)
            .or_else(|| {
                tab.visible_blocks
                    .iter()
                    .copied()
                    .find(|br| tab.selected_blocks.contains(&br.block_idx))
            })
            .filter(|br| br.y + br.height > 0.0 && br.y < vp_h)
            .map(|br| Rect {
                x: br.x,
                y: br.y,
                width: br.width,
                height: br.height,
            })
            .or_else(|| {
                tab.doc.read(|doc| {
                    if first_block >= doc.block_count() {
                        return None;
                    }
                    let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
                    let start_y = (doc.block_y_offset(first_block) + top_pad - tab.scroll_y) as f32;
                    let clamped_last = last_block.min(doc.block_count().saturating_sub(1));
                    let end_y = (doc.block_y_offset(clamped_last) + top_pad - tab.scroll_y) as f32
                        + doc.block(clamped_last).height().max(24.0);
                    if end_y <= 0.0 || start_y >= vp_h {
                        return None;
                    }
                    let frame_typo = folio_typo::clamped_frame_typography(&self.typo, vp_w);
                    let mx = folio_typo::responsive_centered_margin_x(vp_w, frame_typo.measure_px);
                    Some(Rect {
                        x: mx,
                        y: start_y.max(4.0),
                        width: frame_typo.measure_px,
                        height: (end_y - start_y).max(24.0),
                    })
                })
            })?;
        let contiguous = last_block.saturating_sub(first_block) + 1 == selected_count;
        let (is_sole_metadata, inline_paste_allowed) = tab.doc.read(|doc| {
            let count = doc.block_count();
            let first_bt = (first_block < count).then(|| doc.block(first_block).data.block_type());
            let is_sole_meta =
                selected_count == 1 && first_bt == Some(BlockType::DocumentMetadata);
            let inline_ok = contiguous
                && last_block < count
                && first_bt.is_some_and(super::block_type_accepts_inline_paste)
                && (first_block..=last_block).all(|idx| {
                    !matches!(
                        doc.block(idx).data.block_type(),
                        BlockType::BibliographyEntry | BlockType::DocumentMetadata
                    )
                });
            (is_sole_meta, inline_ok)
        });
        let (origin_x, origin_y, left_w, top_h) = self.pane_canvas_window_origin(pane_id);
        Some(MultiBlockPillInfo {
            pane_id,
            anchor_block: first_block,
            last_block,
            is_sole_metadata,
            inline_paste_allowed,
            local_anchor,
            origin_x,
            origin_y,
            min_window_x: left_w + 8.0,
            min_window_y: top_h + 4.0,
        })
    }

    pub(super) fn view_multi_block_selection_pill<'a>(
        &'a self,
        info: &MultiBlockPillInfo,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let insert_at = info.last_block + 1;
        let (paste_footprint, paste_action) = super::clipboard_state::resolve_block_bubble_paste(
            self.clipboard.kind(),
            info.inline_paste_allowed,
            info.pane_id,
            insert_at,
        );
        let bubble_sz = kit::block_action_bubble_size(kit::BlockBubbleFootprint {
            has_copy_cut: !info.is_sole_metadata,
            paste: paste_footprint,
        });

        let anchor_win_x = info.origin_x + info.local_anchor.x;
        let anchor_win_y = info.origin_y + info.local_anchor.y;
        let center_x = anchor_win_x + info.local_anchor.width * 0.5;
        let px = (center_x - bubble_sz.width * 0.5).max(info.min_window_x);
        let py = (anchor_win_y - bubble_sz.height - 10.0).max(info.min_window_y);

        let local_menu_x = (px - info.origin_x).max(8.0);
        let local_menu_y = (py - info.origin_y + bubble_sz.height + 6.0).max(8.0);

        let bubble = kit::block_action_bubble(
            kit::BlockActionBubbleSpec {
                bubble_id: MULTI_BLOCK_SELECTION_PILL_ID,
                gripper_id: MULTI_BLOCK_GRIPPER_ID,
                insert_id: crate::BLOCK_INSERT_BOTTOM_BUTTON_ID,
                on_gripper_press: Message::BlockGripperPress(
                    info.pane_id,
                    info.anchor_block,
                    local_menu_x,
                    local_menu_y,
                ),
                on_gripper_release: Message::BlockDragRelease,
                selection_actions: kit::BlockBubbleSelectionActions {
                    copy_cut: (!info.is_sole_metadata).then_some((
                        Message::BlockMenuCopy(info.pane_id, info.anchor_block),
                        Message::BlockMenuCut(info.pane_id, info.anchor_block),
                    )),
                    on_delete: Message::RequestDeleteBlocks(info.pane_id, info.anchor_block),
                },
                paste_action,
                on_insert_below: Message::OpenInsertPicker(
                    info.pane_id,
                    insert_at,
                    local_menu_x,
                    local_menu_y,
                ),
            },
            p,
        );

        UnclampedPin::clamped(bubble, px, py, 8.0).into()
    }

    pub(super) fn active_selection_for_toolbar(
        &self,
        pane_id: PaneId,
        tab: &LiveTabModel,
    ) -> Option<ActiveSelectionInfo> {
        if pane_id != self.workspace.focused_pane {
            return None;
        }
        if self.drag.is_active() || self.overlay.blocks_selection_toolbar() {
            return None;
        }
        if tab.is_drag_selecting()
            || tab.touch_handle_anchor.is_some()
            || !tab.selected_blocks.is_empty()
        {
            return None;
        }
        let sel = tab.session.selection()?;
        if sel.start >= sel.end {
            return None;
        }
        let same_block = sel.start.block == sel.end.block;
        let (formats, inline_formatting_allowed, read_only, block_y_span) = tab.doc.read(|doc| {
            if sel.end.block >= doc.block_count() {
                return None;
            }
            let read_only = (sel.start.block..=sel.end.block).any(|idx| {
                matches!(
                    doc.block(idx).data.block_type(),
                    BlockType::BibliographyEntry | BlockType::DocumentMetadata
                )
            });
            let inline_ok = same_block
                && !read_only
                && doc.block(sel.start.block).data.supports_inline_markdown();
            if !self.uses_active_block_handle()
                && !inline_ok
                && !self.overlay.is_selection_link_editor()
            {
                return None;
            }
            let top = (doc.block_y_offset(sel.start.block)
                + f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)
                - tab.scroll_y) as f32;
            let end_top = (doc.block_y_offset(sel.end.block)
                + f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)
                - tab.scroll_y) as f32;
            let end_height = doc.block(sel.end.block).height().max(1.0);
            let formats = if inline_ok {
                doc.active_inline_formats(sel.clone())
            } else {
                ActiveInlineFormats::default()
            };
            Some((formats, inline_ok, read_only, (top, end_top + end_height)))
        })?;
        let local_anchor = if tab.last_selection_rect_for.as_ref() == Some(&sel) {
            let rect = tab.last_selection_rect?;
            let vh = tab.last_viewport_height.max(1.0);
            if rect.y + rect.height <= 0.0 || rect.y >= vh {
                return None;
            }
            rect
        } else {
            let vh = tab.last_viewport_height.max(120.0);
            let (block_top, block_bot) = block_y_span;
            if block_bot <= 0.0 || block_top >= vh {
                return None;
            }
            tab.last_selection_handles
                .map(|h| h.start_caret)
                .filter(|r| r.y + r.height > 0.0 && r.y < vh)
                .unwrap_or_else(|| tab.current_caret_rect())
        };
        let (origin_x, origin_y, left_w, top_h) = self.pane_canvas_window_origin(pane_id);
        let anchor_rect = Rect {
            x: origin_x + local_anchor.x,
            y: origin_y + local_anchor.y,
            width: local_anchor.width,
            height: local_anchor.height,
        };
        Some(ActiveSelectionInfo {
            pane_id,
            end_block: sel.end.block,
            formats,
            inline_formatting_allowed,
            read_only,
            anchor_rect,
            min_window_x: left_w + 8.0,
            min_window_y: top_h + 4.0,
        })
    }

    pub(super) fn active_window_selection_for_toolbar(&self) -> Option<ActiveSelectionInfo> {
        if self.settings.keymap_mode == folio_core::KeymapMode::WordStar
            && !self.overlay.is_selection_link_editor()
        {
            return None;
        }
        let pane_id = self.workspace.focused_pane;
        let tab = self.active_tab_model()?;
        self.active_selection_for_toolbar(pane_id, tab)
    }

    /// Returns `(origin_x, origin_y, left_sidebar_w, top_chrome_h)` for `pane_id`'s document
    /// canvas in window-space logical pixels, shared by window-level anchored popovers and the
    /// selection formatting toolbar.
    pub(super) fn pane_canvas_window_origin(&self, pane_id: PaneId) -> (f32, f32, f32, f32) {
        let resp = self.responsive_metrics();
        let left_w = if self.settings.panels.outline_open
            && resp.left_sidebar_placement == crate::responsive::SidebarPlacement::Docked
        {
            super::inspector_view::LEFT_SIDEBAR_WIDTH
        } else {
            0.0
        };
        let top_h = if resp.uses_bottom_bar() {
            self.phone_top_strip_height()
        } else {
            resp.titlebar_height()
        } + if self.workspace.pane_count() > 1 {
            PANE_HEADER_SLOT_HEIGHT_PX
        } else {
            0.0
        };
        let safe = self.chrome.safe_insets;
        let tab = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id));
        if let Some(tab) = tab
            && (tab.canvas_origin_x > 0.0 || tab.canvas_origin_y > 0.0)
        {
            return (
                (tab.canvas_origin_x - safe.left).max(left_w),
                (tab.canvas_origin_y - safe.top).max(top_h),
                left_w,
                top_h,
            );
        }
        let pane_rect = self
            .workspace
            .pane_rects()
            .into_iter()
            .find_map(|(id, rect)| (id == pane_id).then_some(rect))
            .unwrap_or(crate::workspace::PaneRect::FULL);
        let approx_ws_w = resp.center_editor_width.max(200.0);
        let chrome_h = if resp.uses_bottom_bar() {
            top_h + resp.titlebar_height()
        } else {
            top_h
        };
        let approx_ws_h = (resp.window_size.height - chrome_h).max(160.0);
        if resp.stack_vertical_splits() {
            let pane_ids = self.workspace.pane_ids();
            let count = pane_ids.len().max(1) as f32;
            let idx = pane_ids
                .iter()
                .position(|&id| id == pane_id)
                .unwrap_or(0) as f32;
            return (left_w, top_h + (idx / count) * approx_ws_h, left_w, top_h);
        }
        (
            left_w + pane_rect.x * approx_ws_w,
            top_h + pane_rect.y * approx_ws_h,
            left_w,
            top_h,
        )
    }

    /// Selects the alphanumeric/`_` word at the caret when no selection is active inside a prose
    /// block. Returns `true` if a word was selected.
    fn select_caret_word_if_unselected(&mut self) -> bool {
        let Some(tab) = self.active_tab_model_mut() else {
            return false;
        };
        if tab.session.selection().is_some() || !tab.selected_blocks.is_empty() {
            return false;
        }
        let cursor = tab.session.cursor;
        let word = tab.doc.read(|doc| {
            if cursor.block >= doc.block_count()
                || !doc.block(cursor.block).data.supports_inline_markdown()
            {
                return None;
            }
            let text = doc.block_text(cursor.block);
            let range = word_range_at(&text, cursor.offset);
            let is_word = text[range.clone()]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '_');
            is_word.then_some(range)
        });
        let Some(range) = word else {
            return false;
        };
        tab.session.mark = Some(DocPos::new(cursor.block, range.start));
        tab.session.mark_from_shift = true;
        tab.session.cursor = DocPos::new(cursor.block, range.end);
        true
    }

    /// `Ctrl+K` (CUA) / `Ctrl+Shift+K` (both keymaps): opens the link editor on the current prose
    /// selection. With no selection, first selects the word at the caret; with no word there, does
    /// nothing.
    pub(super) fn open_link_editor_from_shortcut(&mut self, pane_id: PaneId) -> Task<Message> {
        if pane_id != self.workspace.focused_pane
            || self.drag.is_active()
            || self.overlay.blocks_selection_toolbar()
        {
            return Task::none();
        }
        if self
            .active_tab_model()
            .is_some_and(|tab| tab.session.selection().is_none())
            && !self.select_caret_word_if_unselected()
        {
            return Task::none();
        }
        // The selection must be linkable: inside one prose block. The caret is then scrolled into
        // view so the toolbar (and its URL input) has an on-screen anchor.
        let Some(tab) = self.active_tab_model_mut() else {
            return Task::none();
        };
        let linkable = tab.selected_blocks.is_empty()
            && !tab.is_drag_selecting()
            && tab.session.selection().is_some_and(|sel| {
                sel.start.block == sel.end.block
                    && sel.start.offset < sel.end.offset
                    && tab.doc.read(|doc| {
                        sel.start.block < doc.block_count()
                            && doc.block(sel.start.block).data.supports_inline_markdown()
                    })
            });
        if !linkable {
            return Task::none();
        }
        let doc = tab.doc.clone();
        doc.read(|d| tab.scroll_caret_into_view(d));
        self.update_selection_format(SelectionFormatAction::OpenLinkEditor)
    }

    /// CUA `Ctrl+B` / `Ctrl+I` / `Ctrl+U` / `Ctrl+Shift+X`: toggles `kind` on the active prose
    /// selection, on the word at the caret when unselected, or inserts/removes an empty delimiter
    /// pair around the caret on empty space.
    pub(super) fn toggle_inline_format_from_shortcut(
        &mut self,
        pane_id: PaneId,
        kind: InlineFormatKind,
    ) -> Task<Message> {
        if pane_id != self.workspace.focused_pane
            || self.drag.is_active()
            || self.overlay.blocks_selection_toolbar()
        {
            return Task::none();
        }
        let has_selection = self
            .active_tab_model()
            .is_some_and(|tab| tab.session.selection().is_some());
        if has_selection || self.select_caret_word_if_unselected() {
            return self.update_selection_format(SelectionFormatAction::Toggle(kind));
        }
        let sole_selected_block = self.active_tab_model().and_then(|tab| {
            (tab.selected_blocks.len() == 1)
                .then(|| tab.selected_blocks.iter().next().copied())
                .flatten()
        });
        if let Some(block_idx) = sole_selected_block {
            let mut flashed = false;
            let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
                if block_idx >= doc.block_count()
                    || !doc.block(block_idx).data.supports_inline_markdown()
                {
                    return;
                }
                let len = doc.block_text_len(block_idx);
                if len == 0 {
                    return;
                }
                let sel = DocPos::new(block_idx, 0)..DocPos::new(block_idx, len);
                let (_, new_sel) = doc.toggle_inline_format(sel, kind, tab.session.cursor);
                tab.session.clear_selection();
                tab.session.cursor = new_sel.end;
                flashed = true;
            });
            if flashed {
                self.motion.trigger_range_flash(
                    pane_id.0,
                    crate::render_list::FlashScope::WholeBlocks {
                        first_block: block_idx,
                        last_block: block_idx,
                    },
                    crate::render_list::FlashKind::ActionChange,
                );
            }
            return edit_task;
        }
        let (open, close) = kind.delimiters();
        self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let cur = doc.clamp_pos(tab.session.cursor);
            if !tab.selected_blocks.is_empty()
                || cur.block >= doc.block_count()
                || !doc.block(cur.block).data.supports_inline_markdown()
            {
                return;
            }
            let text = doc.block_text(cur.block).into_owned();
            let before = text.get(..cur.offset).unwrap_or("");
            let after = text.get(cur.offset..).unwrap_or("");
            if before.ends_with(open) && after.starts_with(close) {
                let start = cur.offset - open.len();
                let end = cur.offset + close.len();
                let out = doc.replace_range(
                    DocPos::new(cur.block, start)..DocPos::new(cur.block, end),
                    "",
                    cur,
                );
                tab.session.cursor = out.new_cursor;
            } else {
                let pair = format!("{open}{close}");
                let _ = doc.replace_range(cur..cur, &pair, cur);
                tab.session.cursor = DocPos::new(cur.block, cur.offset + open.len());
            }
            tab.session.clear_selection();
        })
    }

    pub(super) fn sync_selection_toolbar_on_change(&mut self) {
        self.sync_wordstar_rail_motion();
        let pane_id = self.workspace.focused_pane;
        if let Some(tab_id) = self.workspace.active_tab_of(pane_id).map(|t| t.tab_id)
            && let Some(tab) = self.tab_models.get_mut(&tab_id)
            && tab.session.selection().is_none()
            && tab.selected_blocks.is_empty()
            && tab.touch_handle_anchor.is_none()
        {
            tab.touch_selection_active = false;
            tab.last_selection_handles = None;
        }
        if !self.overlay.is_selection_link_editor() {
            return;
        }
        let still_selected = self
            .active_tab_model()
            .and_then(|tab| self.active_selection_for_toolbar(pane_id, tab))
            .is_some_and(|info| info.inline_formatting_allowed);
        if !still_selected {
            self.overlay.close_selection_link_editor();
        }
    }

    pub(super) fn update_selection_format(
        &mut self,
        action: SelectionFormatAction,
    ) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        match action {
            SelectionFormatAction::Copy => {
                self.overlay.close_selection_link_editor();
                self.update_context_menu(Message::ContextCopy)
            }
            SelectionFormatAction::Cut => {
                self.overlay.close_selection_link_editor();
                self.update_context_menu(Message::ContextCut)
            }
            SelectionFormatAction::Paste => {
                self.overlay.close_selection_link_editor();
                self.update_context_menu(Message::ContextPaste)
            }
            SelectionFormatAction::Toggle(kind) => {
                self.overlay.close_selection_link_editor();
                self.run_selection_format_edit(
                    pane_id,
                    SelectionFormatAction::Toggle(kind),
                    None,
                )
            }
            SelectionFormatAction::OpenLinkEditor => {
                let existing = self
                    .active_tab_model()
                    .and_then(|tab| self.active_selection_for_toolbar(pane_id, tab))
                    .and_then(|info| info.formats.link_url)
                    .unwrap_or_default();
                self.open_overlay(ActiveOverlay::SelectionLinkEditor { url: existing });
                self.focus_popup_input_for_pointer(SELECTION_LINK_INPUT_ID)
            }
            SelectionFormatAction::LinkUrlChanged(url) => {
                if let ActiveOverlay::SelectionLinkEditor { url: current } = &mut self.overlay {
                    *current = url;
                }
                Task::none()
            }
            SelectionFormatAction::ApplyLink => {
                let url = match std::mem::take(&mut self.overlay) {
                    ActiveOverlay::SelectionLinkEditor { url } => url,
                    other => {
                        self.overlay = other;
                        String::new()
                    }
                };
                self.run_selection_format_edit(
                    pane_id,
                    SelectionFormatAction::ApplyLink,
                    Some(&url),
                )
            }
            SelectionFormatAction::RemoveLink => {
                self.overlay.close_selection_link_editor();
                self.run_selection_format_edit(pane_id, SelectionFormatAction::RemoveLink, None)
            }
            SelectionFormatAction::CloseLinkEditor => {
                self.overlay.close_selection_link_editor();
                self.focus_editor()
            }
        }
    }

    fn run_selection_format_edit(
        &mut self,
        pane_id: PaneId,
        action: SelectionFormatAction,
        link_url: Option<&str>,
    ) -> Task<Message> {
        let focus_task = self.focus_editor();
        if let Some(edit_task) =
            self.try_route_selection_format_to_transclusion(pane_id, &action, link_url)
        {
            return Task::batch([focus_task, edit_task]);
        }
        let mut flash_scope = None;
        let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let Some(sel) = tab.session.selection() else {
                return;
            };
            let cursor = tab.session.cursor;
            let (_, new_sel) = match &action {
                SelectionFormatAction::Toggle(kind) => doc.toggle_inline_format(sel, *kind, cursor),
                SelectionFormatAction::ApplyLink => {
                    doc.apply_inline_link(sel, link_url.unwrap_or(""), cursor)
                }
                SelectionFormatAction::RemoveLink => doc.apply_inline_link(sel, "", cursor),
                _ => return,
            };
            tab.session.mark = Some(new_sel.start);
            tab.session.cursor = new_sel.end;
            if new_sel.start.block == new_sel.end.block && new_sel.start.offset < new_sel.end.offset
            {
                flash_scope = Some(crate::render_list::FlashScope::InlineRange {
                    block_idx: new_sel.start.block,
                    start_byte: new_sel.start.offset,
                    end_byte: new_sel.end.offset,
                });
            } else if new_sel.start < new_sel.end {
                flash_scope = Some(crate::render_list::FlashScope::WholeBlocks {
                    first_block: new_sel.start.block,
                    last_block: new_sel.end.block,
                });
            }
        });
        if let Some(scope) = flash_scope {
            self.motion.trigger_range_flash(
                pane_id.0,
                scope,
                crate::render_list::FlashKind::ActionChange,
            );
        }
        Task::batch([focus_task, edit_task])
    }

    pub(super) fn view_selection_toolbar<'a>(
        &'a self,
        info: &ActiveSelectionInfo,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let has_link = info.formats.link_url.is_some();
        let link_url = match &self.overlay {
            ActiveOverlay::SelectionLinkEditor { url } => Some(url.as_str()),
            _ => None,
        };
        let link_open = link_url.is_some();
        let link_active = has_link || link_open;
        let link_btn = kit::bubble_icon_button(
            SELECTION_LINK_BUTTON_ID,
            icons::icon_svg(
                icons::LINK_SVG,
                kit::bubble_icon_size(),
                kit::rgba(if link_active { p.accent } else { p.ink }),
            ),
            link_active,
            if link_open {
                Message::SelectionFormat(SelectionFormatAction::CloseLinkEditor)
            } else {
                Message::SelectionFormat(SelectionFormatAction::OpenLinkEditor)
            },
            p,
        );

        let resp = self.responsive_metrics();
        let bar_h = kit::floating_bubble_height();
        let (bar_body, card_w, bar_w_est): (Element<'a, Message>, Length, f32) =
            if let Some(current_url) = link_url {
                let input = kit::text_field(
                    "https://example.com",
                    current_url,
                    |u| Message::SelectionFormat(SelectionFormatAction::LinkUrlChanged(u)),
                    p,
                )
            .id(Id::new(SELECTION_LINK_INPUT_ID))
            .width(Length::Fill)
            .on_submit(Message::SelectionFormat(SelectionFormatAction::ApplyLink));
            let mut link_row = row![
                link_btn,
                container(input).width(Length::Fill).padding([0, 4]),
                kit::primary_button(
                    "Apply",
                    Message::SelectionFormat(SelectionFormatAction::ApplyLink),
                    p,
                ),
            ]
            .spacing(3)
            .align_y(Alignment::Center);
            let ideal_w = if has_link {
                link_row = link_row.push(kit::with_id(
                    SELECTION_UNLINK_BUTTON_ID,
                    kit::subtle_button(
                        "Unlink",
                        Message::SelectionFormat(SelectionFormatAction::RemoveLink),
                        p,
                    ),
                ));
                380.0_f32
            } else {
                326.0_f32
            };
            (link_row.into(), Length::Fill, resp.clamp_popover_width(ideal_w))
        } else {
            let (body, ideal_w) = self.view_selection_toolbar_action_body(info, link_btn, p);
            (body, Length::Shrink, resp.clamp_popover_width(ideal_w))
        };

        let bubble = kit::floating_action_bubble(
            SELECTION_TOOLBAR_ID,
            bar_body,
            card_w,
            link_open.then_some(bar_w_est),
            p,
        );

        let center_x = info.anchor_rect.x + info.anchor_rect.width * 0.5;
        let px = (center_x - bar_w_est * 0.5).max(info.min_window_x);
        let place_above = info.anchor_rect.y >= info.min_window_y + bar_h + 8.0;
        let py = if place_above {
            (info.anchor_rect.y - bar_h - 8.0).max(info.min_window_y)
        } else {
            (info.anchor_rect.y + info.anchor_rect.height + 8.0).max(info.min_window_y)
        };

        UnclampedPin::clamped(bubble, px, py, 8.0).into()
    }

    fn view_selection_toolbar_action_body<'a>(
        &'a self,
        info: &ActiveSelectionInfo,
        link_btn: Element<'a, Message>,
        p: crate::theme::ThemePalette,
    ) -> (Element<'a, Message>, f32) {
        let show_clipboard = self.uses_active_block_handle();
        let show_cut = show_clipboard && !info.read_only;
        let clip_kind = self.clipboard.kind();
        let btn_w = kit::bubble_icon_btn_w();
        let (paste_items, paste_w, paste) = if !show_clipboard || info.read_only {
            (0usize, 0.0_f32, kit::BubbleClipboardPaste::None)
        } else if clip_kind.shows_inline_paste() {
            (
                1,
                btn_w,
                kit::BubbleClipboardPaste::InlineText {
                    id: SELECTION_PASTE_BUTTON_ID,
                    on_press: Message::SelectionFormat(SelectionFormatAction::Paste),
                },
            )
        } else if let super::ClipboardKind::Blocks { count } = clip_kind {
            (
                1,
                kit::paste_blocks_button_width(count),
                kit::BubbleClipboardPaste::BlocksBelow {
                    count,
                    on_press: Message::PasteBlocksBelow(info.pane_id, info.end_block + 1),
                },
            )
        } else {
            (0, 0.0, kit::BubbleClipboardPaste::None)
        };
        let show_formatting = info.inline_formatting_allowed && !info.read_only;
        let compact_phone_fmt = self.responsive_metrics().is_phone_layout();
        let fixed_clip_icons = usize::from(show_clipboard) + usize::from(show_cut);
        let (fmt_icons, divider_count) = if show_formatting {
            let count = if compact_phone_fmt { 3usize } else { 5usize };
            let dividers = if compact_phone_fmt {
                usize::from(show_clipboard)
            } else {
                usize::from(show_clipboard) + 1
            };
            (count, dividers)
        } else {
            (0, 0)
        };
        let fixed_icons = fixed_clip_icons + fmt_icons;
        let item_count = fixed_icons + paste_items + divider_count;
        let gaps = item_count.saturating_sub(1) as f32 * 2.0;
        let ideal_w = (fixed_icons as f32 * btn_w
            + paste_w
            + divider_count as f32 * kit::bubble_divider_width()
            + gaps
            + kit::floating_bubble_horizontal_chrome())
        .ceil();
        let clipboard = kit::BubbleClipboardGroup {
            copy: show_clipboard.then_some((
                SELECTION_COPY_BUTTON_ID,
                Message::SelectionFormat(SelectionFormatAction::Copy),
            )),
            cut: show_cut.then_some((
                SELECTION_CUT_BUTTON_ID,
                Message::SelectionFormat(SelectionFormatAction::Cut),
            )),
            paste,
        };
        (
            view_selection_toolbar_buttons(
                clipboard,
                show_formatting.then_some(&info.formats),
                compact_phone_fmt,
                link_btn,
                p,
            ),
            ideal_w,
        )
    }
}

fn view_selection_toolbar_buttons<'a>(
    clipboard: kit::BubbleClipboardGroup<Message>,
    formats: Option<&ActiveInlineFormats>,
    compact_phone_fmt: bool,
    link_btn: Element<'a, Message>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let has_clipboard = clipboard.copy.is_some()
        || clipboard.cut.is_some()
        || !matches!(clipboard.paste, kit::BubbleClipboardPaste::None);
    let strip = kit::push_bubble_clipboard_buttons(
        row![].spacing(2).align_y(Alignment::Center),
        clipboard,
        p,
    );
    let Some(formats) = formats else {
        return strip.into();
    };

    let icon_color = |active: bool| if active { p.accent } else { p.ink };
    let bold_btn = kit::bubble_icon_button(
        SELECTION_BOLD_BUTTON_ID,
        kit::inline_format_icon(InlineFormatKind::Bold, icon_color(formats.is_bold())),
        formats.is_bold(),
        Message::SelectionFormat(SelectionFormatAction::Toggle(InlineFormatKind::Bold)),
        p,
    );
    let italic_btn = kit::bubble_icon_button(
        SELECTION_ITALIC_BUTTON_ID,
        kit::inline_format_icon(InlineFormatKind::Italic, icon_color(formats.is_italic())),
        formats.is_italic(),
        Message::SelectionFormat(SelectionFormatAction::Toggle(InlineFormatKind::Italic)),
        p,
    );
    let strip = if has_clipboard {
        strip.push(kit::bubble_divider(p))
    } else {
        strip
    };
    let strip = strip.push(bold_btn).push(italic_btn);
    if compact_phone_fmt {
        return strip.push(link_btn).into();
    }
    let is_underlined = formats.is_underline();
    let underline_btn = kit::bubble_icon_button(
        SELECTION_UNDERLINE_BUTTON_ID,
        kit::inline_format_icon(InlineFormatKind::Underline, icon_color(is_underlined)),
        is_underlined,
        Message::SelectionFormat(SelectionFormatAction::Toggle(
            InlineFormatKind::Underline,
        )),
        p,
    );
    let strike_btn = kit::bubble_icon_button(
        SELECTION_STRIKE_BUTTON_ID,
        kit::inline_format_icon(
            InlineFormatKind::Strikethrough,
            icon_color(formats.is_strikethrough()),
        ),
        formats.is_strikethrough(),
        Message::SelectionFormat(SelectionFormatAction::Toggle(
            InlineFormatKind::Strikethrough,
        )),
        p,
    );
    strip
        .push(underline_btn)
        .push(strike_btn)
        .push(kit::bubble_divider(p))
        .push(link_btn)
        .into()
}
