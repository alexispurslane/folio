//! Cursor-anchored fuzzy Unicode and Emoji picker state, actions, and Iced view.

use super::{ActiveOverlay, FolioApp, Message};
use crate::doc_widget::{UnclampedPin, insert_literal_text_at_cursor};
use crate::kit;
use crate::unicode_picker::{
    UNICODE_PICKER_GRID_COLS, UNICODE_PICKER_MAX_RESULTS, UNICODE_PICKER_POPUP_ID,
    UNICODE_PICKER_SEARCH_ID, UnicodeCategory, UnicodeMatch, UnicodePickerAction,
    rank_unicode_entries, step_unicode_grid,
};
use crate::workspace::PaneId;
use folio_core::EditOrigin;
use folio_typo::{FontLibrary, Rect};
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, row, scrollable, space, stack, text,
    text_input,
};
use iced::{Alignment, Element, Font, Length, Task};
use std::sync::OnceLock;

/// Resolves the best available system emoji family name from `FontLibrary` once per process,
/// falling back to `kit::ui_font()` when no emoji font is installed.
fn resolve_emoji_family_from_library(fonts: &mut FontLibrary) -> Option<&'static str> {
    const PREFERRED: &[&str] = &[
        #[cfg(target_os = "macos")]
        "Apple Color Emoji",
        #[cfg(target_os = "windows")]
        "Segoe UI Emoji",
        "Noto Color Emoji",
        "Twemoji Mozilla",
        "EmojiOne Color",
        "JoyPixels",
        "OpenMoji",
        "Symbola",
    ];
    let mut fallback_emoji: Option<String> = None;
    let mut best_rank: Option<(usize, String)> = None;
    for name in fonts.font_cx.collection.family_names() {
        if let Some(rank) = PREFERRED
            .iter()
            .position(|pref| name.eq_ignore_ascii_case(pref))
        {
            if best_rank.as_ref().is_none_or(|(best, _)| rank < *best) {
                best_rank = Some((rank, name.to_owned()));
            }
        } else if fallback_emoji.is_none() && name.to_ascii_lowercase().contains("emoji") {
            fallback_emoji = Some(name.to_owned());
        }
    }
    let chosen = best_rank.map(|(_, n)| n).or(fallback_emoji)?;
    Some(Box::leak(chosen.into_boxed_str()))
}

fn unicode_glyph_font(category: UnicodeCategory, emoji_family: Option<&'static str>) -> Font {
    if category != UnicodeCategory::Emoji {
        return kit::ui_font();
    }
    emoji_family.map(Font::with_name).unwrap_or_else(kit::ui_font)
}

const UNICODE_PICKER_SCROLL_ID: &str = "unicode-picker-scroll";
const TILE_ROW_H: f32 = 32.0;
const TILE_ROW_GAP: f32 = 4.0;
const TILE_ROW_STRIDE: f32 = TILE_ROW_H + TILE_ROW_GAP;
const GRID_VIEWPORT_H: f32 = 204.0;

fn scroll_y_first_row(scroll_y: f32) -> usize {
    ((scroll_y.max(0.0) / TILE_ROW_STRIDE).floor() as usize).saturating_sub(1)
}

/// Ephemeral UI state for the cursor-anchored Unicode and Emoji picker popup.
#[derive(Debug, Clone)]
pub(crate) struct UnicodePickerState {
    pub(crate) pane_id: PaneId,
    pub(crate) caret_rect: Rect,
    pub(crate) query: String,
    pub(crate) selected: usize,
    pub(crate) category: Option<UnicodeCategory>,
    pub(crate) scroll_y: f32,
    pub(crate) cached_matches: Vec<UnicodeMatch>,
}

impl UnicodePickerState {
    fn refresh_matches(&mut self) {
        self.cached_matches =
            rank_unicode_entries(&self.query, self.category, UNICODE_PICKER_MAX_RESULTS);
    }
}

