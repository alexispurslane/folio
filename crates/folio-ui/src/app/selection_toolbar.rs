//! Notion-style floating selection formatting toolbar (Bold, Italic, Underline, Strikethrough,
//! and inline-expanding Link URL editor) pinned above highlighted prose in the active pane.

use super::{ActiveOverlay, FolioApp, Message};
use crate::PANE_HEADER_SLOT_HEIGHT_PX;
use crate::doc_widget::{LiveTabModel, UnclampedPin};
use crate::icons;
use crate::kit;
use crate::workspace::PaneId;
use folio_core::{ActiveInlineFormats, InlineFormatKind};
use folio_typo::Rect;
use iced::widget::{Id, button, column, container, opaque, row, text};
use iced::{Alignment, Element, Length, Task};

/// Iced widget ID for the floating selection formatting toolbar.
pub const SELECTION_TOOLBAR_ID: &str = "selection-format-toolbar";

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
    Toggle(InlineFormatKind),
    OpenLinkEditor,
    LinkUrlChanged(String),
    ApplyLink,
    RemoveLink,
    CloseLinkEditor,
}

/// Resolved active single-block prose selection eligible for the floating formatting toolbar.
pub(super) struct ActiveSelectionInfo {
    pub(super) formats: ActiveInlineFormats,
    pub(super) anchor_rect: Rect,
    pub(super) min_window_x: f32,
    pub(super) min_window_y: f32,
}

