//! Spotlight-style Command Palette state, smart panel toggles, action dispatch, and overlay UI.

use super::{ActiveOverlay, FolioApp, LeftDrawer, Message, RightDrawer, SearchPanelMode};
use crate::command_palette::{
    PaletteCommandId, PaletteContext, PaletteHotkey, PaletteMatch, PaletteMessage, PaletteNavKey,
    PanelTarget, command_to_message, command_unavailable_reason, rank_palette_commands,
    record_palette_usage,
};
use crate::{icons, kit};
use folio_cite::LibraryFilter;
use folio_core::{EditorCommand, KeymapMode};
use iced::widget::{
    Id, button, column, container, mouse_area, opaque, row, space, stack, text, text_input,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Task};
use crate::platform::{SystemTime, UNIX_EPOCH};

/// Ephemeral UI microstate while the Spotlight Command Palette overlay is open.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommandPaletteState {
    pub(crate) query: String,
    pub(crate) selected: usize,
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn step_selection(current: usize, count: usize, nav: PaletteNavKey) -> usize {
    match nav {
        PaletteNavKey::Up => {
            if current == 0 {
                count - 1
            } else {
                current - 1
            }
        }
        PaletteNavKey::Down => (current + 1) % count,
        PaletteNavKey::Cancel => 0,
    }
}

fn step_grid_nav(selected: usize, count: usize, nav: PaletteNavKey) -> usize {
    let dy = match nav {
        PaletteNavKey::Up => -1,
        PaletteNavKey::Down => 1,
        PaletteNavKey::Cancel => return 0,
    };
    crate::block_picker::step_picker_grid(selected, count, 0, dy)
}

impl FolioApp {
    pub(super) fn palette_now_secs(&self) -> u64 {
        self.test_hooks.palette_clock_override.unwrap_or_else(unix_now_secs)
    }

    pub(super) fn palette_context(&self) -> PaletteContext {
        let focused_pane = self.workspace.focused_pane;
        let (active_tab_idx, focused_pane_tab_count) = self
            .workspace
            .focused_leaf()
            .map_or((0, 0), |(_, tabs, active)| (active, tabs.len()));
        let (active_block, has_selection, undo_depth, redo_depth, kill_ring_len, meta_count) = self
            .active_tab_model()
            .map(|tab| {
                let (undo_d, redo_d, meta_c) = tab.doc.read(|doc| {
                    (
                        doc.undo_depth(),
                        doc.redo_depth(),
                        usize::from(doc.has_metadata_block()),
                    )
                });
                (
                    tab.session.cursor.block,
                    tab.session.selection().is_some(),
                    undo_d,
                    redo_d,
                    tab.session.kill_ring.len(),
                    meta_c,
                )
            })
            .unwrap_or((0, false, 0, 0, 0, 0));

        PaletteContext {
            focused_pane,
            active_tab_idx,
            active_block,
            keymap_mode: self.settings.keymap_mode,
            pane_count: self.workspace.pane_count(),
            focused_pane_tab_count,
            undo_depth,
            redo_depth,
            kill_ring_len,
            recent_files_len: self.settings.recent_files.len(),
            metadata_block_count: meta_count,
            has_selection,
            show_status_bar: self.settings.show_status_bar,
            spellcheck_enabled: self.settings.spellcheck_enabled,
            atproto_publish: if self.is_publish_available() {
                crate::command_palette::PublishAvailability::Available
            } else {
                crate::command_palette::PublishAvailability::Unavailable
            },
        }
    }

    pub(super) fn update_command_palette(&mut self, msg: PaletteMessage) -> Task<Message> {
        match msg {
            PaletteMessage::Open => self.open_command_palette(),
            PaletteMessage::Close => self.close_command_palette(),
            PaletteMessage::Hotkey(hotkey) => self.handle_palette_hotkey(hotkey),
            PaletteMessage::QueryChanged(query) => {
                if let Some(palette) = self.overlay.as_command_palette_mut() {
                    palette.query = query;
                    palette.selected = 0;
                }
                Task::none()
            }
            PaletteMessage::Nav(nav) => self.handle_palette_nav(nav),
            PaletteMessage::Submit => self.submit_selected_palette_command(),
            PaletteMessage::Execute(id) => self.execute_palette_command(id),
            PaletteMessage::TogglePanel(target) => self.handle_palette_panel_toggle(target),
            PaletteMessage::RunEditorCommand(cmd) => self.run_palette_editor_command(cmd),
            PaletteMessage::SelectCurrentBlock => self.select_active_block(),
        }
    }

    fn open_command_palette(&mut self) -> Task<Message> {
        self.open_overlay(ActiveOverlay::CommandPalette(CommandPaletteState::default()));
        self.focus_chrome_input("command-palette-input")
    }