impl FolioApp {
    pub(super) fn update_unicode_picker(&mut self, action: UnicodePickerAction) -> Task<Message> {
        match action {
            UnicodePickerAction::Toggle => {
                if matches!(self.overlay, ActiveOverlay::UnicodePicker(_)) {
                    self.close_unicode_picker()
                } else {
                    self.open_unicode_picker()
                }
            }
            UnicodePickerAction::Open => self.open_unicode_picker(),
            UnicodePickerAction::Close => self.close_unicode_picker(),
            UnicodePickerAction::QueryChanged(query) => {
                if let Some(picker) = self.overlay.as_unicode_picker_mut() {
                    picker.query = query;
                    picker.selected = 0;
                    picker.scroll_y = 0.0;
                    picker.refresh_matches();
                }
                iced::widget::operation::scroll_to(
                    Id::new(UNICODE_PICKER_SCROLL_ID),
                    scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                )
            }
            UnicodePickerAction::SelectCategory(cat) => {
                if let Some(picker) = self.overlay.as_unicode_picker_mut() {
                    picker.category = cat;
                    picker.selected = 0;
                    picker.scroll_y = 0.0;
                    picker.refresh_matches();
                }
                iced::widget::operation::scroll_to(
                    Id::new(UNICODE_PICKER_SCROLL_ID),
                    scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                )
            }
            UnicodePickerAction::CycleCategory(delta) => {
                if let Some(picker) = self.overlay.as_unicode_picker_mut() {
                    let count = (UnicodeCategory::ALL.len() + 1) as isize;
                    let cur_slot = picker
                        .category
                        .and_then(|c| UnicodeCategory::ALL.iter().position(|&x| x == c))
                        .map_or(0isize, |idx| idx as isize + 1);
                    let next_slot = (cur_slot + delta).rem_euclid(count) as usize;
                    picker.category = if next_slot == 0 {
                        None
                    } else {
                        UnicodeCategory::ALL.get(next_slot - 1).copied()
                    };
                    picker.selected = 0;
                    picker.scroll_y = 0.0;
                    picker.refresh_matches();
                }
                iced::widget::operation::scroll_to(
                    Id::new(UNICODE_PICKER_SCROLL_ID),
                    scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                )
            }
            UnicodePickerAction::ScrollY(y_px) => {
                if let Some(picker) = self.overlay.as_unicode_picker_mut() {
                    picker.scroll_y = (y_px as f32).max(0.0);
                }
                Task::none()
            }
            UnicodePickerAction::Step { dx, dy } => {
                let mut scroll_target = None;
                if let Some(picker) = self.overlay.as_unicode_picker_mut() {
                    let count = picker.cached_matches.len();
                    picker.selected = step_unicode_grid(
                        picker.selected,
                        count,
                        UNICODE_PICKER_GRID_COLS,
                        dx,
                        dy,
                    );
                    let sel_row = picker.selected / UNICODE_PICKER_GRID_COLS;
                    let row_top = sel_row as f32 * TILE_ROW_STRIDE;
                    let row_bot = row_top + TILE_ROW_H;
                    if row_top < picker.scroll_y {
                        picker.scroll_y = row_top;
                        scroll_target = Some(picker.scroll_y);
                    } else if row_bot > picker.scroll_y + GRID_VIEWPORT_H {
                        picker.scroll_y = (row_bot - GRID_VIEWPORT_H).max(0.0);
                        scroll_target = Some(picker.scroll_y);
                    }
                }
                if let Some(y) = scroll_target {
                    iced::widget::operation::scroll_to(
                        Id::new(UNICODE_PICKER_SCROLL_ID),
                        scrollable::AbsoluteOffset { x: 0.0, y },
                    )
                } else {
                    Task::none()
                }
            }
            UnicodePickerAction::Submit => {
                let picked = self.overlay.as_unicode_picker().and_then(|picker| {
                    let matches = &picker.cached_matches;
                    matches
                        .get(picker.selected.min(matches.len().saturating_sub(1)))
                        .map(|m| m.glyph.clone())
                });
                if let Some(glyph) = picked {
                    self.insert_unicode_picker_glyph(&glyph)
                } else {
                    self.close_unicode_picker()
                }
            }
            UnicodePickerAction::Pick(glyph) => self.insert_unicode_picker_glyph(&glyph),
        }
    }