impl FolioApp {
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
        if tab.is_drag_selecting() || !tab.selected_blocks.is_empty() {
            return None;
        }
        let sel = tab.session.selection()?;
        if sel.start.block != sel.end.block || sel.start.offset >= sel.end.offset {
            return None;
        }
        let b_idx = sel.start.block;
        let (formats, block_y_span) = tab.doc.read(|doc| {
            if b_idx >= doc.block_count() || !doc.block(b_idx).data.supports_inline_markdown() {
                return None;
            }
            let top = (doc.block_y_offset(b_idx)
                + f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX)
                - tab.scroll_y) as f32;
            let height = doc.block(b_idx).height().max(1.0);
            Some((doc.active_inline_formats(sel.clone()), (top, top + height)))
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
            tab.current_caret_rect()
        };
        let (origin_x, origin_y, left_w, top_h) = self.pane_canvas_window_origin(pane_id);
        let anchor_rect = Rect {
            x: origin_x + local_anchor.x,
            y: origin_y + local_anchor.y,
            width: local_anchor.width,
            height: local_anchor.height,
        };
        Some(ActiveSelectionInfo {
            formats,
            anchor_rect,
            min_window_x: left_w + 8.0,
            min_window_y: top_h + 4.0,
        })
    }

    pub(super) fn active_window_selection_for_toolbar(&self) -> Option<ActiveSelectionInfo> {
        let pane_id = self.workspace.focused_pane;
        let tab = self.active_tab_model()?;
        self.active_selection_for_toolbar(pane_id, tab)
    }

    /// Returns `(origin_x, origin_y, left_sidebar_w, top_chrome_h)` for `pane_id`'s document
    /// canvas in window-space logical pixels, shared by window-level anchored popovers and the
    /// selection formatting toolbar.
    pub(super) fn pane_canvas_window_origin(&self, pane_id: PaneId) -> (f32, f32, f32, f32) {
        let left_w = if self.settings.panels.outline_open {
            super::inspector_view::LEFT_SIDEBAR_WIDTH
        } else {
            0.0
        };
        let top_h = 40.0
            + if self.workspace.pane_count() > 1 {
                PANE_HEADER_SLOT_HEIGHT_PX
            } else {
                0.0
            };
        let tab = self
            .workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id));
        if let Some(tab) = tab
            && (tab.canvas_origin_x > 0.0 || tab.canvas_origin_y > 0.0)
        {
            return (
                tab.canvas_origin_x.max(left_w),
                tab.canvas_origin_y.max(top_h),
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
        let right_w = if self.settings.panels.right_panel_open {
            super::inspector_view::RIGHT_SIDEBAR_WIDTH
        } else {
            0.0
        };
        let approx_ws_w = (1280.0 - left_w - right_w).max(200.0);
        let approx_ws_h = (800.0 - top_h).max(200.0);
        (
            left_w + pane_rect.x * approx_ws_w,
            top_h + pane_rect.y * approx_ws_h,
            left_w,
            top_h,
        )
    }

    pub(super) fn sync_selection_toolbar_on_change(&mut self) {
        if !self.overlay.is_selection_link_editor() {
            return;
        }
        let pane_id = self.workspace.focused_pane;
        let still_selected = self
            .active_tab_model()
            .and_then(|tab| self.active_selection_for_toolbar(pane_id, tab))
            .is_some();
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
            SelectionFormatAction::Toggle(kind) => {
                self.overlay.close_selection_link_editor();
                let focus_task = self.focus_editor();
                let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
                    let Some(sel) = tab.session.selection() else {
                        return;
                    };
                    let cursor = tab.session.cursor;
                    let (_, new_sel) = doc.toggle_inline_format(sel, kind, cursor);
                    tab.session.mark = Some(new_sel.start);
                    tab.session.cursor = new_sel.end;
                });
                Task::batch([focus_task, edit_task])
            }
            SelectionFormatAction::OpenLinkEditor => {
                let existing = self
                    .active_tab_model()
                    .and_then(|tab| self.active_selection_for_toolbar(pane_id, tab))
                    .and_then(|info| info.formats.link_url)
                    .unwrap_or_default();
                self.open_overlay(ActiveOverlay::SelectionLinkEditor { url: existing });
                self.focus_popup_input(SELECTION_LINK_INPUT_ID)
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
                let focus_task = self.focus_editor();
                let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
                    let Some(sel) = tab.session.selection() else {
                        return;
                    };
                    let cursor = tab.session.cursor;
                    let (_, new_sel) = doc.apply_inline_link(sel, &url, cursor);
                    tab.session.mark = Some(new_sel.start);
                    tab.session.cursor = new_sel.end;
                });
                Task::batch([focus_task, edit_task])
            }
            SelectionFormatAction::RemoveLink => {
                self.overlay.close_selection_link_editor();
                let focus_task = self.focus_editor();
                let edit_task = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
                    let Some(sel) = tab.session.selection() else {
                        return;
                    };
                    let cursor = tab.session.cursor;
                    let (_, new_sel) = doc.apply_inline_link(sel, "", cursor);
                    tab.session.mark = Some(new_sel.start);
                    tab.session.cursor = new_sel.end;
                });
                Task::batch([focus_task, edit_task])
            }
            SelectionFormatAction::CloseLinkEditor => {
                self.overlay.close_selection_link_editor();
                self.focus_editor()
            }
        }
    }

    pub(super) fn view_selection_toolbar<'a>(
        &'a self,
        info: &ActiveSelectionInfo,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let has_link = info.formats.link_url.is_some();
        let link_url = match &self.overlay {
            ActiveOverlay::SelectionLinkEditor { url } => Some(url.as_str()),
            _ => None,
        };
        let link_open = link_url.is_some();
        let link_active = has_link || link_open;
        let link_btn = kit::with_id(
            SELECTION_LINK_BUTTON_ID,
            format_pill_button(
                icons::icon_svg(
                    icons::LINK_SVG,
                    13.5,
                    kit::rgba(if link_active { p.accent } else { p.ink }),
                ),
                link_active,
                if link_open {
                    Message::SelectionFormat(SelectionFormatAction::CloseLinkEditor)
                } else {
                    Message::SelectionFormat(SelectionFormatAction::OpenLinkEditor)
                },
                p,
            ),
        );

        let bar_h = 34.0_f32;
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
            let est = if has_link {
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
            (link_row.into(), Length::Fill, est)
        } else {
            (
                view_format_buttons(&info.formats, link_btn, p),
                Length::Shrink,
                156.0_f32,
            )
        };

        let mut card = container(bar_body)
            .id(Id::new(SELECTION_TOOLBAR_ID))
            .width(card_w)
            .padding([4, 5])
            .style(move |_| kit::elevated_popover_surface(p));
        if link_open {
            card = card.max_width(bar_w_est);
        }

        let center_x = info.anchor_rect.x + info.anchor_rect.width * 0.5;
        let px = (center_x - bar_w_est * 0.5).max(info.min_window_x);
        let place_above = info.anchor_rect.y >= info.min_window_y + bar_h + 8.0;
        let py = if place_above {
            (info.anchor_rect.y - bar_h - 8.0).max(info.min_window_y)
        } else {
            (info.anchor_rect.y + info.anchor_rect.height + 8.0).max(info.min_window_y)
        };

        UnclampedPin::clamped(opaque(card), px, py, 8.0).into()
    }
}

