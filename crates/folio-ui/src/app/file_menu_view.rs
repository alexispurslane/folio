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
use iced::widget::{column, container, mouse_area, row, space, stack};
use iced::{Alignment, Element, Length, Padding};

/// Stable widget IDs for File menu submenu triggers, inline back button, and submenu rows.
pub const FILE_MENU_BACK_ID: &str = "file-menu-back";
pub const FILE_MENU_RECENT_SUBMENU_ID: &str = "file-menu-recent-submenu";
pub const FILE_MENU_IMPORT_SUBMENU_ID: &str = "file-menu-import-submenu";
pub const FILE_MENU_EXPORT_SUBMENU_ID: &str = "file-menu-export-submenu";
pub const FILE_MENU_CLEAR_RECENT_ID: &str = "file-menu-clear-recent";
pub const FILE_MENU_EXPORT_MD_ID: &str = "file-menu-export-md";
pub const FILE_MENU_IMPORT_FOUNTAIN_ID: &str = "file-menu-import-fountain";
pub const FILE_MENU_RECENT_FIRST_ID: &str = "file-menu-recent-0";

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
        let menu_w = resp.clamp_popover_width(kit::menu_card_width(if inline {
            252.0
        } else {
            236.0
        }));
        let max_menu_h = resp.clamp_popover_height(
            kit::menu_card_max_height(520.0),
            resp.titlebar_height() + 18.0,
        );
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
            let side_offset = |rows_above: usize, hairlines_above: usize| {
                if resp.is_short_height() {
                    0.0
                } else {
                    kit::menu_side_submenu_offset_px(rows_above, hairlines_above)
                }
            };
            match active_sub {
                FileMenuSubmenu::None => primary_card,
                FileMenuSubmenu::Recent => self.view_file_menu_side_submenu(
                    primary_card,
                    self.build_file_menu_recent_items(),
                    (
                        resp.clamp_popover_width(kit::menu_card_width(256.0)),
                        side_offset(2, 0),
                        max_menu_h,
                    ),
                ),
                FileMenuSubmenu::Import => self.view_file_menu_side_submenu(
                    primary_card,
                    self.build_file_menu_import_items(),
                    (
                        resp.clamp_popover_width(kit::menu_card_width(214.0)),
                        side_offset(5, 2),
                        max_menu_h,
                    ),
                ),
                FileMenuSubmenu::Export => self.view_file_menu_side_submenu(
                    primary_card,
                    self.build_file_menu_export_items(),
                    (
                        resp.clamp_popover_width(kit::menu_card_width(214.0)),
                        side_offset(6, 2),
                        max_menu_h,
                    ),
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
            kit::menu_icon_action_row(
                icon_bytes,
                kit::MenuActionRowSpec {
                    id: None,
                    leading: None,
                    label,
                    trailing: if show_shortcuts { shortcut } else { "" },
                    text_color: None,
                    on_press: Some(msg),
                    on_hover: (!inline).then_some(Message::HoverFileMenuSubmenu(FileMenuSubmenu::None)),
                },
                p,
            )
        };
        let file_submenu = |id: &'static str,
                            icon_bytes: &'static [u8],
                            label: &'static str,
                            sub: FileMenuSubmenu|
         -> Element<'_, Message> {
            let active = active_sub == sub;
            kit::menu_icon_submenu_row(
                icon_bytes,
                kit::MenuSubmenuRowSpec {
                    id: Some(id),
                    leading: None,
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
            file_submenu(
                FILE_MENU_RECENT_SUBMENU_ID,
                icons::CLOCK_SVG,
                "Open Recent",
                FileMenuSubmenu::Recent,
            ),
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
            file_submenu(
                FILE_MENU_IMPORT_SUBMENU_ID,
                icons::IMPORT_SVG,
                "Import",
                FileMenuSubmenu::Import,
            ),
            file_submenu(
                FILE_MENU_EXPORT_SUBMENU_ID,
                icons::EXPORT_SVG,
                "Export As",
                FileMenuSubmenu::Export,
            ),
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
        let back_row = kit::menu_back_row(
            Some(FILE_MENU_BACK_ID),
            heading,
            Message::SetFileMenuSubmenu(FileMenuSubmenu::None),
            p,
        );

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
            sub_col = sub_col.push(kit::menu_empty_hint("No recent files yet", p));
        } else {
            for (idx, path) in self.settings.recent_files.iter().enumerate() {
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
                sub_col = sub_col.push(kit::menu_subtitle_row(
                    kit::MenuSubtitleRowSpec {
                        id: (idx == 0).then_some(FILE_MENU_RECENT_FIRST_ID),
                        leading: None,
                        title: truncate(&name, 30),
                        subtitle: parent,
                        note: None,
                        badge: None,
                        selected: false,
                        on_press: Message::OpenRecentFile(path.clone()),
                    },
                    p,
                ));
            }
            sub_col = sub_col.push(kit::hairline_h(p.border)).push(
                kit::menu_icon_action_row(
                    icons::TRASH_SVG,
                    kit::MenuActionRowSpec {
                        id: Some(FILE_MENU_CLEAR_RECENT_ID),
                        leading: None,
                        label: "Clear Recent",
                        trailing: "",
                        text_color: Some(p.muted_ink),
                        on_press: Some(Message::ClearRecentFiles),
                        on_hover: None,
                    },
                    p,
                ),
            );
        }
        sub_col.into()
    }

    fn file_menu_format_row<'a>(
        &'a self,
        id: Option<&'static str>,
        label: &'static str,
        ext: &'static str,
        msg: Message,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        kit::menu_icon_action_row(
            icons::FILE_TEXT_SVG,
            kit::MenuActionRowSpec {
                id,
                leading: None,
                label,
                trailing: ext,
                text_color: None,
                on_press: Some(msg),
                on_hover: None,
            },
            p,
        )
    }

    fn build_file_menu_import_items(&self) -> Element<'_, Message> {
        column![
            self.file_menu_format_row(
                Some(FILE_MENU_IMPORT_FOUNTAIN_ID),
                "Fountain",
                ".fountain",
                Message::ImportFountain,
            ),
            self.file_menu_format_row(None, "Fade In", ".fadein", Message::ImportFadeIn),
            self.file_menu_format_row(None, "Final Draft", ".fdx", Message::ImportFdx),
        ]
        .spacing(2)
        .into()
    }

    fn build_file_menu_export_items(&self) -> Element<'_, Message> {
        let p = self.active_theme().palette();
        column![
            self.file_menu_format_row(
                Some(FILE_MENU_EXPORT_MD_ID),
                "Markdown",
                ".md",
                Message::ExportMarkdown,
            ),
            self.file_menu_format_row(None, "BibTeX", ".bib", Message::ExportBibtex),
            self.file_menu_format_row(None, "CSL-JSON", ".json", Message::ExportCslJson),
            self.file_menu_format_row(
                None,
                "Hayagriva YAML",
                ".yaml",
                Message::ExportHayagrivaYaml,
            ),
            self.file_menu_format_row(None, "HTML Essay", ".html", Message::ExportHtml),
            kit::hairline_h(p.border),
            self.file_menu_format_row(None, "Fountain", ".fountain", Message::ExportFountain),
            self.file_menu_format_row(None, "Final Draft", ".fdx", Message::ExportFdx),
            self.file_menu_format_row(
                None,
                "Screenplay PDF",
                ".pdf",
                Message::ExportScreenplayPdf,
            ),
        ]
        .spacing(2)
        .into()
    }
}
