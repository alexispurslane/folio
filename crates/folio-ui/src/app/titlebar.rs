//! Root `FolioApp::view`, custom window chrome, titlebar, tab pills, File menu, and status HUD.

use super::inspector_view::{LEFT_SIDEBAR_WIDTH, RIGHT_SIDEBAR_WIDTH};
use super::integrations_ops::IntegrationsAction;
use super::motion_ops::TITLEBAR_WORKBENCH_ID;
use super::publish_ops::TITLEBAR_PUBLISH_ID;
use super::widgets::{GlobalShortcutLayer, InlineOverlayShortcutMode, truncate};
use super::{FolioApp, Message};
use crate::command_palette::PaletteMessage;
use crate::doc_widget::UnclampedPin;
use crate::motion::lerp_rgba;
use crate::motion_widgets::{EllipsizedText, FittedTabStrip};
use crate::responsive::{ChromeTier, SidebarPlacement};
use crate::workspace::{DropZone, PaneId};
use crate::{icons, kit};
use folio_core::KeyPrefix;
use iced::widget::{
    Id, button, column, container, mouse_area, row, space, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, mouse, window};

impl FolioApp {
    /// Returns the solid background RGBA drawn behind safe-area insets, matching any active
    /// overlay drawer or modal dim scrim so status bars and cutouts show no bright bands.
    pub fn safe_area_background_rgba(&self) -> [f32; 4] {
        let palette = self.active_theme().palette();
        let resp = self.responsive_metrics();
        if self.overlay.is_settings() && resp.settings_compact_nav() {
            return palette.paper;
        }
        let mut color = lerp_rgba(
            palette.paper,
            palette.paper_recessed,
            self.motion.workbench_sheet.value(),
        );
        let dark = kit::is_dark_palette(palette);
        let drawer_alpha = self.active_overlay_sidebar_scrim_alpha(resp, dark);
        if drawer_alpha > 0.0 {
            color = crate::theme::composite_over([0.0, 0.0, 0.0, drawer_alpha], color);
        }
        let modal_alpha = self.active_modal_scrim_alpha(dark);
        if modal_alpha > 0.0 {
            color = crate::theme::composite_over([0.0, 0.0, 0.0, modal_alpha], color);
        }
        color
    }

    fn active_overlay_sidebar_scrim_alpha(
        &self,
        resp: crate::responsive::ResponsiveMetrics,
        dark: bool,
    ) -> f32 {
        let panel_progress = |placement: SidebarPlacement, open: bool, anim: f32| {
            (placement == SidebarPlacement::OverlaySheet && (open || anim > 0.01))
                .then(|| anim.clamp(0.0, 1.0))
        };
        let left = panel_progress(
            resp.left_sidebar_placement,
            self.settings.panels.outline_open,
            self.motion.left_sidebar.value(),
        );
        let right = panel_progress(
            resp.right_sidebar_placement,
            self.settings.panels.right_panel_open,
            self.motion.right_sidebar.value(),
        );
        let progress = match (left, right) {
            (None, None) => return 0.0,
            (Some(l), None) => l,
            (None, Some(r)) => r,
            (Some(l), Some(r)) => match self.chrome.last_overlay_drawer_side {
                crate::responsive::OverlayDrawerSide::Left => l,
                crate::responsive::OverlayDrawerSide::Right => r,
            },
        };
        (if dark { 0.42 } else { 0.24 }) * progress
    }

    fn active_modal_scrim_alpha(&self, dark: bool) -> f32 {
        let t = self.motion.modal_appear.value().clamp(0.0, 1.0);
        match &self.overlay {
            super::ActiveOverlay::Settings { .. } => 0.22 * t,
            super::ActiveOverlay::CommandPalette(_) => {
                (if dark { 0.32 } else { 0.14 }) * t
            }
            super::ActiveOverlay::CitationEditor(_) | super::ActiveOverlay::EditEntity(_) => {
                0.24 * t
            }
            super::ActiveOverlay::KillRingPicker(_)
            | super::ActiveOverlay::ConfirmDeleteBlocks(_)
            | super::ActiveOverlay::UnsavedChangesConfirm(_)
            | super::ActiveOverlay::Publish(_)
            | super::ActiveOverlay::SubstackWizard(_) => 0.28 * t,
            super::ActiveOverlay::None
            | super::ActiveOverlay::FileMenu(_)
            | super::ActiveOverlay::SessionTimerPopover
            | super::ActiveOverlay::UpdatePopover
            | super::ActiveOverlay::ContextMenu(_)
            | super::ActiveOverlay::InsertPicker(_)
            | super::ActiveOverlay::BlockMenu(_)
            | super::ActiveOverlay::BlockExportMenu(_)
            | super::ActiveOverlay::Autocomplete(_)
            | super::ActiveOverlay::UnicodePicker(_)
            | super::ActiveOverlay::CommentEditor(_)
            | super::ActiveOverlay::ConfirmConvertToMetadata(_)
            | super::ActiveOverlay::SelectionLinkEditor { .. } => 0.0,
        }
    }

