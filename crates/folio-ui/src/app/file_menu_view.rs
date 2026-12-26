//! Responsive titlebar File dropdown menu and submenus (`Recent`, `Import`, `Export`).
//!
//! Renders side-by-side submenu cards on desktop (`>= 540 px`) and switches to an inline
//! drill-down view inside one clamped scrollable card on narrow widths (`< 540 px`), with
//! vertical scroll clamping on short landscape viewports (`< 520 px`).

use super::inspector_view::LEFT_SIDEBAR_WIDTH;
use super::widgets::truncate;
use super::{FileMenuSubmenu, FolioApp, Message};
use crate::doc_widget::UnclampedPin;
use crate::responsive::SidebarPlacement;
use crate::{icons, kit};
use folio_core::KeymapMode;
use iced::widget::{button, column, container, mouse_area, row, space, stack, text};
use iced::{Alignment, Element, Length, Padding};

impl FolioApp {
    pub(super) fn view_file_menu(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let resp = self.responsive_metrics();
        let inline = resp.inline_menu_submenus();
        let left_docked = resp.left_sidebar_placement == SidebarPlacement::Docked;
        let left_w = if left_docked {
            (LEFT_SIDEBAR_WIDTH * self.motion.left_sidebar.value()).round()
        } else {
            0.0
        };
        let menu_x = if inline {
            8.0
        } else if left_w > 0.5 {
            left_w + 11.0
        } else {
            44.0
        };
        let appear_shift = ((1.0 - self.motion.modal_appear.value()) * 6.0).round();
        let bottom_bar = resp.uses_bottom_bar();
        let menu_y = resp.titlebar_height() + 4.0 + appear_shift;
        let menu_w = if inline {
            resp.clamp_popover_width(252.0)
        } else {
            resp.clamp_popover_width(236.0)
        };
        let max_menu_h = resp.clamp_popover_height(520.0, resp.titlebar_height() + 18.0);
        let active_sub = self.overlay.file_menu_submenu();

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseFileMenu);