    fn close_command_palette(&mut self) -> Task<Message> {
        self.overlay.close_command_palette();
        self.focus_editor()
    }

    fn handle_palette_hotkey(&mut self, hotkey: PaletteHotkey) -> Task<Message> {
        let matches_mode = matches!(
            (hotkey, self.settings.keymap_mode),
            (PaletteHotkey::CtrlShiftP, KeymapMode::Cua)
                | (PaletteHotkey::AltX, KeymapMode::Emacs | KeymapMode::WordStar)
        );
        if !matches_mode {
            return Task::none();
        }
        if self.overlay.is_command_palette() {
            self.close_command_palette()
        } else {
            self.open_command_palette()
        }
    }

    fn handle_palette_nav(&mut self, nav: PaletteNavKey) -> Task<Message> {
        let Some(palette) = self.overlay.as_command_palette() else {
            return self.handle_block_picker_nav(nav);
        };
        if nav == PaletteNavKey::Cancel {
            return self.close_command_palette();
        }
        let ctx = self.palette_context();
        let count = rank_palette_commands(
            &palette.query,
            &ctx,
            &self.settings.command_palette_usage,
            self.palette_now_secs(),
        )
        .len();
        if count == 0 {
            return Task::none();
        }
        if let Some(palette) = self.overlay.as_command_palette_mut() {
            debug_assert!(palette.selected < count);
            palette.selected = step_selection(palette.selected, count, nav);
        }
        Task::none()
    }

    fn handle_block_picker_nav(&mut self, nav: PaletteNavKey) -> Task<Message> {
        if nav == PaletteNavKey::Cancel {
            return self.dismiss_top_overlay();
        }
        if matches!(self.overlay, ActiveOverlay::UnicodePicker(_)) {
            let dy = match nav {
                PaletteNavKey::Up => -1,
                PaletteNavKey::Down => 1,
                PaletteNavKey::Cancel => 0,
            };
            return self.update_unicode_picker(
                crate::unicode_picker::UnicodePickerAction::Step { dx: 0, dy },
            );
        }
        let Some((pane_id, is_insert, query_empty)) = (match &self.overlay {
            ActiveOverlay::InsertPicker(p) => {
                Some((p.pane_id, p.is_insert(), p.query.trim().is_empty()))
            }
            ActiveOverlay::BlockMenu(m) => Some((m.pane_id, false, m.query.trim().is_empty())),
            _ => None,
        }) else {
            return Task::none();
        };
        let count = if query_empty {
            let candidates = self.active_block_picker_candidates(pane_id, is_insert);
            crate::block_picker::build_default_picker_grid(&candidates).len()
        } else {
            self.block_picker_ranked_cache.len()
        };
        if count == 0 {
            return Task::none();
        }
        let step = |cur: usize| {
            if query_empty {
                step_grid_nav(cur, count, nav)
            } else {
                step_selection(cur.min(count - 1), count, nav)
            }
        };
        match &mut self.overlay {
            ActiveOverlay::InsertPicker(picker) => picker.selected = step(picker.selected),
            ActiveOverlay::BlockMenu(menu) => menu.selected = step(menu.selected),
            _ => {}
        }
        Task::none()
    }

    fn submit_selected_palette_command(&mut self) -> Task<Message> {
        let Some(palette) = self.overlay.as_command_palette() else {
            return Task::none();
        };
        let ctx = self.palette_context();
        let matches = rank_palette_commands(
            &palette.query,
            &ctx,
            &self.settings.command_palette_usage,
            self.palette_now_secs(),
        );
        let selected_idx = palette.selected.min(matches.len().saturating_sub(1));
        let Some(hit) = matches.get(selected_idx).copied() else {
            return Task::none();
        };
        if hit.unavailable_reason.is_some() {
            return Task::none();
        }
        self.execute_palette_command(hit.spec.id)
    }

    fn execute_palette_command(&mut self, id: PaletteCommandId) -> Task<Message> {
        let ctx = self.palette_context();
        if command_unavailable_reason(id, &ctx).is_some() {
            return Task::none();
        }
        self.overlay.close_command_palette();
        let now = self.palette_now_secs();
        record_palette_usage(&mut self.settings.command_palette_usage, id, now);
        self.persist_settings();
        let msg = command_to_message(id, &ctx);
        self.dispatch_update(msg)
    }