fn view_format_buttons<'a>(
    formats: &ActiveInlineFormats,
    link_btn: Element<'a, Message>,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let bold_btn = kit::with_id(
        SELECTION_BOLD_BUTTON_ID,
        format_pill_button(
            text("B")
                .size(12.5)
                .font(kit::ui_font_bold())
                .color(kit::rgba(if formats.is_bold() { p.accent } else { p.ink })),
            formats.is_bold(),
            Message::SelectionFormat(SelectionFormatAction::Toggle(InlineFormatKind::Bold)),
            p,
        ),
    );
    let italic_btn = kit::with_id(
        SELECTION_ITALIC_BUTTON_ID,
        format_pill_button(
            text("I")
                .size(12.5)
                .font(kit::ui_font_italic())
                .color(kit::rgba(if formats.is_italic() {
                    p.accent
                } else {
                    p.ink
                })),
            formats.is_italic(),
            Message::SelectionFormat(SelectionFormatAction::Toggle(InlineFormatKind::Italic)),
            p,
        ),
    );
    let is_underlined = formats.is_underline();
    let underline_btn = kit::with_id(
        SELECTION_UNDERLINE_BUTTON_ID,
        format_pill_button(
            column![
                text("U").size(12.0).color(kit::rgba(if is_underlined {
                    p.accent
                } else {
                    p.ink
                })),
                container(iced::widget::space::horizontal())
                    .width(Length::Fixed(9.0))
                    .height(Length::Fixed(1.0))
                    .style(move |_| kit::flat_surface(if is_underlined {
                        p.accent
                    } else {
                        p.ink
                    })),
            ]
            .align_x(Alignment::Center)
            .spacing(0),
            is_underlined,
            Message::SelectionFormat(SelectionFormatAction::Toggle(
                InlineFormatKind::Underline,
            )),
            p,
        ),
    );
    let strike_btn = kit::with_id(
        SELECTION_STRIKE_BUTTON_ID,
        format_pill_button(
            text("S").size(12.5).color(kit::rgba(
                if formats.is_strikethrough() {
                    p.accent
                } else {
                    p.ink
                },
            )),
            formats.is_strikethrough(),
            Message::SelectionFormat(SelectionFormatAction::Toggle(
                InlineFormatKind::Strikethrough,
            )),
            p,
        ),
    );
    let divider = container(
        container(iced::widget::space::vertical())
            .width(Length::Fixed(1.0))
            .height(Length::Fixed(14.0))
            .style(move |_| kit::flat_surface(p.border)),
    )
    .padding([0, 3]);
    row![bold_btn, italic_btn, underline_btn, strike_btn, divider, link_btn]
        .spacing(2)
        .align_y(Alignment::Center)
        .into()
}

fn format_pill_button<'a>(
    label: impl Into<Element<'a, Message>>,
    active: bool,
    on_press: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        container(label)
            .width(Length::Fixed(26.0))
            .height(Length::Fixed(24.0))
            .center_x(Length::Fixed(26.0))
            .center_y(Length::Fixed(24.0)),
    )
    .padding(0)
    .style(move |_, status| {
        if active {
            kit::tab_toggle_style(true, status, p)
        } else {
            kit::menu_row_style(status, p)
        }
    })
    .on_press(on_press)
    .into()
}
