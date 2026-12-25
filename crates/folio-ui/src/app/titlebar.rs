//! Root `FolioApp::view`, custom window chrome, titlebar, tab pills, File menu, and status HUD.

use super::inspector_view::{LEFT_SIDEBAR_WIDTH, RIGHT_SIDEBAR_WIDTH};
use super::integrations_ops::IntegrationsAction;
use super::publish_ops::TITLEBAR_PUBLISH_ID;
use super::motion_ops::TITLEBAR_WORKBENCH_ID;
use super::widgets::{GlobalShortcutLayer, InlineOverlayShortcutMode, truncate};
use super::{FileMenuSubmenu, FolioApp, Message};
use crate::doc_widget::UnclampedPin;
use crate::motion::lerp_rgba;
use crate::motion_widgets::FittedTabStrip;
use crate::workspace::{DropZone, PaneId};
use crate::{icons, kit};
use folio_core::{KeyPrefix, KeymapMode};
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, pin, row, scrollable, space, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, mouse, window};

impl FolioApp {
    pub fn view(&self) -> Element<'_, Message> {
        let base = self.view_base_shell();

        let empty_slot = || -> Element<'_, Message> {
            space::horizontal()
                .width(Length::Shrink)
                .height(Length::Shrink)
                .into()
        };

        // Keep every window-level overlay in a fixed positional slot so toggling window state
        // or sibling overlays never shifts Iced `Tree` indices and resets focused modal inputs.
        let layers = stack![
            base,
            if !self.chrome.window_maximized && !crate::platform::is_web_platform() {
                self.view_window_resize_handles()
            } else {
                empty_slot()
            },
            if let Some(sel_info) = self.active_window_selection_for_toolbar() {
                self.view_selection_toolbar(&sel_info)
            } else {
                empty_slot()
            },
            self.view_window_pane_popups(),
            if let super::ActiveOverlay::ContextMenu(cm) = &self.overlay {
                self.view_context_menu_overlay(cm)
            } else {
                empty_slot()
            },
            if self.overlay.is_file_menu() {
                self.view_file_menu()
            } else {
                empty_slot()
            },
            if self.overlay.is_settings() {
                self.view_settings_popover()
            } else {
                empty_slot()
            },
            if let super::ActiveOverlay::CitationEditor(ed) = &self.overlay {
                self.view_citation_editor_modal(ed)
            } else {
                empty_slot()
            },
            if let super::ActiveOverlay::KillRingPicker(picker) = &self.overlay {
                self.view_kill_ring_picker(picker)
            } else {
                empty_slot()
            },
            if let Some(palette) = self.overlay.as_command_palette() {
                self.view_command_palette(palette)
            } else {
                empty_slot()
            },
            if self.overlay.is_session_timer_popover() {
                self.view_session_timer_popover()
            } else {
                empty_slot()
            },
            if self.overlay.is_update_popover() {
                self.view_update_popover()
            } else {
                empty_slot()
            },
            if let Some(modal) = self.overlay.as_edit_entity() {
                self.view_edit_entity_modal(modal)
            } else {
                empty_slot()
            },
            if let Some(confirm) = self.overlay.as_confirm_convert_to_metadata() {
                self.view_convert_to_metadata_confirm(confirm)
            } else {
                empty_slot()
            },
            if let Some(unsaved) = self.overlay.as_unsaved_changes_confirm() {
                self.view_unsaved_changes_dialog(unsaved)
            } else {
                empty_slot()
            },
            if let Some(picker) = self.overlay.as_unicode_picker() {
                self.view_unicode_picker_overlay(picker)
            } else {
                empty_slot()
            },
            if let Some(publish) = self.overlay.as_publish() {
                self.view_publish_dialog(publish)
            } else {
                empty_slot()
            },
            if let Some(wiz) = self.overlay.as_substack_wizard() {
                self.view_substack_wizard_modal(wiz)
            } else {
                empty_slot()
            },
        ];

        let inline_mode = if self.overlay.is_confirm_convert_to_metadata() {
            InlineOverlayShortcutMode::ConfirmConvertMetadata
        } else if self.overlay.is_selection_link_editor() {
            InlineOverlayShortcutMode::SelectionLink
        } else if self
            .overlay
            .as_insert_picker()
            .is_some_and(|p| p.query.trim().is_empty())
            || self
                .overlay
                .as_block_menu()
                .is_some_and(|m| m.query.trim().is_empty())
        {
            InlineOverlayShortcutMode::BlockPickerGrid
        } else if let Some(picker) = self.overlay.as_unicode_picker() {
            InlineOverlayShortcutMode::UnicodePicker {
                query_empty: picker.query.is_empty(),
            }
        } else {
            InlineOverlayShortcutMode::None
        };

        GlobalShortcutLayer::new(self.shortcut_context(), layers)
            .with_inline_mode(inline_mode)
            .into()
    }

    fn view_base_shell(&self) -> Element<'_, Message> {
        let palette = self.settings.theme.palette();
        let sheet_t = self.motion.workbench_sheet.value();
        let desk_bg = lerp_rgba(palette.paper, palette.paper_recessed, sheet_t);

        let left_w = (LEFT_SIDEBAR_WIDTH * self.motion.left_sidebar.value()).round();
        let right_w = (RIGHT_SIDEBAR_WIDTH * self.motion.right_sidebar.value()).round();
        let show_left = self.settings.panels.outline_open || left_w > 0.5;
        let show_right = self.settings.panels.right_panel_open || right_w > 0.5;

        let left_pad = if show_left { 4.0 } else { 12.0 } * sheet_t;
        let right_pad = if show_right { 4.0 } else { 12.0 } * sheet_t;
        let bottom_pad = if self.status_hud_visible() { 8.0 } else { 12.0 } * sheet_t;

        let workspace_view = self.view_pane_node(&self.workspace.root);
        let center_col = column![
            self.view_center_titlebar(desk_bg, show_left, show_right),
            container(workspace_view)
                .id(Id::new("workspace-root"))
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: 0.0,
                    right: right_pad,
                    bottom: bottom_pad,
                    left: left_pad,
                })
                .style(move |_| kit::flat_surface(desk_bg)),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        // Keep left_slot, center_col, and right_slot in fixed positional slots so toggling
        // either sidebar never shifts `center_col`'s Iced widget-tree index and resets focus/state.
        // Iced 0.14's `Row::push` omits children with `size_hint().is_void()` (either axis
        // `Length::Fixed(0.0)`), so the collapsed placeholder uses `Length::Shrink` on both axes
        // (resolving to 0x0 px in layout while staying mounted in `Row.children`).
        let empty_side_slot = || -> Element<'_, Message> {
            space::horizontal()
                .width(Length::Shrink)
                .height(Length::Shrink)
                .into()
        };
        let left_slot: Element<'_, Message> = if show_left {
            UnclampedPin::clipped_drawer(
                self.view_outline_sidebar(),
                LEFT_SIDEBAR_WIDTH,
                left_w,
                false,
            )
            .into()
        } else {
            empty_side_slot()
        };
        let right_slot: Element<'_, Message> = if show_right {
            UnclampedPin::clipped_drawer(
                self.view_right_inspector(self.settings.right_drawer_tab),
                RIGHT_SIDEBAR_WIDTH,
                right_w,
                true,
            )
            .into()
        } else {
            empty_side_slot()
        };
        let main_row = row![left_slot, center_col, right_slot]
            .height(Length::Fill)
            .width(Length::Fill);

        let mut root_col = column![main_row];
        if self.status_hud_visible() {
            root_col = root_col.push(self.view_status_hud(desk_bg));
        }
        let outer_radius = self.window_outer_radius();
        let outer_border_width =
            if self.chrome.window_maximized || crate::platform::is_web_platform() {
                0.0
            } else {
                1.0
            };

        container(root_col)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(outer_border_width)
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(desk_bg))),
                border: Border {
                    color: kit::rgba(palette.border),
                    width: outer_border_width,
                    radius: outer_radius.into(),
                },
                ..container::Style::default()
            })
            .into()
    }

    fn view_window_resize_handles(&self) -> Element<'_, Message> {
        let edge_bar = |dir: window::Direction,
                        w: Length,
                        h: Length,
                        cursor: mouse::Interaction|
         -> Element<'_, Message> {
            mouse_area(space::horizontal().width(w).height(h))
                .interaction(cursor)
                .on_press(Message::WindowDragResize(dir))
                .into()
        };

        let top_row = row![
            edge_bar(
                window::Direction::NorthWest,
                Length::Fixed(8.0),
                Length::Fixed(3.0),
                mouse::Interaction::ResizingDiagonallyDown,
            ),
            edge_bar(
                window::Direction::North,
                Length::Fill,
                Length::Fixed(3.0),
                mouse::Interaction::ResizingVertically,
            ),
            edge_bar(
                window::Direction::NorthEast,
                Length::Fixed(8.0),
                Length::Fixed(3.0),
                mouse::Interaction::ResizingDiagonallyUp,
            ),
        ]
        .width(Length::Fill);

        let bottom_row = row![
            edge_bar(
                window::Direction::SouthWest,
                Length::Fixed(8.0),
                Length::Fixed(5.0),
                mouse::Interaction::ResizingDiagonallyUp,
            ),
            edge_bar(
                window::Direction::South,
                Length::Fill,
                Length::Fixed(5.0),
                mouse::Interaction::ResizingVertically,
            ),
            edge_bar(
                window::Direction::SouthEast,
                Length::Fixed(8.0),
                Length::Fixed(5.0),
                mouse::Interaction::ResizingDiagonallyDown,
            ),
        ]
        .width(Length::Fill);

        let left_strip = edge_bar(
            window::Direction::West,
            Length::Fixed(4.0),
            Length::Fill,
            mouse::Interaction::ResizingHorizontally,
        );
        let right_strip = edge_bar(
            window::Direction::East,
            Length::Fixed(4.0),
            Length::Fill,
            mouse::Interaction::ResizingHorizontally,
        );

        stack![
            container(top_row)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_top(Length::Fill),
            container(bottom_row)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_bottom(Length::Fill),
            container(left_strip)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: 3.0,
                    right: 0.0,
                    bottom: 5.0,
                    left: 0.0,
                })
                .align_left(Length::Fill),
            container(right_strip)
                .width(Length::Fill)
                .height(Length::Fill)
                .padding(Padding {
                    top: 3.0,
                    right: 0.0,
                    bottom: 5.0,
                    left: 0.0,
                })
                .align_right(Length::Fill),
        ]
        .into()
    }

    pub(super) fn view_titlebar_drag_spacer(&self) -> Element<'_, Message> {
        mouse_area(space::horizontal().width(Length::Fill).height(Length::Fill))
            .on_press(Message::TitlebarDrag)
            .on_double_click(Message::WindowToggleMaximize)
            .on_right_press(Message::WindowSystemMenu)
            .into()
    }

    pub(super) fn view_window_controls(&self) -> Element<'_, Message> {
        if crate::platform::is_web_platform() {
            return space::horizontal()
                .width(Length::Shrink)
                .height(Length::Shrink)
                .into();
        }
        let p = self.settings.theme.palette();
        let veil = self.motion.focus_veil.value();
        let icon_col = kit::rgba_alpha(p.muted_ink, veil);
        let max_icon = if self.chrome.window_maximized {
            icons::WIN_RESTORE_SVG
        } else {
            icons::WIN_MAXIMIZE_SVG
        };
        let min_btn = button(icons::icon_svg(icons::WIN_MINIMIZE_SVG, 14.0, icon_col))
            .padding([6, 7])
            .style(move |_, status| kit::chrome_toggle_style(false, status, p))
            .on_press(Message::WindowMinimize);
        let max_btn = button(icons::icon_svg(max_icon, 14.0, icon_col))
            .padding([6, 7])
            .style(move |_, status| kit::chrome_toggle_style(false, status, p))
            .on_press(Message::WindowToggleMaximize);
        let close_btn = button(icons::icon_svg(icons::CLOSE_SVG, 14.0, icon_col))
        .padding([6, 7])
        .style(move |_, status| {
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: if hovered {
                    Some(Background::Color(kit::rgba_alpha(p.spell_error, 0.18)))
                } else {
                    None
                },
                text_color: kit::rgba(if hovered { p.spell_error } else { p.muted_ink }),
                border: Border {
                    radius: 6.0.into(),
                    ..Border::default()
                },
                ..button::Style::default()
            }
        })
        .on_press(Message::WindowClose);

        row![min_btn, max_btn, close_btn]
            .spacing(2)
            .align_y(Alignment::Center)
            .into()
    }

    fn view_center_titlebar(
        &self,
        surface_bg: [f32; 4],
        show_left_drawer: bool,
        show_right_drawer: bool,
    ) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let veil = self.motion.focus_veil.value();
        let is_dragging = self.drag.is_tab();
        let file_menu_open = self.overlay.is_file_menu();

        let mut bar = row![].spacing(6).align_y(Alignment::Center);

        if !self.settings.panels.outline_open {
            bar = bar.push(kit::with_id(
                "titlebar-toggle-outline",
                button(icons::icon_svg(
                    icons::PANEL_LEFT_SVG,
                    16.0,
                    kit::rgba_alpha(p.muted_ink, veil),
                ))
                .padding([6, 7])
                .style(move |_, status| kit::chrome_toggle_style(false, status, p))
                .on_press(Message::ToggleOutline),
            ));
        }

        let file_fg = kit::rgba_alpha(if file_menu_open { p.accent } else { p.ink }, veil);
        let file_btn = button(
            row![
                text("File").size(12.5).color(file_fg),
                icons::icon_svg(icons::CHEVRON_DOWN_SVG, 12.0, file_fg),
            ]
            .spacing(4)
            .align_y(Alignment::Center),
        )
        .padding([5, 9])
        .style(move |_, status| kit::chrome_toggle_style(file_menu_open, status, p))
        .on_press(Message::ToggleFileMenu);
        bar = bar.push(file_btn);
        bar = bar.push(space::horizontal().width(Length::Fixed(4.0)));

        let single_pane = self.workspace.is_single_pane();
        let dragging_from_unfocused = self
            .drag
            .as_tab()
            .is_some_and(|d| !d.from_was_focused);
        if let Some((pane_id, tabs, active_tab)) = self.workspace.focused_leaf() {
            if single_pane && tabs.len() == 1 && !is_dragging {
                let entry = &tabs[0];
                let mut title_row = row![
                    text(entry.title.clone())
                        .size(12.5)
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba_alpha(p.ink, veil)),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                if let Some(dot) = self.view_tab_save_dot(entry.tab_id, entry.save_state, veil) {
                    title_row = title_row.push(dot);
                }
                let title_el = mouse_area(
                    container(title_row)
                        .id(Id::new("single-tab-window-title"))
                        .padding([4, 4]),
                )
                .on_press(Message::TitlebarDrag)
                .on_double_click(Message::WindowToggleMaximize)
                .on_right_press(Message::WindowSystemMenu);
                bar = bar.push(title_el).push(self.view_titlebar_drag_spacer());
            } else if dragging_from_unfocused {
                // Keep the newly focused pane's tabs stationary in its recessed header until
                // pointer release so clicking an unfocused tab never shifts the layout mid-click.
                bar = bar.push(self.view_titlebar_drag_spacer());
            } else {
                bar = bar.push(self.view_scrollable_tab_strip(pane_id, tabs, active_tab, true));
            }
        } else {
            bar = bar.push(self.view_titlebar_drag_spacer());
        }

        bar = self.push_titlebar_right_controls(bar, p, veil);

        let inner_r = self.window_inner_radius();
        let top_left = if show_left_drawer { 0.0 } else { inner_r };
        let top_right = if show_right_drawer { 0.0 } else { inner_r };
        container(bar)
            .height(Length::Fixed(40.0))
            .padding(Padding {
                top: 0.0,
                right: 10.0,
                bottom: 0.0,
                left: 10.0,
            })
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .style(move |_| {
                kit::rounded_surface(
                    surface_bg,
                    iced::border::Radius {
                        top_left,
                        top_right,
                        bottom_right: 0.0,
                        bottom_left: 0.0,
                    },
                )
            })
            .into()
    }

    fn push_titlebar_right_controls<'a>(
        &'a self,
        mut bar: iced::widget::Row<'a, Message>,
        p: crate::theme::ThemePalette,
        veil: f32,
    ) -> iced::widget::Row<'a, Message> {
        if self.is_publish_available() {
            let mut fg = kit::on_accent_color(p);
            fg.a *= veil;
            let publish_btn = button(
                text("Publish")
                    .size(11.5)
                    .wrapping(text::Wrapping::None)
                    .color(fg),
            )
            .padding([5, 11])
            .style(move |_, status| {
                let mut st = kit::primary_button_style(status, p);
                if let Some(Background::Color(ref mut c)) = st.background {
                    c.a *= veil;
                }
                st.text_color.a *= veil;
                st.border.color.a *= veil;
                st
            })
            .on_press(Message::Integrations(IntegrationsAction::OpenPublishDialog));
            bar = bar.push(kit::with_id(TITLEBAR_PUBLISH_ID, publish_btn));
        }

        let workbench_active =
            self.settings.panels.outline_open || self.settings.panels.right_panel_open;
        let wb_fg = kit::rgba_alpha(if workbench_active { p.accent } else { p.muted_ink }, veil);
        let workbench_btn = button(
            row![
                icons::icon_svg(icons::WORKBENCH_SVG, 14.0, wb_fg),
                text("Workbench")
                    .size(12.0)
                    .wrapping(text::Wrapping::None)
                    .color(wb_fg),
            ]
            .spacing(5)
            .align_y(Alignment::Center),
        )
        .padding([5, 8])
        .style(move |_, status| kit::chrome_toggle_style(workbench_active, status, p))
        .on_press(Message::ToggleWorkbench);
        bar = bar.push(kit::with_id(TITLEBAR_WORKBENCH_ID, workbench_btn));

        let settings_active = self.overlay.is_settings();
        bar = bar.push(kit::with_id(
            "titlebar-toggle-settings",
            button(icons::icon_svg(
                icons::SETTINGS_SVG,
                16.0,
                kit::rgba_alpha(if settings_active { p.accent } else { p.muted_ink }, veil),
            ))
            .padding([6, 7])
            .style(move |_, status| kit::chrome_toggle_style(settings_active, status, p))
            .on_press(Message::ToggleSettings),
        ));

        if !self.settings.panels.right_panel_open {
            bar = bar.push(kit::with_id(
                "titlebar-toggle-right-panel",
                button(icons::icon_svg(
                    icons::PANEL_RIGHT_SVG,
                    16.0,
                    kit::rgba_alpha(p.muted_ink, veil),
                ))
                .padding([6, 7])
                .style(move |_, status| kit::chrome_toggle_style(false, status, p))
                .on_press(Message::ToggleRightPanel),
            ));
            if !crate::platform::is_web_platform() {
                bar = bar
                    .push(space::horizontal().width(Length::Fixed(4.0)))
                    .push(self.view_window_controls());
            }
        }
        bar
    }

    pub(super) fn view_scrollable_tab_strip<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [crate::workspace::TabEntry],
        active_tab: usize,
        is_focused: bool,
    ) -> Element<'a, Message> {
        let veil = if is_focused {
            self.motion.focus_veil.value()
        } else {
            1.0
        };
        let tail_slot = DropZone::TabSlot(tabs.len());
        let tail_area: Element<'_, Message> = if self.drag.is_tab() {
            mouse_area(space::horizontal().width(Length::Fill).height(Length::Fill))
                .on_enter(Message::TabHoverDrop(Some((pane_id, tail_slot))))
                .on_exit(Message::TabExitDrop(pane_id, tail_slot))
                .on_release(Message::TabDropOn(pane_id, tail_slot))
                .into()
        } else if is_focused {
            self.view_titlebar_drag_spacer()
        } else {
            space::horizontal()
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };
        let tabs_scroller = scrollable(self.view_tab_pill_list(pane_id, tabs, active_tab, is_focused))
            .direction(scrollable::Direction::Horizontal(
                scrollable::Scrollbar::hidden(),
            ))
            .width(Length::Shrink);
        FittedTabStrip::new(
            tabs_scroller,
            self.view_new_tab_button(pane_id, veil),
            tail_area,
            4.0,
        )
        .into()
    }

    pub(super) fn view_new_tab_button(&self, pane_id: PaneId, veil: f32) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let plus_btn = button(icons::icon_svg(
            icons::PLUS_SVG,
            14.0,
            kit::rgba_alpha(p.muted_ink, veil),
        ))
        .padding([6, 7])
        .style(move |_, status| kit::chrome_toggle_style(false, status, p))
        .on_press(Message::NewTabInPane(pane_id));
        container(plus_btn)
            .id(Id::from(format!("pane-new-tab-{}", pane_id.0)))
            .into()
    }

    pub(super) fn view_tab_pill_list<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [crate::workspace::TabEntry],
        active_tab: usize,
        is_focused: bool,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let veil = if is_focused {
            self.motion.focus_veil.value()
        } else {
            1.0
        };
        let is_dragging = self.drag.is_tab();
        let mut tab_row = row![].spacing(4).align_y(Alignment::Center);

        for (idx, entry) in tabs.iter().enumerate() {
            let is_active = idx == active_tab;
            let is_drop_hovered = self.hover.drop == Some((pane_id, DropZone::TabSlot(idx)));
            let text_col = if is_focused {
                if is_active {
                    kit::rgba_alpha(p.ink, veil)
                } else {
                    kit::rgba_alpha(p.muted_ink, veil)
                }
            } else if is_active {
                kit::rgba(p.muted_ink)
            } else {
                kit::rgba_alpha(p.muted_ink, 0.65)
            };
            let close_icon = icons::icon_svg(
                icons::CLOSE_SVG,
                10.5,
                kit::rgba_alpha(p.muted_ink, if is_focused { 0.85 * veil } else { 0.55 }),
            );
            let mut pill_content = row![
                text(entry.title.clone())
                    .size(if is_focused { 12.0 } else { 11.5 })
                    .wrapping(text::Wrapping::None)
                    .color(text_col),
            ]
            .spacing(5)
            .align_y(Alignment::Center);
            if let Some(dot) = self.view_tab_save_dot(entry.tab_id, entry.save_state, veil) {
                pill_content = pill_content.push(dot);
            }
            pill_content = pill_content.push(
                button(close_icon)
                    .padding([2, 3])
                    .style(move |_, status| kit::menu_row_style(status, p))
                    .on_press(Message::CloseTab(pane_id, idx)),
            );

            let pad = if is_focused { [4, 9] } else { [2, 6] };
            let pill = container(pill_content)
                .id(Id::from(format!("tab-pill-{}-{idx}", pane_id.0)))
                .padding(pad)
                .style(move |_| {
                let bg = if is_drop_hovered {
                    kit::rgba(p.selection)
                } else if is_active && is_focused {
                    let mut c = kit::active_tab_pill_bg(p);
                    c.a *= veil;
                    c
                } else {
                    Color::TRANSPARENT
                };
                let (border_col, border_w) = if is_drop_hovered {
                    (kit::rgba(p.accent), 1.5)
                } else {
                    (Color::TRANSPARENT, 0.0)
                };
                container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border {
                        color: border_col,
                        width: border_w,
                        radius: 5.0.into(),
                    },
                    text_color: Some(text_col),
                    ..container::Style::default()
                }
            });

            let area = if is_dragging {
                mouse_area(pill)
                    .on_enter(Message::TabHoverDrop(Some((
                        pane_id,
                        DropZone::TabSlot(idx),
                    ))))
                    .on_exit(Message::TabExitDrop(pane_id, DropZone::TabSlot(idx)))
                    .on_release(Message::TabDropOn(pane_id, DropZone::TabSlot(idx)))
            } else {
                mouse_area(pill).on_press(Message::TabDragStart(pane_id, idx, entry.title.clone()))
            };
            tab_row = tab_row.push(area);
        }

        tab_row.into()
    }

    fn view_file_menu(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let mode = self.settings.keymap_mode;
        let focused_pane = self.workspace.focused_pane;
        let left_w = (LEFT_SIDEBAR_WIDTH * self.motion.left_sidebar.value()).round();
        let menu_x = if left_w > 0.5 {
            left_w + 11.0
        } else {
            44.0
        };
        let menu_y = 44.0 + ((1.0 - self.motion.modal_appear.value()) * 6.0).round();
        let menu_w = 236.0;

        let file_action = |icon_bytes: &'static [u8],
                           label: &'static str,
                           shortcut: &'static str,
                           msg: Message|
         -> Element<'_, Message> {
            kit::menu_action_row(
                kit::MenuActionRowSpec {
                    id: None,
                    leading: Some(icons::icon_svg(icon_bytes, 14.0, kit::rgba(p.muted_ink)).into()),
                    label,
                    trailing: shortcut,
                    text_color: None,
                    on_press: Some(msg),
                    on_hover: Some(Message::HoverFileMenuSubmenu(FileMenuSubmenu::None)),
                },
                p,
            )
        };
        let active_sub = self.overlay.file_menu_submenu();
        let file_submenu = |icon_bytes: &'static [u8],
                            label: &'static str,
                            sub: FileMenuSubmenu|
         -> Element<'_, Message> {
            let active = active_sub == sub;
            let ic_col = kit::rgba(if active { p.accent } else { p.muted_ink });
            kit::menu_submenu_row(
                kit::MenuSubmenuRowSpec {
                    id: None,
                    leading: Some(icons::icon_svg(icon_bytes, 14.0, ic_col).into()),
                    label,
                    trailing: "",
                    active,
                    on_hover: Message::HoverFileMenuSubmenu(sub),
                    on_press: Message::SetFileMenuSubmenu(sub),
                },
                p,
            )
        };

        let primary_col = column![
            file_action(
                icons::FILE_PLUS_SVG,
                "New Tab",
                match mode {
                    KeymapMode::Cua => "Ctrl+T",
                    KeymapMode::Emacs | KeymapMode::WordStar => "",
                },
                Message::NewTabInPane(focused_pane),
            ),
            file_action(
                icons::FOLDER_OPEN_SVG,
                "Open…",
                match mode {
                    KeymapMode::Emacs => "C-x C-f",
                    KeymapMode::Cua => "Ctrl+O",
                    KeymapMode::WordStar => "",
                },
                Message::OpenFileDialog,
            ),
            file_submenu(icons::CLOCK_SVG, "Open Recent", FileMenuSubmenu::Recent),
            kit::hairline_h(p.border),
            file_action(
                icons::SAVE_SVG,
                "Save",
                match mode {
                    KeymapMode::Emacs => "C-x C-s",
                    KeymapMode::Cua => "Ctrl+S",
                    KeymapMode::WordStar => "Alt+S",
                },
                Message::SaveActiveDocument,
            ),
            file_action(
                icons::SAVE_ALL_SVG,
                "Save As…",
                match mode {
                    KeymapMode::Emacs => "C-x C-w",
                    KeymapMode::Cua => "Ctrl+Shift+S",
                    KeymapMode::WordStar => "Alt+Shift+S",
                },
                Message::SaveAsActiveDocument,
            ),
            kit::hairline_h(p.border),
            file_submenu(icons::IMPORT_SVG, "Import", FileMenuSubmenu::Import),
            file_submenu(icons::EXPORT_SVG, "Export As", FileMenuSubmenu::Export),
            kit::hairline_h(p.border),
            file_action(
                icons::FILE_TEXT_SVG,
                "Title Page & Metadata",
                "",
                Message::OpenOrInsertDocumentMetadata,
            ),
        ]
        .spacing(2);

        let primary_card = opaque(
            container(primary_col)
                .width(Length::Fixed(menu_w))
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        );

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseFileMenu);

        let menu_cluster: Element<'_, Message> = match active_sub {
            FileMenuSubmenu::None => primary_card,
            FileMenuSubmenu::Recent => self.view_file_menu_recent_submenu(primary_card),
            FileMenuSubmenu::Import => self.view_file_menu_import_submenu(primary_card),
            FileMenuSubmenu::Export => self.view_file_menu_export_submenu(primary_card),
        };

        stack![backdrop, pin(menu_cluster).x(menu_x).y(menu_y)].into()
    }

    fn view_file_menu_recent_submenu<'a>(
        &'a self,
        primary_card: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let mut sub_col = column![].spacing(2);
        if self.settings.recent_files.is_empty() {
            sub_col = sub_col.push(
                container(
                    text("No recent files yet")
                        .size(11.5)
                        .color(kit::rgba(p.muted_ink)),
                )
                .padding([8, 10]),
            );
        } else {
            for path in &self.settings.recent_files {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Document")
                    .to_owned();
                let parent = path
                    .parent()
                    .and_then(|dir| dir.to_str())
                    .map(|s| truncate(s, 36))
                    .unwrap_or_default();
                let item = button(
                    column![
                        text(truncate(&name, 30)).size(12.0).color(kit::rgba(p.ink)),
                        text(parent).size(10.0).color(kit::rgba(p.muted_ink)),
                    ]
                    .spacing(1),
                )
                .width(Length::Fill)
                .padding([5, 10])
                .style(move |_, status| kit::menu_row_style(status, p))
                .on_press(Message::OpenRecentFile(path.clone()));
                sub_col = sub_col.push(item);
            }
            sub_col = sub_col.push(kit::hairline_h(p.border)).push(
                button(
                    row![
                        icons::icon_svg(icons::TRASH_SVG, 14.0, kit::rgba(p.muted_ink)),
                        text("Clear Recent")
                            .size(11.5)
                            .color(kit::rgba(p.muted_ink)),
                    ]
                    .spacing(7)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([6, 10])
                .style(move |_, status| kit::menu_row_style(status, p))
                .on_press(Message::ClearRecentFiles),
            );
        }
        let sub_card = opaque(
            container(sub_col)
                .width(Length::Fixed(256.0))
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        );
        row![
            primary_card,
            container(sub_card).padding(Padding {
                top: 56.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            }),
        ]
        .spacing(6)
        .align_y(Alignment::Start)
        .into()
    }

    fn file_menu_format_row<'a>(
        &'a self,
        label: &'static str,
        ext: &'static str,
        msg: Message,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        button(
            row![
                icons::icon_svg(icons::FILE_TEXT_SVG, 14.0, kit::rgba(p.muted_ink)),
                text(label).size(12.0).color(kit::rgba(p.ink)),
                space::horizontal(),
                text(ext).size(10.5).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([6, 10])
        .style(move |_, status| kit::menu_row_style(status, p))
        .on_press(msg)
        .into()
    }

    fn view_file_menu_import_submenu<'a>(
        &'a self,
        primary_card: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let sub_col = column![
            self.file_menu_format_row("Fountain", ".fountain", Message::ImportFountain),
            self.file_menu_format_row("Fade In", ".fadein", Message::ImportFadeIn),
            self.file_menu_format_row("Final Draft", ".fdx", Message::ImportFdx),
        ]
        .spacing(2);
        let sub_card = opaque(
            container(sub_col)
                .width(Length::Fixed(214.0))
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        );
        row![
            primary_card,
            container(sub_card).padding(Padding {
                top: 158.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            }),
        ]
        .spacing(6)
        .align_y(Alignment::Start)
        .into()
    }

    fn view_file_menu_export_submenu<'a>(
        &'a self,
        primary_card: Element<'a, Message>,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let sub_col = column![
            self.file_menu_format_row("Markdown", ".md", Message::ExportMarkdown),
            self.file_menu_format_row("BibTeX", ".bib", Message::ExportBibtex),
            self.file_menu_format_row("CSL-JSON", ".json", Message::ExportCslJson),
            self.file_menu_format_row("Hayagriva YAML", ".yaml", Message::ExportHayagrivaYaml),
            self.file_menu_format_row("HTML Essay", ".html", Message::ExportHtml),
            kit::hairline_h(p.border),
            self.file_menu_format_row("Fountain", ".fountain", Message::ExportFountain),
            self.file_menu_format_row("Final Draft", ".fdx", Message::ExportFdx),
            self.file_menu_format_row("Screenplay PDF", ".pdf", Message::ExportScreenplayPdf),
        ]
        .spacing(2);
        let sub_card = opaque(
            container(sub_col)
                .width(Length::Fixed(214.0))
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        );
        row![
            primary_card,
            container(sub_card).padding(Padding {
                top: 188.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            }),
        ]
        .spacing(6)
        .align_y(Alignment::Start)
        .into()
    }

    /// Returns the cached `ScreenplayPageBreakMap` for `doc_id` when screenplay PDF page-break
    /// guides are enabled in settings, or `None` when hidden or not yet computed.
    pub(super) fn screenplay_page_breaks_for_doc(
        &self,
        doc_id: super::DocId,
    ) -> Option<std::sync::Arc<folio_typo::ScreenplayPageBreakMap>> {
        self.settings
            .canvas_guides
            .show_script_page_breaks
            .then(|| {
                self.documents
                    .get(&doc_id)
                    .and_then(|d| d.screenplay_page_breaks.as_ref())
                    .map(|(_, map)| std::sync::Arc::clone(map))
            })
            .flatten()
    }

    /// Returns the page count shown in the bottom status HUD.
    ///
    /// Uses the exact exported PDF body page count from `ScreenplayPageBreakMap` whenever the
    /// active document has screenplay blocks and a background pagination map is ready; falls
    /// back to the 55-line canvas estimate while the first pass is in flight, and uses
    /// 250 words/page for prose documents.
    pub fn active_status_bar_page_count(&self, words: usize) -> usize {
        if self.active_doc_has_script_blocks() {
            if let Some((_, map)) = self
                .active_document()
                .and_then(|d| d.screenplay_page_breaks.as_ref())
                && !map.runs.is_empty()
            {
                return map.total_body_pages;
            }
            let pane_w = self
                .active_tab_model()
                .map_or(1280.0, |m| m.last_viewport_width.max(240.0));
            let frame_typo = folio_typo::clamped_frame_typography(&self.typo, pane_w);
            let page_h =
                f64::from(folio_typo::screenplay_page_body_height_px(&frame_typo)).max(64.0);
            let non_omitted_h = self.active_document().map_or(0.0, |d| {
                d.doc
                    .read(|buf| buf.non_omitted_height_between(0, buf.block_count()))
            });
            if non_omitted_h <= 0.0 {
                0
            } else {
                (non_omitted_h / page_h).ceil() as usize
            }
        } else if words == 0 {
            0
        } else {
            words.div_ceil(250)
        }
    }

    fn view_status_hud(&self, surface_bg: [f32; 4]) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let veil = self.motion.focus_veil.value();
        let (words, paragraphs) = self
            .active_document()
            .map_or((0, 0), |d| (d.word_count, d.paragraph_count));
        let percent = self
            .active_tab_model()
            .map(crate::doc_widget::LiveTabModel::progress_percent)
            .unwrap_or(0);
        let pages = self.active_status_bar_page_count(words);
        let read_mins = if words == 0 { 0 } else { words.div_ceil(230) };
        let today = self.words_typed_today;

        let word_label = if words == 1 { "word" } else { "words" };
        let para_label = if paragraphs == 1 {
            "paragraph"
        } else {
            "paragraphs"
        };
        let page_label = if pages == 1 { "page" } else { "pages" };

        let metrics = format!(
            "{percent}%  ·  {words} {word_label}  ·  {paragraphs} {para_label}  ·  {pages} {page_label}  ·  {read_mins} min read  ·  {today} typed today"
        );

        let (transient, is_accent) = if let Some(ref q) = self.input.active_isearch {
            (format!("I-search: {q}"), true)
        } else if let Some(prefix) = self.input.active_prefix {
            (
                match prefix {
                    KeyPrefix::CtrlX => "C-x-".into(),
                    KeyPrefix::CtrlC => "C-c-".into(),
                },
                true,
            )
        } else if let Some(drag) = self.drag.as_tab() {
            (
                format!("Drop '{}' on a tab bar or pane edge", drag.title),
                true,
            )
        } else if let Some((_, ref target)) = self.hover.link {
            (truncate(target, 72), true)
        } else {
            (truncate(&self.status_toast, 84), false)
        };

        let mut hud = row![
            super::session_timer::view_status_timer_trigger(self, metrics),
            space::horizontal(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if !transient.is_empty() {
            hud = hud.push(
                text(transient)
                    .size(11.5)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba_alpha(if is_accent { p.accent } else { p.muted_ink }, veil)),
            );
        }

        if let Some(autosave_label) = self
            .active_document()
            .and_then(|d| d.autosave_state.status_bar_label())
        {
            hud = hud.push(
                container(
                    text(autosave_label)
                        .size(11.5)
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba_alpha(p.muted_ink, veil)),
                )
                .id(Id::new(super::STATUS_AUTOSAVE_INDICATOR_ID)),
            );
        }

        if let Some(update_icon) = self.view_status_update_trigger(p, surface_bg) {
            hud = hud.push(update_icon);
        }

        let inner_r = self.window_inner_radius();
        container(hud)
            .id(Id::new("status-hud"))
            .height(Length::Fixed(30.0))
            .padding([0, 16])
            .align_y(iced::alignment::Vertical::Center)
            .width(Length::Fill)
            .style(move |_| {
                kit::rounded_surface(
                    surface_bg,
                    iced::border::Radius {
                        top_left: 0.0,
                        top_right: 0.0,
                        bottom_right: inner_r,
                        bottom_left: inner_r,
                    },
                )
            })
            .into()
    }
}