    fn open_unicode_picker(&mut self) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        let default_origin_x = if self.settings.panels.outline_open {
            super::inspector_view::LEFT_SIDEBAR_WIDTH
        } else {
            0.0
        };
        let default_origin_y = 40.0_f32;
        let caret_rect = self.active_tab_model().map_or(
            Rect {
                x: default_origin_x + 140.0,
                y: default_origin_y + 96.0,
                width: 2.0,
                height: 22.0,
            },
            |t| {
                let live_caret = t.current_caret_rect();
                let local = if live_caret.height > 0.0 {
                    live_caret
                } else {
                    Rect {
                        x: 140.0,
                        y: 96.0,
                        width: 2.0,
                        height: 22.0,
                    }
                };
                let ox = if t.canvas_origin_x > 0.0 || t.canvas_origin_y > 0.0 {
                    t.canvas_origin_x
                } else {
                    default_origin_x
                };
                let oy = if t.canvas_origin_x > 0.0 || t.canvas_origin_y > 0.0 {
                    t.canvas_origin_y
                } else {
                    default_origin_y
                };
                Rect {
                    x: ox + local.x,
                    y: oy + local.y,
                    width: local.width,
                    height: local.height,
                }
            },
        );
        let cached_matches = rank_unicode_entries("", None, UNICODE_PICKER_MAX_RESULTS);
        self.open_overlay(ActiveOverlay::UnicodePicker(UnicodePickerState {
            pane_id,
            caret_rect,
            query: String::new(),
            selected: 0,
            category: None,
            scroll_y: 0.0,
            cached_matches,
        }));
        self.focus_popup_input(UNICODE_PICKER_SEARCH_ID)
    }

    fn close_unicode_picker(&mut self) -> Task<Message> {
        self.overlay.close_unicode_picker();
        self.focus_editor()
    }

    fn insert_unicode_picker_glyph(&mut self, glyph: &str) -> Task<Message> {
        let pane_id = self
            .overlay
            .as_unicode_picker()
            .map_or(self.workspace.focused_pane, |p| p.pane_id);
        self.overlay.close_unicode_picker();
        if let Some(task) = self.try_route_literal_insert_to_transclusion(pane_id, glyph) {
            return Task::batch([self.focus_editor(), task]);
        }

        let Some(entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return self.focus_editor();
        };
        let doc_id = entry.doc_id;
        let mutated = if let Some(tab) = self.tab_models.get_mut(&entry.tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                insert_literal_text_at_cursor(doc, tab, glyph);
                tab.scroll_caret_into_view(doc);
                doc.version() != prev_ver
            })
        } else {
            false
        };
        if mutated {
            self.mark_document_dirty(doc_id);
        }
        self.focus_editor()
    }

    /// Renders the cursor-anchored Unicode and Emoji picker inside the root window stack via
    /// `UnclampedPin::clamped` so short or narrow split panes never clip the popup.
    pub(super) fn view_unicode_picker_overlay<'a>(
        &'a self,
        picker: &'a UnicodePickerState,
    ) -> Element<'a, Message> {
        let (origin_x, _, _, _) = self.pane_canvas_window_origin(picker.pane_id);
        let vp_w = self
            .workspace
            .active_tab_of(picker.pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .map_or(1200.0, |t| t.last_viewport_width.max(200.0));
        let right_w = if self.settings.panels.right_panel_open {
            super::inspector_view::RIGHT_SIDEBAR_WIDTH
        } else {
            0.0
        };
        let est_window_w = origin_x + vp_w + right_w;
        let popup_w = (est_window_w - 16.0).clamp(220.0, 404.0);
        let card = self.view_unicode_picker(picker, popup_w);
        let px = picker.caret_rect.x.max(kit::POPOVER_MARGIN_PX);
        let py = (picker.caret_rect.y + picker.caret_rect.height + 6.0).max(kit::POPOVER_MARGIN_PX);
        let dismiss = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::DismissOverlay);
        stack![
            dismiss,
            UnclampedPin::clamped(opaque(card), px, py, kit::POPOVER_MARGIN_PX)
        ]
        .into()
    }

    fn resolved_emoji_family(&self) -> Option<&'static str> {
        static EMOJI_FAMILY: OnceLock<Option<&'static str>> = OnceLock::new();
        *EMOJI_FAMILY.get_or_init(|| {
            self.services
                .layout
                .lock()
                .ok()
                .and_then(|layout| {
                    let mut fonts = layout.fonts().clone();
                    resolve_emoji_family_from_library(&mut fonts)
                })
        })
    }

    pub(super) fn view_unicode_picker<'a>(
        &'a self,
        picker: &'a UnicodePickerState,
        popup_w: f32,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let emoji_family = self.resolved_emoji_family();
        let matches = &picker.cached_matches;
        let sel = if matches.is_empty() {
            0
        } else {
            picker.selected.min(matches.len() - 1)
        };

        let search = text_input("Search Unicode, emoji, or U+XXXX…", &picker.query)
            .id(Id::new(UNICODE_PICKER_SEARCH_ID))
            .size(12.5)
            .padding([6, 8])
            .style(move |_, st| kit::text_input_style(st, p))
            .on_input(|q| Message::UnicodePicker(UnicodePickerAction::QueryChanged(q)))
            .on_submit(Message::UnicodePicker(UnicodePickerAction::Submit));

        let mut cat_row = row![self.view_unicode_category_chip(None, "All", picker.category.is_none())]
            .spacing(3)
            .align_y(Alignment::Center);
        for cat in UnicodeCategory::ALL {
            cat_row = cat_row.push(self.view_unicode_category_chip(
                Some(cat),
                cat.label(),
                picker.category == Some(cat),
            ));
        }
        let cat_bar = cat_row.wrap().vertical_spacing(3);

        let grid_body: Element<'_, Message> = if matches.is_empty() {
            container(
                text("No matching characters. Try a name or U+XXXX codepoint.")
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([18, 8])
            .into()
        } else {
            let total_rows = matches.len().div_ceil(UNICODE_PICKER_GRID_COLS);
            let first_row = scroll_y_first_row(picker.scroll_y).min(total_rows);
            let visible_rows = ((GRID_VIEWPORT_H / TILE_ROW_STRIDE).ceil() as usize) + 2;
            let last_row = (first_row + visible_rows).min(total_rows);

            let mut grid_col = column![].spacing(TILE_ROW_GAP);
            if first_row > 0 {
                let top_h = (first_row as f32 * TILE_ROW_STRIDE - TILE_ROW_GAP).max(0.0);
                grid_col = grid_col.push(space::vertical().height(Length::Fixed(top_h)));
            }
            for row_idx in first_row..last_row {
                let start = row_idx * UNICODE_PICKER_GRID_COLS;
                let end = (start + UNICODE_PICKER_GRID_COLS).min(matches.len());
                let chunk = &matches[start..end];
                let mut r = row![].spacing(TILE_ROW_GAP).align_y(Alignment::Center);
                for (col_idx, item) in chunk.iter().enumerate() {
                    let idx = start + col_idx;
                    r = r.push(self.view_unicode_tile(
                        &item.glyph,
                        item.category,
                        idx == sel,
                        emoji_family,
                    ));
                }
                for _ in chunk.len()..UNICODE_PICKER_GRID_COLS {
                    r = r.push(container(text("")).width(Length::Fill));
                }
                grid_col = grid_col.push(r);
            }
            if last_row < total_rows {
                let bot_h =
                    ((total_rows - last_row) as f32 * TILE_ROW_STRIDE - TILE_ROW_GAP).max(0.0);
                grid_col = grid_col.push(space::vertical().height(Length::Fixed(bot_h)));
            }
            scrollable(grid_col)
                .id(Id::new(UNICODE_PICKER_SCROLL_ID))
                .height(Length::Fixed(GRID_VIEWPORT_H))
                .width(Length::Fill)
                .on_scroll(|vp| {
                    let y = vp.absolute_offset().y.max(0.0).round() as u32;
                    Message::UnicodePicker(UnicodePickerAction::ScrollY(y))
                })
                .into()
        };

        let footer: Element<'_, Message> = if let Some(active) = matches.get(sel) {
            row![
                text(active.glyph.clone())
                    .size(16.0)
                    .font(unicode_glyph_font(active.category, emoji_family))
                    .color(kit::rgba(p.ink)),
                text(active.name.clone())
                    .size(11.5)
                    .width(Length::Fill)
                    .color(kit::rgba(p.ink)),
                text(active.codepoint_label.clone())
                    .size(10.5)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into()
        } else {
            text("Enter to insert · Esc to close")
                .size(10.5)
                .color(kit::rgba(p.muted_ink))
                .into()
        };

        container(
            column![
                search,
                cat_bar,
                kit::hairline_h(p.border),
                grid_body,
                kit::hairline_h(p.border),
                footer,
            ]
            .spacing(6),
        )
        .id(Id::new(UNICODE_PICKER_POPUP_ID))
        .width(Length::Fill)
        .max_width(popup_w)
        .padding(8)
        .style(move |_| kit::elevated_popover_surface(p))
        .into()
    }

    fn view_unicode_tile<'a>(
        &'a self,
        glyph: &str,
        category: UnicodeCategory,
        selected: bool,
        emoji_family: Option<&'static str>,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let owned = glyph.to_owned();
        button(
            container(
                text(owned.clone())
                    .size(17.0)
                    .font(unicode_glyph_font(category, emoji_family))
                    .color(kit::rgba(p.ink)),
            )
            .width(Length::Fill)
            .height(Length::Fixed(32.0))
            .center_x(Length::Fill)
            .center_y(Length::Fixed(32.0)),
        )
        .width(Length::Fill)
        .padding(0)
        .style(move |_, status| {
            if selected {
                kit::tab_toggle_style(true, status, p)
            } else {
                kit::menu_row_style(status, p)
            }
        })
        .on_press(Message::UnicodePicker(UnicodePickerAction::Pick(owned)))
        .into()
    }

    fn view_unicode_category_chip<'a>(
        &'a self,
        cat: Option<UnicodeCategory>,
        label: &'static str,
        active: bool,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        button(
            text(label)
                .size(10.5)
                .color(kit::rgba(if active { p.accent } else { p.muted_ink })),
        )
        .padding([3, 6])
        .style(move |_, status| kit::tab_toggle_style(active, status, p))
        .on_press(Message::UnicodePicker(UnicodePickerAction::SelectCategory(
            cat,
        )))
        .into()
    }
}