    fn handle_palette_panel_toggle(&mut self, target: PanelTarget) -> Task<Message> {
        match target {
            PanelTarget::Outline => self.toggle_left_drawer_target(LeftDrawer::Outline),
            PanelTarget::Spelling => self.toggle_left_drawer_target(LeftDrawer::Spelling),
            PanelTarget::Search => self.toggle_search_drawer_mode(SearchPanelMode::Find),
            PanelTarget::Replace => self.toggle_search_drawer_mode(SearchPanelMode::Replace),
            PanelTarget::Citations => {
                self.toggle_right_drawer_target(RightDrawer::DocumentCitations)
            }
            PanelTarget::Library => self.toggle_library_filter_target(LibraryFilter::All),
            PanelTarget::Bookmarks => self.toggle_library_filter_target(LibraryFilter::Bookmarks),
            PanelTarget::History => self.toggle_library_filter_target(LibraryFilter::History),
            PanelTarget::Entities => self.toggle_entities_inspector_from_palette(),
        }
    }

    fn toggle_left_drawer_target(&mut self, drawer: LeftDrawer) -> Task<Message> {
        if self.settings.panels.outline_open && self.settings.left_drawer_tab == drawer {
            return self.dispatch_update(Message::ToggleOutline);
        }
        self.dispatch_update(Message::SelectLeftDrawer(drawer))
    }

    fn toggle_search_drawer_mode(&mut self, mode: SearchPanelMode) -> Task<Message> {
        if self.settings.panels.outline_open
            && self.settings.left_drawer_tab == LeftDrawer::Search
            && self.search.mode == mode
        {
            return self.dispatch_update(Message::ToggleOutline);
        }
        self.dispatch_update(Message::OpenSearchPanel {
            replace: mode == SearchPanelMode::Replace,
        })
    }

    fn toggle_right_drawer_target(&mut self, drawer: RightDrawer) -> Task<Message> {
        if self.settings.panels.right_panel_open && self.settings.right_drawer_tab == drawer {
            return self.dispatch_update(Message::ToggleRightPanel);
        }
        self.dispatch_update(Message::SelectRightDrawer(drawer))
    }

    fn toggle_library_filter_target(&mut self, filter: LibraryFilter) -> Task<Message> {
        if self.settings.panels.right_panel_open
            && self.settings.right_drawer_tab == RightDrawer::AllBookmarks
            && self.citations_ui.library_filter == filter
        {
            return self.dispatch_update(Message::ToggleRightPanel);
        }
        let open_task = self.dispatch_update(Message::SelectRightDrawer(RightDrawer::AllBookmarks));
        let filter_task = self.dispatch_update(Message::SetLibraryFilter(filter));
        let focus_task = self.focus_chrome_input("bookmarks-search");
        Task::batch([open_task, filter_task, focus_task])
    }

    fn run_palette_editor_command(&mut self, cmd: EditorCommand) -> Task<Message> {
        let task = self.run_context_command(cmd, true);
        if matches!(
            cmd,
            EditorCommand::ISearchForward | EditorCommand::ISearchBackward
        ) {
            self.input.active_isearch = self
                .active_tab_model()
                .and_then(|tab| tab.session.isearch.as_ref().map(|s| s.query.clone()));
        }
        Task::batch([task, self.focus_editor()])
    }

    fn select_active_block(&mut self) -> Task<Message> {
        if let Some(tab) = self.active_tab_model_mut() {
            let b = tab.session.cursor.block;
            tab.selected_blocks.clear();
            tab.selected_blocks.insert(b);
            tab.session.clear_selection();
        }
        self.focus_editor()
    }

    pub(super) fn view_command_palette<'a>(
        &'a self,
        palette: &'a CommandPaletteState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let phone = resp.is_phone_width();
        let ctx = self.palette_context();
        let matches = rank_palette_commands(
            &palette.query,
            &ctx,
            &self.settings.command_palette_usage,
            self.palette_now_secs(),
        );
        let selected_idx = palette.selected.min(matches.len().saturating_sub(1));

