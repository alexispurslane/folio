//! Notion-style floating selection formatting toolbar (Bold, Italic, Underline, Strikethrough,
//! and inline-expanding Link URL editor) pinned above highlighted prose in the active pane.

use super::{FolioApp, Message};
use crate::PANE_HEADER_SLOT_HEIGHT_PX;
use crate::doc_widget::{LiveTabModel, UnclampedPin};
use crate::icons;
use crate::kit;
use crate::workspace::PaneId;
use folio_core::{ActiveInlineFormats, InlineFormatKind};
use folio_typo::Rect;
use iced::widget::{Id, button, column, container, opaque, row, text};
use iced::{Alignment, Element, Font, Length, Task};
use std::sync::{Arc, Mutex};

/// Iced widget ID for the floating selection formatting toolbar.
pub const SELECTION_TOOLBAR_ID: &str = "selection-format-toolbar";

/// Iced widget ID for the Link icon toggle button inside the floating selection toolbar.
pub const SELECTION_LINK_BUTTON_ID: &str = "selection-link-button";

/// Iced widget ID for the inline Link URL text input when Link is expanded.
pub const SELECTION_LINK_INPUT_ID: &str = "selection-link-url-input";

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

/// Ephemeral UI state for the floating selection toolbar's inline link URL editor.
#[derive(Debug, Clone, Default)]
pub(crate) struct SelectionToolbarState {
    pub(crate) link_editor_open: bool,
    pub(crate) link_url: String,
}

impl SelectionToolbarState {
    pub(super) fn reset(&mut self) {
        self.link_editor_open = false;
        self.link_url.clear();
    }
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
        tab_arc: &Arc<Mutex<LiveTabModel>>,
    ) -> Option<ActiveSelectionInfo> {
        if pane_id != self.workspace.focused_pane {
            return None;
        }
        let blocked = self.dragging_tab.is_some()
            || self.block_drag.is_some()
            || self.chrome.settings_open()
            || self.chrome.file_menu_open()
            || self.editing_citation.is_some()
            || self.kill_ring_picker.is_some()
            || self.command_palette.is_some()
            || self.insert_picker.is_some()
            || self.block_menu.is_some()
            || self.block_export_menu.is_some()
            || self.comment_editor.is_some()
            || self.context_menu.is_some()
            || self.autocomplete.is_some();
        if blocked {
            return None;
        }
        let tab = tab_arc.lock().ok()?;
        if tab.is_drag_selecting() || !tab.selected_blocks.is_empty() {
            return None;
        }
        let sel = tab.session.selection()?;
        if sel.start.block != sel.end.block || sel.start.offset >= sel.end.offset {
            return None;
        }
        let formats = tab.doc.read(|doc| {
            let b_idx = sel.start.block;
            if b_idx >= doc.block_count() || !doc.block(b_idx).data.supports_inline_markdown() {
                return None;
            }
            Some(doc.active_inline_formats(sel.clone()))
        })?;
        let local_anchor = tab.last_selection_rect.unwrap_or(tab.last_caret_rect);
        let left_w = if self.chrome.outline_open {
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
        let (origin_x, origin_y) = self.focused_pane_window_origin(pane_id, &tab, left_w, top_h);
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
        let tab_arc = self.active_tab_model()?;
        self.active_selection_for_toolbar(pane_id, &tab_arc)
    }

    fn focused_pane_window_origin(
        &self,
        pane_id: PaneId,
        tab: &LiveTabModel,
        left_w: f32,
        top_h: f32,
    ) -> (f32, f32) {
        if tab.canvas_origin_x > 0.0 || tab.canvas_origin_y > 0.0 {
            return (tab.canvas_origin_x.max(left_w), tab.canvas_origin_y.max(top_h));
        }
        let pane_rect = self
            .workspace
            .pane_rects()
            .into_iter()
            .find_map(|(id, rect)| (id == pane_id).then_some(rect))
            .unwrap_or(crate::workspace::PaneRect::FULL);
        let right_w = if self.chrome.right_panel_open {
            super::inspector_view::RIGHT_SIDEBAR_WIDTH
        } else {
            0.0
        };
        let approx_ws_w = (1280.0 - left_w - right_w).max(200.0);
        let approx_ws_h = (800.0 - top_h).max(200.0);
        (
            left_w + pane_rect.x * approx_ws_w,
            top_h + pane_rect.y * approx_ws_h,
        )
    }

    pub(super) fn sync_selection_toolbar_on_change(&mut self) {
        if !self.selection_toolbar.link_editor_open {
            return;
        }
        let pane_id = self.workspace.focused_pane;
        let still_selected = self
            .active_tab_model()
            .and_then(|arc| self.active_selection_for_toolbar(pane_id, &arc))
            .is_some();
        if !still_selected {
            self.selection_toolbar.reset();
        }
    }

    pub(super) fn update_selection_format(
        &mut self,
        action: SelectionFormatAction,
    ) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        match action {
            SelectionFormatAction::Toggle(kind) => {
                self.selection_toolbar.reset();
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
                    .and_then(|arc| self.active_selection_for_toolbar(pane_id, &arc))
                    .and_then(|info| info.formats.link_url)
                    .unwrap_or_default();
                self.selection_toolbar.link_editor_open = true;
                self.selection_toolbar.link_url = existing;
                self.focus_popup_input(SELECTION_LINK_INPUT_ID)
            }
            SelectionFormatAction::LinkUrlChanged(url) => {
                self.selection_toolbar.link_url = url;
                Task::none()
            }
            SelectionFormatAction::ApplyLink => {
                let url = self.selection_toolbar.link_url.clone();
                self.selection_toolbar.reset();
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
                self.selection_toolbar.reset();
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
                self.selection_toolbar.reset();
                self.focus_editor()
            }
        }
    }

    pub(super) fn view_selection_toolbar<'a>(
        &'a self,
        info: &ActiveSelectionInfo,
    ) -> Element<'a, Message> {
        let p = self.theme.palette();
        let has_link = info.formats.link_url.is_some();
        let link_open = self.selection_toolbar.link_editor_open;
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
        let (bar_body, card_w, bar_w_est): (Element<'a, Message>, Length, f32) = if link_open {
            let input = kit::text_field(
                "https://example.com",
                &self.selection_toolbar.link_url,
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
                link_row = link_row.push(kit::subtle_button(
                    "Unlink",
                    Message::SelectionFormat(SelectionFormatAction::RemoveLink),
                    p,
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
    let bold_btn = format_pill_button(
        text("B")
            .size(12.5)
            .font(Font {
                weight: iced::font::Weight::Bold,
                ..Font::DEFAULT
            })
            .color(kit::rgba(if formats.is_bold() { p.accent } else { p.ink })),
        formats.is_bold(),
        Message::SelectionFormat(SelectionFormatAction::Toggle(InlineFormatKind::Bold)),
        p,
    );
    let italic_btn = format_pill_button(
        text("I")
            .size(12.5)
            .font(Font {
                style: iced::font::Style::Italic,
                ..Font::DEFAULT
            })
            .color(kit::rgba(if formats.is_italic() {
                p.accent
            } else {
                p.ink
            })),
        formats.is_italic(),
        Message::SelectionFormat(SelectionFormatAction::Toggle(InlineFormatKind::Italic)),
        p,
    );
    let is_underlined = formats.is_underline();
    let underline_btn = format_pill_button(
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
    );
    let strike_btn = format_pill_button(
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