    /// Returns the effective chrome opacity veil (`1.0` when the phone bottom bar is active).
    pub fn chrome_veil(&self) -> f32 {
        if self.responsive_metrics().uses_bottom_bar() {
            1.0
        } else {
            self.motion.focus_veil.value()
        }
    }

    /// Returns the muted icon color for disabled toolbar actions such as Undo/Redo, keeping
    /// subtle legibility on dark and OLED Black backgrounds.
    pub fn disabled_toolbar_icon_color(theme: crate::theme::PaperTheme, veil: f32) -> Color {
        let alpha = match theme {
            crate::theme::PaperTheme::OledBlack => 0.60,
            crate::theme::PaperTheme::DarkInk => 0.50,
            crate::theme::PaperTheme::PaperLight | crate::theme::PaperTheme::WarmSepia => 0.35,
        };
        kit::rgba_alpha(theme.palette().muted_ink, alpha * veil)
    }

    /// Single authority deciding whether desktop keyboard shortcut cues appear in chrome/menus.
    pub(super) fn show_desktop_shortcut_hints(&self) -> bool {
        !(self.responsive_metrics().uses_bottom_bar() || self.input.last_input_was_touch)
    }

    pub fn view(&self) -> Element<'_, Message> {
        kit::with_touch_density(self.responsive_metrics().touch_density, || self.view_inner())
    }

    fn view_inner(&self) -> Element<'_, Message> {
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
            if !self.chrome.window_maximized && !crate::platform::uses_host_chrome() {
                self.view_window_resize_handles()
            } else {
                empty_slot()
            },
            self.view_overlay_sidebar_sheet(),
            if let Some(sel_info) = self.active_window_selection_for_toolbar() {
                self.view_selection_toolbar(&sel_info)
            } else {
                empty_slot()
            },
            if let Some(pill_info) = self.active_window_multi_block_pill() {
                self.view_multi_block_selection_pill(&pill_info)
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
            if let Some(confirm) = self.overlay.as_confirm_delete_blocks() {
                self.view_delete_blocks_confirm_dialog(confirm)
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

        let inline_mode = self.active_inline_overlay_shortcut_mode();

        let safe = self.chrome.safe_insets;
        let has_insets = safe != crate::platform::SafeInsets::default();
        let safe_bg = has_insets.then(|| Background::Color(kit::rgba(self.safe_area_background_rgba())));
        let padded_root = container(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding {
                top: safe.top,
                right: safe.right,
                bottom: safe.effective_bottom(),
                left: safe.left,
            })
            .style(move |_| container::Style {
                background: safe_bg,
                ..container::Style::default()
            });

        GlobalShortcutLayer::new(self.shortcut_context(), padded_root)
            .with_inline_mode(inline_mode)
            .with_motion_tick(self.motion.has_active(), self.motion.last_advanced_at())
            .into()
    }

    fn active_inline_overlay_shortcut_mode(&self) -> InlineOverlayShortcutMode {
        if self.overlay.is_confirm_convert_to_metadata() {
            InlineOverlayShortcutMode::ConfirmConvertMetadata
        } else if self.overlay.is_confirm_delete_blocks() {
            InlineOverlayShortcutMode::ConfirmDeleteBlocks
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
        }
    }

    fn view_base_shell(&self) -> Element<'_, Message> {
        let palette = self.active_theme().palette();
        let resp = self.responsive_metrics();
        let sheet_t = self.motion.workbench_sheet.value();
        let desk_bg = lerp_rgba(palette.paper, palette.paper_recessed, sheet_t);

        let left_docked = resp.left_sidebar_placement == SidebarPlacement::Docked;
        let right_docked = resp.right_sidebar_placement == SidebarPlacement::Docked;
        let left_w = if left_docked {
            (LEFT_SIDEBAR_WIDTH * self.motion.left_sidebar.value()).round()
        } else {
            0.0
        };
        let right_w = if right_docked {
            (RIGHT_SIDEBAR_WIDTH * self.motion.right_sidebar.value()).round()
        } else {
            0.0
        };
        let show_left = left_docked && (self.settings.panels.outline_open || left_w > 0.5);
        let show_right = right_docked && (self.settings.panels.right_panel_open || right_w > 0.5);

        let pad_scale = if resp.use_desktop_sheet_padding() {
            sheet_t
        } else {
            0.0
        };
        let left_pad = if show_left { 4.0 } else { 12.0 } * pad_scale;
        let right_pad = if show_right { 4.0 } else { 12.0 } * pad_scale;
        let bottom_pad = if self.status_hud_visible() { 8.0 } else { 12.0 } * pad_scale;

        let workspace_view = self.view_pane_node(&self.workspace.root);
        let ws_container = container(workspace_view)
            .id(Id::new("workspace-root"))
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding {
                top: 0.0,
                right: right_pad,
                bottom: bottom_pad,
                left: left_pad,
            })
            .style(move |_| kit::flat_surface(desk_bg));
        let bottom_bar = resp.uses_bottom_bar();
        let center_col = if bottom_bar {
            let mut col = column![
                self.view_phone_top_tab_bar(desk_bg, show_left, show_right),
                kit::hairline_h(palette.border),
                ws_container,
            ];
            if self.status_hud_visible() {
                col = col.push(self.view_status_hud(desk_bg));
            }
            col.push(kit::hairline_h(palette.border))
                .push(self.view_center_titlebar(desk_bg, show_left, show_right))
        } else {
            column![
                self.view_center_titlebar(desk_bg, show_left, show_right),
                ws_container,
            ]
        }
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
        if !bottom_bar && self.status_hud_visible() {
            root_col = root_col.push(self.view_status_hud(desk_bg));
        }
        let outer_radius = self.window_outer_radius();
        let outer_border_width =
            if self.chrome.window_maximized || crate::platform::uses_host_chrome() {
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
        self.view_window_controls_with_mode(false)
    }

    pub(super) fn view_window_controls_with_mode(&self, close_only: bool) -> Element<'_, Message> {
        if crate::platform::uses_host_chrome() {
            return space::horizontal()
                .width(Length::Shrink)
                .height(Length::Shrink)
                .into();
        }
        let p = self.active_theme().palette();
        let veil = self.chrome_veil();
        let icon_col = kit::rgba_alpha(p.muted_ink, veil);
        let max_icon = if self.chrome.window_maximized {
            icons::WIN_RESTORE_SVG
        } else {
            icons::WIN_MAXIMIZE_SVG
        };
        let close_btn = button(icons::icon_svg(icons::CLOSE_SVG, 14.0, icon_col))
            .padding(if close_only { [6, 4] } else { [6, 7] })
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
        let close_btn = kit::with_id("window-close-btn", close_btn);
        if close_only {
            return row![close_btn].align_y(Alignment::Center).into();
        }
        let min_btn = button(icons::icon_svg(icons::WIN_MINIMIZE_SVG, 14.0, icon_col))
            .padding([6, 7])
            .style(move |_, status| kit::chrome_toggle_style(false, status, p))
            .on_press(Message::WindowMinimize);
        let max_btn = button(icons::icon_svg(max_icon, 14.0, icon_col))
            .padding([6, 7])
            .style(move |_, status| kit::chrome_toggle_style(false, status, p))
            .on_press(Message::WindowToggleMaximize);
        row![min_btn, max_btn, close_btn]
            .spacing(2)
            .align_y(Alignment::Center)
            .into()
    }

    fn view_titlebar_file_button(
        &self,
        p: crate::theme::ThemePalette,
        veil: f32,
        resp: crate::responsive::ResponsiveMetrics,
        icon_pad: [u16; 2],
    ) -> Element<'_, Message> {
        let compact = resp.is_compact_center_titlebar();
        let file_menu_open = self.overlay.is_file_menu();
        let file_fg = kit::rgba_alpha(if file_menu_open { p.accent } else { p.ink }, veil);
        let chevron = if resp.uses_bottom_bar() {
            icons::CHEVRON_UP_SVG
        } else {
            icons::CHEVRON_DOWN_SVG
        };
        let pad = if compact {
            icon_pad
        } else if resp.uses_bottom_bar() {
            [9, 9]
        } else {
            [5, 9]
        };
        let file_btn = kit::chrome_menu_button(
            kit::ChromeMenuButtonSpec {
                compact,
                chevron_svg: chevron,
                fg: file_fg,
                active: file_menu_open,
                padding: pad,
                on_press: Message::ToggleFileMenu,
            },
            p,
        );
        kit::with_id(super::TITLEBAR_FILE_MENU_ID, file_btn)
    }

    fn view_single_tab_title_el<'a>(
        &'a self,
        entry: &'a crate::workspace::TabEntry,
        veil: f32,
        slot: SingleTabTitleSlot,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let (font_px, fill_width, pad) = match slot {
            SingleTabTitleSlot::PhoneTopStrip => (13.0, true, [2, 2]),
            SingleTabTitleSlot::CompactTopBar => (12.5, true, [4, 4]),
            SingleTabTitleSlot::WideTopBar => (12.5, false, [4, 4]),
        };
        let dot = self.view_tab_save_dot(entry.tab_id, entry.save_state, veil);
        let dot_reserve_px = if dot.is_some() { 14.0 } else { 0.0 };
        let mut title_row = row![
            EllipsizedText::new(entry.title.clone(), font_px, kit::rgba_alpha(p.ink, veil))
                .reserved_trailing_px(dot_reserve_px),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if let Some(dot) = dot {
            title_row = title_row.push(dot);
        }
        let mut title_box = container(title_row)
            .id(Id::new("single-tab-window-title"))
            .padding(pad);
        if fill_width {
            title_box = title_box.width(Length::Fill).clip(true);
        }
        mouse_area(title_box)
            .on_press(Message::TitlebarDrag)
            .on_double_click(Message::WindowToggleMaximize)
            .on_right_press(Message::WindowSystemMenu)
            .into()
    }

    fn push_desktop_titlebar_center<'a>(
        &'a self,
        mut bar: iced::widget::Row<'a, Message>,
        veil: f32,
        compact: bool,
    ) -> iced::widget::Row<'a, Message> {
        let single_pane = self.workspace.is_single_pane();
        let is_dragging = self.drag.is_tab();
        let dragging_from_unfocused = self
            .drag
            .as_tab()
            .is_some_and(|d| !d.from_was_focused);
        let Some((pane_id, tabs, active_tab)) = self.workspace.focused_leaf() else {
            return bar.push(self.view_titlebar_drag_spacer());
        };
        if single_pane && tabs.len() == 1 && !is_dragging {
            let slot = if compact {
                SingleTabTitleSlot::CompactTopBar
            } else {
                SingleTabTitleSlot::WideTopBar
            };
            bar = bar.push(self.view_single_tab_title_el(&tabs[0], veil, slot));
            if !compact {
                bar = bar.push(self.view_titlebar_drag_spacer());
            }
            return bar;
        }
        if dragging_from_unfocused {
            // Keep the newly focused pane's tabs stationary in its recessed header until
            // pointer release so clicking an unfocused tab never shifts the layout mid-click.
            return bar.push(self.view_titlebar_drag_spacer());
        }
        bar.push(self.view_scrollable_tab_strip(pane_id, tabs, active_tab, true))
    }

    fn view_phone_top_tab_bar(
        &self,
        surface_bg: [f32; 4],
        show_left_drawer: bool,
        show_right_drawer: bool,
    ) -> Element<'_, Message> {
        let veil = self.chrome_veil();
        let single_pane = self.workspace.is_single_pane();
        let is_dragging = self.drag.is_tab();
        let strip_h = self.phone_top_strip_height();

        let mut bar = row![].spacing(4).align_y(Alignment::Center);
        if let Some((pane_id, tabs, active_tab)) = self.workspace.focused_leaf() {
            if single_pane && tabs.len() == 1 && !is_dragging {
                bar = bar.push(self.view_single_tab_title_el(
                    &tabs[0],
                    veil,
                    SingleTabTitleSlot::PhoneTopStrip,
                ));
            } else {
                bar = bar.push(self.view_scrollable_tab_strip(pane_id, tabs, active_tab, true));
            }
        } else {
            bar = bar.push(self.view_titlebar_drag_spacer());
        }
        if !crate::platform::uses_host_chrome() {
            bar = bar.push(self.view_window_controls_with_mode(true));
        }

        let inner_r = self.window_inner_radius();
        let radius = iced::border::Radius {
            top_left: if show_left_drawer { 0.0 } else { inner_r },
            top_right: if show_right_drawer { 0.0 } else { inner_r },
            bottom_right: 0.0,
            bottom_left: 0.0,
        };
        let side_pad = if strip_h > 40.0 { 6.0 } else { 12.0 };
        container(bar)
            .height(Length::Fixed(strip_h))
            .padding(Padding {
                top: 0.0,
                right: side_pad,
                bottom: 0.0,
                left: side_pad,
            })
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .style(move |_| kit::rounded_surface(surface_bg, radius))
            .into()
    }

    fn view_center_titlebar(
        &self,
        surface_bg: [f32; 4],
        show_left_drawer: bool,
        show_right_drawer: bool,
    ) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let resp = self.responsive_metrics();
        let compact = resp.is_compact_center_titlebar();
        let narrow_center = resp.is_narrow_center_titlebar();
        let icon_pad = titlebar_icon_pad(resp);
        let veil = self.chrome_veil();
        let spacing = if resp.uses_bottom_bar() {
            if resp.window_size.width < 360.0 {
                0
            } else if self.is_publish_available() && resp.window_size.width < 430.0 {
                1
            } else if resp.window_size.width < 390.0 {
                2
            } else {
                4
            }
        } else if resp.window_size.width < 360.0 {
            1
        } else if narrow_center {
            2
        } else if compact {
            4
        } else {
            6
        };
        let mut bar = row![].spacing(spacing).align_y(Alignment::Center);

        let left_docked_open = self.settings.panels.outline_open
            && resp.left_sidebar_placement == SidebarPlacement::Docked;
        if !left_docked_open {
            let outline_active = self.settings.panels.outline_open;
            bar = bar.push(kit::with_id(
                "titlebar-toggle-outline",
                kit::chrome_icon_button(
                    kit::ChromeIconButtonSpec {
                        svg_bytes: icons::PANEL_LEFT_SVG,
                        size: 16.0,
                        color: kit::rgba_alpha(
                            if outline_active { p.accent } else { p.muted_ink },
                            veil,
                        ),
                        active: outline_active,
                        padding: icon_pad,
                        on_press: Some(Message::ToggleOutline),
                    },
                    p,
                ),
            ));
        }

        bar = bar.push(self.view_titlebar_file_button(p, veil, resp, icon_pad));
        if !compact {
            bar = bar.push(space::horizontal().width(Length::Fixed(4.0)));
        }

        if resp.uses_bottom_bar() {
            bar = bar.push(space::horizontal());
        } else {
            bar = self.push_desktop_titlebar_center(bar, veil, compact);
        }

        bar = self.push_titlebar_right_controls(bar, p, veil);

        let inner_r = self.window_inner_radius();
        let left_r = if show_left_drawer { 0.0 } else { inner_r };
        let right_r = if show_right_drawer { 0.0 } else { inner_r };
        let radius = if resp.uses_bottom_bar() {
            iced::border::Radius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: right_r,
                bottom_left: left_r,
            }
        } else {
            iced::border::Radius {
                top_left: left_r,
                top_right: right_r,
                bottom_right: 0.0,
                bottom_left: 0.0,
            }
        };
        let side_pad = if resp.uses_bottom_bar() {
            if resp.window_size.width < 360.0 {
                3.0
            } else if resp.window_size.width < 390.0 {
                4.0
            } else {
                6.0
            }
        } else if resp.window_size.width < 360.0 {
            4.0
        } else if compact {
            6.0
        } else {
            10.0
        };
        container(bar)
            .height(Length::Fixed(resp.titlebar_height()))
            .padding(Padding {
                top: 0.0,
                right: side_pad,
                bottom: 0.0,
                left: side_pad,
            })
            .width(Length::Fill)
            .align_y(Alignment::Center)
            .style(move |_| kit::rounded_surface(surface_bg, radius))
            .into()
    }

    fn push_titlebar_undo_redo_controls<'a>(
        &'a self,
        mut bar: iced::widget::Row<'a, Message>,
        p: crate::theme::ThemePalette,
        veil: f32,
        icon_pad: [u16; 2],
    ) -> iced::widget::Row<'a, Message> {
        let (can_undo, can_redo) = self.active_undo_redo_availability();
        let active_theme = self.active_theme();
        let undo_col = if can_undo {
            kit::rgba_alpha(p.ink, veil)
        } else {
            Self::disabled_toolbar_icon_color(active_theme, veil)
        };
        bar = bar.push(kit::with_id(
            super::TITLEBAR_UNDO_ID,
            kit::chrome_icon_button(
                kit::ChromeIconButtonSpec {
                    svg_bytes: icons::UNDO_SVG,
                    size: 15.0,
                    color: undo_col,
                    active: false,
                    padding: icon_pad,
                    on_press: can_undo.then_some(Message::ContextUndo),
                },
                p,
            ),
        ));

        let redo_col = if can_redo {
            kit::rgba_alpha(p.ink, veil)
        } else {
            Self::disabled_toolbar_icon_color(active_theme, veil)
        };
        bar.push(kit::with_id(
            super::TITLEBAR_REDO_ID,
            kit::chrome_icon_button(
                kit::ChromeIconButtonSpec {
                    svg_bytes: icons::REDO_SVG,
                    size: 15.0,
                    color: redo_col,
                    active: false,
                    padding: icon_pad,
                    on_press: can_redo.then_some(Message::ContextRedo),
                },
                p,
            ),
        ))
    }

    fn push_titlebar_right_controls<'a>(
        &'a self,
        mut bar: iced::widget::Row<'a, Message>,
        p: crate::theme::ThemePalette,
        veil: f32,
    ) -> iced::widget::Row<'a, Message> {
        let resp = self.responsive_metrics();
        let compact = resp.is_compact_center_titlebar();
        let narrow_center = resp.is_narrow_center_titlebar();
        let icon_pad = titlebar_icon_pad(resp);

        if resp.uses_bottom_bar() || self.uses_active_block_handle() {
            bar = self.push_titlebar_undo_redo_controls(bar, p, veil, icon_pad);
        }

        if compact {
            let palette_open = self.overlay.as_command_palette().is_some();
            bar = bar.push(kit::with_id(
                super::TITLEBAR_COMMAND_PALETTE_ID,
                kit::chrome_icon_button(
                    kit::ChromeIconButtonSpec {
                        svg_bytes: icons::SEARCH_SVG,
                        size: 16.0,
                        color: kit::rgba_alpha(
                            if palette_open { p.accent } else { p.muted_ink },
                            veil,
                        ),
                        active: palette_open,
                        padding: icon_pad,
                        on_press: Some(Message::Palette(PaletteMessage::Open)),
                    },
                    p,
                ),
            ));
        }

        if self.is_publish_available() {
            let publish_btn = kit::chrome_primary_button(
                kit::ChromePrimaryButtonSpec {
                    compact,
                    compact_icon: icons::GLOBE_SVG,
                    label: "Publish",
                    veil,
                    compact_padding: icon_pad,
                    on_press: Message::Integrations(IntegrationsAction::OpenPublishDialog),
                },
                p,
            );
            bar = bar.push(kit::with_id(TITLEBAR_PUBLISH_ID, publish_btn));
        }

        if !narrow_center && !resp.is_phone_layout() {
            let workbench_active =
                self.settings.panels.outline_open || self.settings.panels.right_panel_open;
            let wb_fg = kit::rgba_alpha(if workbench_active { p.accent } else { p.muted_ink }, veil);
            let workbench_btn: Element<'_, Message> = if compact {
                kit::chrome_icon_button(
                    kit::ChromeIconButtonSpec {
                        svg_bytes: icons::WORKBENCH_SVG,
                        size: 15.0,
                        color: wb_fg,
                        active: workbench_active,
                        padding: icon_pad,
                        on_press: Some(Message::ToggleWorkbench),
                    },
                    p,
                )
            } else {
                button(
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
                .on_press(Message::ToggleWorkbench)
                .into()
            };
            bar = bar.push(kit::with_id(TITLEBAR_WORKBENCH_ID, workbench_btn));
        }

        let settings_active = self.overlay.is_settings();
        bar = bar.push(kit::with_id(
            "titlebar-toggle-settings",
            kit::chrome_icon_button(
                kit::ChromeIconButtonSpec {
                    svg_bytes: icons::SETTINGS_SVG,
                    size: 16.0,
                    color: kit::rgba_alpha(
                        if settings_active { p.accent } else { p.muted_ink },
                        veil,
                    ),
                    active: settings_active,
                    padding: icon_pad,
                    on_press: Some(Message::ToggleSettings),
                },
                p,
            ),
        ));

        let right_docked_open = self.settings.panels.right_panel_open
            && resp.right_sidebar_placement == SidebarPlacement::Docked;
        if !right_docked_open {
            let right_active = self.settings.panels.right_panel_open;
            bar = bar.push(kit::with_id(
                "titlebar-toggle-right-panel",
                kit::chrome_icon_button(
                    kit::ChromeIconButtonSpec {
                        svg_bytes: icons::PANEL_RIGHT_SVG,
                        size: 16.0,
                        color: kit::rgba_alpha(
                            if right_active { p.accent } else { p.muted_ink },
                            veil,
                        ),
                        active: right_active,
                        padding: icon_pad,
                        on_press: Some(Message::ToggleRightPanel),
                    },
                    p,
                ),
            ));
            if !crate::platform::uses_host_chrome() && !resp.uses_bottom_bar() {
                if !compact {
                    bar = bar.push(space::horizontal().width(Length::Fixed(4.0)));
                }
                bar = bar.push(self.view_window_controls_with_mode(
                    resp.center_editor_width < 420.0,
                ));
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
            self.chrome_veil()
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
        let tabs_scroller = crate::kinetic_scrollable::horizontal_tab_scrollable(
            self.view_tab_pill_list(pane_id, tabs, active_tab, is_focused),
            Id::from(format!("pane-tab-scroller-{}", pane_id.0)),
            active_tab,
            tabs.len(),
        );
        FittedTabStrip::new(
            tabs_scroller,
            self.view_new_tab_button(pane_id, veil),
            tail_area,
            4.0,
        )
        .into()
    }

    pub(super) fn view_new_tab_button(&self, pane_id: PaneId, veil: f32) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let pad = if self.responsive_metrics().uses_bottom_bar() {
            [8, 5]
        } else {
            [6, 7]
        };
        let plus_btn = kit::chrome_icon_button(
            kit::ChromeIconButtonSpec {
                svg_bytes: icons::PLUS_SVG,
                size: 14.0,
                color: kit::rgba_alpha(p.muted_ink, veil),
                active: false,
                padding: pad,
                on_press: Some(Message::NewTabInPane(pane_id)),
            },
            p,
        );
        container(plus_btn)
            .id(Id::from(format!("pane-new-tab-{}", pane_id.0)))
            .into()
    }

    fn phone_tab_title_max_width(&self, has_dot: bool) -> f32 {
        let resp = self.responsive_metrics();
        let host_chrome_reserve = if crate::platform::uses_host_chrome() {
            0.0
        } else {
            28.0
        };
        let slot_w = resp.touch_density.dense_slot_w_dp().unwrap_or(48.0);
        let scroller_w = (resp.window_size.width - 16.0 - slot_w - host_chrome_reserve).max(120.0);
        let overhead = slot_w + 18.0 + if has_dot { 12.0 } else { 0.0 };
        (scroller_w - overhead).clamp(72.0, 176.0)
    }

    pub(super) fn view_tab_pill_list<'a>(
        &'a self,
        pane_id: PaneId,
        tabs: &'a [crate::workspace::TabEntry],
        active_tab: usize,
        is_focused: bool,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let veil = if is_focused {
            self.chrome_veil()
        } else {
            1.0
        };
        let compact_phone_tabs = is_focused && self.responsive_metrics().uses_bottom_bar();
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
            let save_dot = self.view_tab_save_dot(entry.tab_id, entry.save_state, veil);
            let title_el: Element<'_, Message> = if compact_phone_tabs {
                let max_w = self.phone_tab_title_max_width(save_dot.is_some());
                container(EllipsizedText::new(entry.title.clone(), 13.5, text_col))
                    .max_width(max_w)
                    .into()
            } else {
                text(entry.title.clone())
                    .size(if is_focused { 12.0 } else { 11.5 })
                    .wrapping(text::Wrapping::None)
                    .color(text_col)
                    .into()
            };
            let mut pill_content = row![title_el]
                .spacing(if compact_phone_tabs { 4 } else { 5 })
                .align_y(Alignment::Center);
            if let Some(dot) = save_dot {
                pill_content = pill_content.push(dot);
            }
            let close_btn = container(kit::chrome_icon_button(
                kit::ChromeIconButtonSpec {
                    svg_bytes: icons::CLOSE_SVG,
                    size: 10.5,
                    color: kit::rgba_alpha(p.muted_ink, if is_focused { 0.85 * veil } else { 0.55 }),
                    active: false,
                    padding: if compact_phone_tabs { [2, 2] } else { [2, 3] },
                    on_press: Some(Message::CloseTab(pane_id, idx)),
                },
                p,
            ))
            .id(Id::from(format!("tab-close-{}-{idx}", pane_id.0)));
            pill_content = pill_content.push(close_btn);

            let pill_box = if compact_phone_tabs {
                container(pill_content)
                    .id(Id::from(format!("tab-pill-{}-{idx}", pane_id.0)))
                    .height(Length::Fixed(48.0))
                    .align_y(Alignment::Center)
                    .padding(Padding {
                        top: 0.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 10.0,
                    })
            } else {
                let pad = if is_focused { [4, 9] } else { [2, 6] };
                container(pill_content)
                    .id(Id::from(format!("tab-pill-{}-{idx}", pane_id.0)))
                    .padding(pad)
            };
            let pill = pill_box.style(move |_| {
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
            let fallback_w = self
                .pane_effective_viewport_size(self.workspace.focused_pane)
                .width
                .max(240.0);
            let pane_w = self
                .active_tab_model()
                .map_or(fallback_w, |m| m.last_viewport_width.max(240.0));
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
        let p = self.active_theme().palette();
        let veil = self.chrome_veil();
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

        let resp = self.responsive_metrics();
        let transient_cap = if resp.chrome_tier == ChromeTier::Compact {
            (((resp.window_size.width - 176.0) / 6.8).floor() as usize).clamp(10, 28)
        } else {
            72
        };
        let (transient, is_accent) = if let Some(ref q) = self.input.active_isearch {
            (truncate(&format!("I-search: {q}"), transient_cap), true)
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
                truncate(
                    &format!("Drop '{}' on a tab bar or pane edge", drag.title),
                    transient_cap,
                ),
                true,
            )
        } else if let Some((_, ref target)) = self.hover.link {
            (truncate(target, transient_cap), true)
        } else {
            (truncate(&self.status_toast, transient_cap), false)
        };

        let metrics = match resp.chrome_tier {
            ChromeTier::Full => format!(
                "{percent}%  ·  {words} {word_label}  ·  {paragraphs} {para_label}  ·  {pages} {page_label}  ·  {read_mins} min read  ·  {today} typed today"
            ),
            ChromeTier::Medium => {
                format!("{percent}%  ·  {words} {word_label}  ·  {read_mins} min read")
            }
            ChromeTier::Compact => {
                if !transient.is_empty() && resp.window_size.width < 440.0 {
                    format!("{words}w")
                } else {
                    format!("{words} {word_label}  ·  {percent}%")
                }
            }
        };

        let mut hud = row![
            super::session_timer::view_status_timer_trigger(self, metrics),
            space::horizontal(),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        if !transient.is_empty() {
            hud = hud.push(
                container(
                    text(transient)
                        .size(11.5)
                        .wrapping(text::Wrapping::None)
                        .color(kit::rgba_alpha(
                            if is_accent { p.accent } else { p.muted_ink },
                            veil,
                        )),
                )
                .clip(true),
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

        let inner_r = if resp.uses_bottom_bar() {
            0.0
        } else {
            self.window_inner_radius()
        };
        let hud_pad = if resp.is_compact_width() {
            [0, 10]
        } else {
            [0, 16]
        };
        container(hud)
            .id(Id::new("status-hud"))
            .height(Length::Fixed(30.0))
            .padding(hud_pad)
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

#[derive(Clone, Copy)]
enum SingleTabTitleSlot {
    PhoneTopStrip,
    CompactTopBar,
    WideTopBar,
}

const fn titlebar_icon_pad(resp: crate::responsive::ResponsiveMetrics) -> [u16; 2] {
    if resp.window_size.width < 360.0 {
        [9, 4]
    } else if resp.uses_bottom_bar() || resp.is_compact_center_titlebar() {
        [9, 5]
    } else {
        [6, 7]
    }
}