        let shortcut_badge = match self.settings.keymap_mode {
            KeymapMode::Cua => "Ctrl+Shift+P",
            KeymapMode::Emacs => "M-x",
            KeymapMode::WordStar => "Alt+Shift+P",
        };
        let search_input = text_input("Type a command…", &palette.query)
            .id(Id::new("command-palette-input"))
            .size(14.5)
            .padding([10, 4])
            .width(Length::Fill)
            .style(move |_, _| text_input::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border::default(),
                icon: kit::rgba(p.muted_ink),
                placeholder: kit::rgba(p.muted_ink),
                value: kit::rgba(p.ink),
                selection: kit::rgba(p.selection),
            })
            .on_input(|q| Message::Palette(PaletteMessage::QueryChanged(q)))
            .on_submit(Message::Palette(PaletteMessage::Submit));

        let mut header = row![
            icons::icon_svg(icons::SEARCH_SVG, 16.0, kit::rgba(p.muted_ink)),
            search_input,
        ]
        .spacing(10)
        .padding(Padding {
            top: 4.0,
            right: 12.0,
            bottom: 4.0,
            left: 14.0,
        })
        .align_y(Alignment::Center);
        if !phone {
            header = header.push(view_shortcut_pill(shortcut_badge, p, false));
        }

        let mut list = column![].spacing(2).padding([6, 6]);
        if matches.is_empty() {
            list = list.push(
                container(
                    text("No matching commands")
                        .size(12.5)
                        .color(kit::rgba(p.muted_ink)),
                )
                .padding([14, 12]),
            );
        } else {
            for (idx, hit) in matches.iter().enumerate() {
                list = list.push(self.view_palette_row(idx, idx == selected_idx, *hit, !phone));
            }
        }

        let appear = self.motion.modal_appear.value();
        let top_base = if resp.is_short_height() {
            10.0
        } else if phone {
            24.0
        } else {
            76.0
        };
        let side_pad = if resp.is_compact_width() { 8.0 } else { 24.0 };
        let bottom_pad = if resp.is_short_height() { 8.0 } else { 24.0 };
        let top_pad = (top_base - ((1.0 - appear) * 8.0).round()).max(8.0);
        let max_list_h = (resp.window_size.height - top_pad - bottom_pad - 60.0).clamp(80.0, 420.0);
        let card_w = resp.clamp_popover_width(540.0);

        let scrolled_list = container(iced::widget::scrollable(list).height(Length::Shrink))
            .width(Length::Fill)
            .max_height(max_list_h);
        let card = opaque(
            container(column![header, kit::faint_seam_h(p), scrolled_list])
                .id(Id::new("command-palette-modal"))
                .width(Length::Fixed(card_w))
                .style(move |_| kit::elevated_popover_surface(p)),
        );

        let backdrop_alpha = (if kit::is_dark_palette(p) { 0.32 } else { 0.14 }) * appear;
        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(Background::Color(Color::from_rgba(
                        0.0,
                        0.0,
                        0.0,
                        backdrop_alpha,
                    ))),
                    border: Border {
                        radius: self.window_outer_radius().into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                }),
        )
        .on_press(Message::Palette(PaletteMessage::Close));

        let positioned = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(Padding {
                top: top_pad,
                right: side_pad,
                bottom: bottom_pad,
                left: side_pad,
            })
            .align_x(iced::alignment::Horizontal::Center)
            .align_y(iced::alignment::Vertical::Top);

        stack![backdrop, positioned].into()
    }

    fn view_palette_row<'a>(
        &'a self,
        idx: usize,
        is_selected: bool,
        hit: PaletteMatch,
        show_shortcut: bool,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let dimmed = hit.unavailable_reason.is_some();
        let title_color = if dimmed { p.dimmed_ink } else { p.ink };

        let mut top = row![
            text(hit.spec.label)
                .size(13.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(title_color)),
            space::horizontal(),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        if show_shortcut
            && let Some(shortcut) = hit.spec.shortcut_for(self.settings.keymap_mode)
        {
            top = top.push(view_shortcut_pill(shortcut, p, dimmed));
        }

        let subtitle: Option<String> = match (hit.spec.ui_path, hit.unavailable_reason) {
            (Some(path), Some(reason)) => Some(format!("{path}  ·  {reason}")),
            (Some(path), None) => Some(path.to_owned()),
            (None, Some(reason)) => Some(reason.to_owned()),
            (None, None) => None,
        };

        let mut content = column![top].spacing(2);
        if let Some(sub) = subtitle {
            content = content.push(text(sub).size(10.5).color(kit::rgba(p.muted_ink)));
        }

        let mut row_btn =
            button(content)
                .width(Length::Fill)
                .padding([7, 10])
                .style(move |_, status| {
                    if dimmed {
                        kit::ghost_button_style(p.dimmed_ink)
                    } else {
                        kit::nav_item_style(is_selected, status, p)
                    }
                });

        if !dimmed {
            row_btn = row_btn.on_press(Message::Palette(PaletteMessage::Execute(hit.spec.id)));
        }

        container(row_btn)
            .id(Id::from(format!("palette-row-{idx}")))
            .width(Length::Fill)
            .into()
    }
}

fn view_shortcut_pill<'a>(
    label: &'a str,
    p: crate::theme::ThemePalette,
    dimmed: bool,
) -> Element<'a, Message> {
    let fg = if dimmed { p.dimmed_ink } else { p.muted_ink };
    container(
        text(label)
            .size(10.5)
            .wrapping(text::Wrapping::None)
            .color(kit::rgba(fg)),
    )
    .padding([2, 6])
    .style(move |_| container::Style {
        background: Some(Background::Color(kit::rgba(p.code_bg))),
        border: Border {
            color: kit::rgba_alpha(p.border, 0.85),
            width: 1.0,
            radius: 4.0.into(),
        },
        ..container::Style::default()
    })
    .into()
}