        let menu_cluster: Element<'_, Message> = if inline && active_sub != FileMenuSubmenu::None {
            self.view_file_menu_inline_submenu(active_sub, menu_w, max_menu_h)
        } else {
            let primary_col = self.build_file_menu_primary_column(active_sub, inline);
            let primary_card = crate::motion_widgets::touch_opaque(
                container(crate::kinetic_scrollable::kinetic_scrollable(primary_col).height(Length::Shrink))
                    .width(Length::Fixed(menu_w))
                    .max_height(max_menu_h)
                    .padding(6)
                    .style(move |_| kit::elevated_popover_surface(p)),
            );
            match active_sub {
                FileMenuSubmenu::None => primary_card,
                FileMenuSubmenu::Recent => self.view_file_menu_side_submenu(
                    primary_card,
                    self.build_file_menu_recent_items(),
                    (256.0, if resp.is_short_height() { 0.0 } else { 56.0 }, max_menu_h),
                ),
                FileMenuSubmenu::Import => self.view_file_menu_side_submenu(
                    primary_card,
                    self.build_file_menu_import_items(),
                    (214.0, if resp.is_short_height() { 0.0 } else { 158.0 }, max_menu_h),
                ),
                FileMenuSubmenu::Export => self.view_file_menu_side_submenu(
                    primary_card,
                    self.build_file_menu_export_items(),
                    (214.0, if resp.is_short_height() { 0.0 } else { 188.0 }, max_menu_h),
                ),
            }
        };

        let positioned: Element<'_, Message> = if bottom_bar {
            container(menu_cluster)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(iced::alignment::Horizontal::Left)
                .align_y(iced::alignment::Vertical::Bottom)
                .padding(Padding {
                    top: 8.0,
                    right: 8.0,
                    bottom: resp.titlebar_height() + 4.0 + appear_shift,
                    left: menu_x,
                })
                .into()
        } else {
            UnclampedPin::clamped(menu_cluster, menu_x, menu_y, 8.0).into()
        };

        stack![backdrop, positioned].into()
    }

    fn build_file_menu_primary_column(
        &self,
        active_sub: FileMenuSubmenu,
        inline: bool,
    ) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let mode = self.settings.keymap_mode;
        let focused_pane = self.workspace.focused_pane;
        let show_shortcuts = !inline && self.show_desktop_shortcut_hints();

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
                    trailing: if show_shortcuts { shortcut } else { "" },
                    text_color: None,
                    on_press: Some(msg),
                    on_hover: (!inline).then_some(Message::HoverFileMenuSubmenu(FileMenuSubmenu::None)),
                },
                p,
            )
        };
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
                    on_hover: if inline {
                        Message::HoverFileMenuSubmenu(active_sub)
                    } else {
                        Message::HoverFileMenuSubmenu(sub)
                    },
                    on_press: Message::SetFileMenuSubmenu(sub),
                },
                p,
            )
        };

        column![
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
        .spacing(2)
        .into()
    }

    fn view_file_menu_inline_submenu(
        &self,
        sub: FileMenuSubmenu,
        menu_w: f32,
        max_menu_h: f32,
    ) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        let heading = match sub {
            FileMenuSubmenu::None => "File",
            FileMenuSubmenu::Recent => "Open Recent",
            FileMenuSubmenu::Import => "Import",
            FileMenuSubmenu::Export => "Export As",
        };
        let back_row = button(
            row![
                icons::icon_svg(icons::CHEVRON_LEFT_SVG, 14.0, kit::rgba(p.accent)),
                text(heading).size(12.0).color(kit::rgba(p.ink)),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding([7, 10])
        .style(move |_, status| kit::menu_row_style(status, p))
        .on_press(Message::SetFileMenuSubmenu(FileMenuSubmenu::None));

        let items = match sub {
            FileMenuSubmenu::None => column![].into(),
            FileMenuSubmenu::Recent => self.build_file_menu_recent_items(),
            FileMenuSubmenu::Import => self.build_file_menu_import_items(),
            FileMenuSubmenu::Export => self.build_file_menu_export_items(),
        };

        let body = column![back_row, kit::hairline_h(p.border), items].spacing(4);
        crate::motion_widgets::touch_opaque(
            container(crate::kinetic_scrollable::kinetic_scrollable(body).height(Length::Shrink))
                .width(Length::Fixed(menu_w))
                .max_height(max_menu_h)
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        )
    }

    fn view_file_menu_side_submenu<'a>(
        &'a self,
        primary_card: Element<'a, Message>,
        sub_col: Element<'a, Message>,
        geom: (f32, f32, f32),
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let (ideal_w, top_offset, max_menu_h) = geom;
        let sub_max_h = (max_menu_h - top_offset).max(120.0);
        let sub_card = crate::motion_widgets::touch_opaque(
            container(crate::kinetic_scrollable::kinetic_scrollable(sub_col).height(Length::Shrink))
                .width(Length::Fixed(ideal_w))
                .max_height(sub_max_h)
                .padding(6)
                .style(move |_| kit::elevated_popover_surface(p)),
        );
        row![
            primary_card,
            container(sub_card).padding(Padding {
                top: top_offset,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            }),
        ]
        .spacing(6)
        .align_y(Alignment::Start)
        .into()
    }

    fn build_file_menu_recent_items(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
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
        sub_col.into()
    }

    fn file_menu_format_row<'a>(
        &'a self,
        label: &'static str,
        ext: &'static str,
        msg: Message,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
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

    fn build_file_menu_import_items(&self) -> Element<'_, Message> {
        column![
            self.file_menu_format_row("Fountain", ".fountain", Message::ImportFountain),
            self.file_menu_format_row("Fade In", ".fadein", Message::ImportFadeIn),
            self.file_menu_format_row("Final Draft", ".fdx", Message::ImportFdx),
        ]
        .spacing(2)
        .into()
    }

    fn build_file_menu_export_items(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        column![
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
        .spacing(2)
        .into()
    }
}
