//! Tabbed Settings modal (Typography, Writing, Author, Citations, Integrations, Updates) built on
//! `crate::kit` topic sections and grouped preference cards.

use super::{FolioApp, Message, SettingsTab};
use crate::icons;
use crate::kit;
use crate::render_list::FocusDimmingMode;
use crate::settings::AuthorField;
use crate::theme::PaperTheme;
use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::KeymapMode;
use folio_typo::{AlignmentMode, ArticleFont, HeadingAlignment, RasterMode};
use iced::widget::{Id, button, column, container, image, row, scrollable, space, text};
use iced::{Alignment, Element, Length, Padding};
use std::fmt;

/// Wrapper types implementing `Display` cleanly for Folio dropdown controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontChoice(pub ArticleFont);
impl fmt::Display for FontChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeChoice(pub PaperTheme);
impl fmt::Display for ThemeChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StyleChoice(pub CitationStyle);
impl fmt::Display for StyleChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementChoice(pub BibliographyPlacement);
impl fmt::Display for PlacementChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RasterChoice(pub RasterMode);
impl fmt::Display for RasterChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            RasterMode::Grayscale => f.write_str("Grayscale"),
            RasterMode::LcdSubpixel => f.write_str("LCD RGB subpixel"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusDimmingChoice(pub FocusDimmingMode);
impl fmt::Display for FocusDimmingChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            FocusDimmingMode::Off => f.write_str("Off"),
            FocusDimmingMode::Paragraph => f.write_str("Paragraph"),
            FocusDimmingMode::Sentence => f.write_str("Sentence"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeadingAlignmentChoice(pub HeadingAlignment);
impl fmt::Display for HeadingAlignmentChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlignmentChoice(pub AlignmentMode);
impl fmt::Display for AlignmentChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            AlignmentMode::Justified => f.write_str("Justified"),
            AlignmentMode::RaggedRight => f.write_str("Ragged right"),
            AlignmentMode::Centered => f.write_str("Centered"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeymapChoice(pub KeymapMode);
impl fmt::Display for KeymapChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            KeymapMode::Cua => f.write_str("CUA"),
            KeymapMode::Emacs => f.write_str("Emacs"),
            KeymapMode::WordStar => f.write_str("WordStar"),
        }
    }
}

fn responsive_setting_row<'a>(
    label: &'static str,
    control: impl Into<Element<'a, Message>>,
    stack_vertically: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    if stack_vertically {
        kit::labeled_field(label, control, p)
    } else {
        kit::labeled_row(label, control, p)
    }
}

const SETTINGS_NAV_TABS: [(SettingsTab, &str, &[u8], &str); 6] = [
    (
        SettingsTab::Typography,
        "settings-nav-typography",
        icons::TYPE_FACE_SVG,
        "Typography",
    ),
    (
        SettingsTab::Writing,
        "settings-nav-writing",
        icons::PEN_LINE_SVG,
        "Writing",
    ),
    (
        SettingsTab::Author,
        "settings-nav-author",
        icons::USER_SVG,
        "Author",
    ),
    (
        SettingsTab::Citations,
        "settings-nav-citations",
        icons::BOOK_OPEN_SVG,
        "Citations",
    ),
    (
        SettingsTab::Integrations,
        super::SETTINGS_NAV_INTEGRATIONS_ID,
        icons::PLUG_SVG,
        "Integrations",
    ),
    (
        SettingsTab::Updates,
        super::SETTINGS_NAV_UPDATES_ID,
        icons::CIRCLE_ARROW_UP_SVG,
        "Updates",
    ),
];

impl FolioApp {
    /// Returns `true` when Settings content width is narrow enough that label+control rows
    /// should stack vertically instead of placing controls side-by-side.
    pub(super) fn settings_stack_rows(&self) -> bool {
        let resp = self.responsive_metrics();
        let (modal_w, _) = resp.clamp_modal_size(740.0, 636.0);
        let content_w = if resp.settings_compact_nav() {
            modal_w
        } else {
            modal_w - 190.0
        };
        content_w < 480.0
    }

    pub(super) fn view_settings_popover(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let (modal_w, modal_h) = resp.clamp_modal_size(740.0, 636.0);
        let compact_nav = resp.settings_compact_nav();
        let body_pad: [u16; 2] = if resp.is_phone_width() {
            [12, 12]
        } else {
            [16, 20]
        };

        let page_title = match self.chrome.settings_tab {
            SettingsTab::Typography => "Typography",
            SettingsTab::Writing => "Writing",
            SettingsTab::Author => "Author",
            SettingsTab::Citations => "Citations",
            SettingsTab::Integrations => "Integrations",
            SettingsTab::Updates => "Updates",
        };

        let page_body = match self.chrome.settings_tab {
            SettingsTab::Typography => self.view_settings_typography(),
            SettingsTab::Writing => self.view_settings_writing(),
            SettingsTab::Author => self.view_settings_author(),
            SettingsTab::Citations => self.view_settings_citations(),
            SettingsTab::Integrations => self.view_settings_integrations(),
            SettingsTab::Updates => self.view_settings_updates(),
        };

        let body_scroller = scrollable(container(page_body).padding(body_pad).width(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill);

        let build_header = |title: &'static str, title_size: f32, height: f32, pad: Padding| {
            container(
                row![
                    text(title)
                        .size(title_size)
                        .font(kit::ui_font_semibold())
                        .color(kit::rgba(p.ink)),
                    space::horizontal(),
                    kit::with_id(
                        "settings-close",
                        kit::icon_button(icons::CLOSE_SVG, 15.0, false, Message::CloseSettings, p),
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(height))
            .width(Length::Fill)
            .padding(pad)
            .align_y(Alignment::Center)
        };

        let card_content: Element<'_, Message> = if compact_nav {
            let compact_header = build_header("Settings", 14.0, 38.0, Padding::from([0.0, 12.0]));

            column![
                compact_header,
                kit::hairline_h(p.border),
                self.view_settings_compact_nav(),
                kit::hairline_h(p.border),
                body_scroller,
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
        } else {
            let sidebar = self.view_settings_sidebar();
            let content_header = build_header(
                page_title,
                14.5,
                48.0,
                Padding {
                    top: 0.0,
                    right: 14.0,
                    bottom: 0.0,
                    left: 20.0,
                },
            );

            let right_pane = column![content_header, kit::hairline_h(p.border), body_scroller]
                .width(Length::Fill)
                .height(Length::Fill);

            row![sidebar, kit::hairline_v(p.border), right_pane]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        };

        let card = container(card_content)
            .id(Id::new(super::SETTINGS_MODAL_CARD_ID))
            .width(Length::Fixed(modal_w))
            .height(Length::Fixed(modal_h))
            .padding(1)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.22,
            self.motion.modal_appear.value(),
            Message::CloseSettings,
        )
    }

    fn view_settings_compact_nav(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let (modal_w, _) = resp.clamp_modal_size(740.0, 636.0);
        let two_rows = modal_w < 560.0;

        let make_pill = |(tab, id_str, icon_bytes, label): (SettingsTab, &'static str, &'static [u8], &'static str)| -> Element<'_, Message> {
            let active = self.chrome.settings_tab == tab;
            let icon_col = kit::rgba(if active { p.accent } else { p.muted_ink });
            let text_col = kit::rgba(if active { p.accent } else { p.ink });
            let btn = button(
                row![
                    icons::icon_svg(icon_bytes, if two_rows { 12.5 } else { 13.5 }, icon_col),
                    text(label)
                        .size(if two_rows { 11.0 } else { 11.5 })
                        .wrapping(text::Wrapping::None)
                        .color(text_col),
                ]
                .spacing(if two_rows { 4 } else { 5 })
                .align_y(Alignment::Center),
            )
            .width(if two_rows { Length::Fill } else { Length::Shrink })
            .padding(if two_rows { [6, 6] } else { [6, 8] })
            .style(move |_, status| kit::nav_item_style(active, status, p))
            .on_press(Message::SelectSettingsTab(tab));

            container(btn)
                .id(Id::new(id_str))
                .width(if two_rows {
                    Length::FillPortion(1)
                } else {
                    Length::Shrink
                })
                .into()
        };

        let nav_body: Element<'_, Message> = if two_rows {
            let mut row1 = row![].spacing(4).align_y(Alignment::Center);
            for item in &SETTINGS_NAV_TABS[..3] {
                row1 = row1.push(make_pill(*item));
            }
            let mut row2 = row![].spacing(4).align_y(Alignment::Center);
            for item in &SETTINGS_NAV_TABS[3..] {
                row2 = row2.push(make_pill(*item));
            }
            column![row1, row2]
                .spacing(4)
                .padding([6, 8])
                .width(Length::Fill)
                .into()
        } else {
            let mut pills = row![].spacing(4).padding([5, 8]).align_y(Alignment::Center);
            for item in SETTINGS_NAV_TABS {
                pills = pills.push(make_pill(item));
            }
            scrollable(pills)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::hidden(),
                ))
                .width(Length::Fill)
                .into()
        };

        container(nav_body)
            .width(Length::Fill)
            .style(move |_| kit::flat_surface(p.chrome_bg))
            .into()
    }

    fn view_settings_sidebar(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let sidebar_header = container(
            text("Settings")
                .size(14.5)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
        )
        .height(Length::Fixed(48.0))
        .width(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 16.0,
            bottom: 0.0,
            left: 16.0,
        })
        .align_y(Alignment::Center);

        let mut sidebar_nav = column![].spacing(4).padding([10, 10]);
        for (tab, id_str, icon_bytes, label) in SETTINGS_NAV_TABS {
            let active = self.chrome.settings_tab == tab;
            let icon_col = kit::rgba(if active { p.accent } else { p.muted_ink });
            let text_col = kit::rgba(if active { p.accent } else { p.ink });
            let item = container(
                button(
                    row![
                        icons::icon_svg(icon_bytes, 16.0, icon_col),
                        text(label).size(12.5).color(text_col),
                    ]
                    .spacing(9)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([8, 10])
                .style(move |_, status| kit::nav_item_style(active, status, p))
                .on_press(Message::SelectSettingsTab(tab)),
            )
            .id(Id::new(id_str))
            .width(Length::Fill);
            sidebar_nav = sidebar_nav.push(item);
        }

        container(column![
            sidebar_header,
            kit::hairline_h(p.border),
            sidebar_nav
        ])
        .width(Length::Fixed(190.0))
        .height(Length::Fill)
        .style(move |_| {
            kit::rounded_surface(
                p.chrome_bg,
                iced::border::Radius {
                    top_left: 9.0,
                    top_right: 0.0,
                    bottom_right: 0.0,
                    bottom_left: 9.0,
                },
            )
        })
        .into()
    }

    fn view_settings_typography(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();

        let font_section = kit::topic_section("Font", self.view_typography_font_compound(), p);
        let rendering_section = kit::topic_section(
            "Rendering & OpenType",
            self.view_typography_rendering_group(),
            p,
        );
        let page_section = kit::topic_section("Page layout", self.view_typography_page_group(), p);

        column![font_section, rendering_section, page_section]
            .spacing(16)
            .into()
    }

    /// Single coherent compound widget unifying Font family, Font size, and Line height
    /// controls above a live 1:1 typeface specimen preview.
    ///
    /// Placing the control strip at the top keeps the `-` / `+` buttons stationary under
    /// the pointer while the true-size specimen expands downward for larger point sizes.
    fn view_typography_font_compound(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let preview_w = resp.font_preview_width_px() as f32;
        let stack_controls = self.settings_stack_rows();
        let fonts = ArticleFont::all().map(FontChoice);

        let preview_content: Element<'_, Message> =
            if let Some((_, ref handle, logical_h)) = self.media.font_preview_cache {
                image(handle.clone())
                    .width(Length::Fixed(preview_w))
                    .height(Length::Fixed(logical_h as f32))
                    .content_fit(iced::ContentFit::Fill)
                    .into()
            } else {
                container(
                    text("Print Typography preview")
                        .size(13.0)
                        .color(kit::rgba(p.muted_ink)),
                )
                .height(Length::Fixed(kit::FONT_PREVIEW_HEIGHT_PX as f32))
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
            };

        let family_field = kit::labeled_field(
            "Font family",
            kit::dropdown(
                fonts,
                Some(FontChoice(self.typo.article_font)),
                Message::SelectArticleFont,
                p,
            ),
            p,
        );
        let size_field = kit::labeled_field(
            "Font size",
            container(kit::value_stepper(
                format!("{:.0} pt", self.typo.font_size_px),
                Message::StepFontSize(-1.0),
                Message::StepFontSize(1.0),
                p,
            ))
            .height(Length::Fixed(28.0))
            .align_y(Alignment::Center),
            p,
        );
        let lh_field = kit::labeled_field(
            "Line height",
            container(kit::value_stepper(
                format!("{:.2}×", self.typo.line_height_mult),
                Message::StepLineHeight(-0.05),
                Message::StepLineHeight(0.05),
                p,
            ))
            .id(Id::new("settings-line-height-stepper"))
            .height(Length::Fixed(28.0))
            .align_y(Alignment::Center),
            p,
        );

        let controls_inner: Element<'_, Message> = if stack_controls {
            column![
                container(family_field).width(Length::Fill),
                row![
                    container(size_field).width(Length::FillPortion(1)),
                    container(lh_field).width(Length::FillPortion(1)),
                ]
                .spacing(10)
                .align_y(Alignment::Start),
            ]
            .spacing(10)
            .into()
        } else {
            row![
                container(family_field).width(Length::FillPortion(5)),
                container(size_field).width(Length::FillPortion(3)),
                container(lh_field).width(Length::FillPortion(3)),
            ]
            .spacing(12)
            .align_y(Alignment::Start)
            .into()
        };

        let controls_bar = container(controls_inner)
            .padding([10, 12])
            .width(Length::Fill)
            .style(move |_| kit::flat_surface(p.chrome_bg));

        container(column![
            controls_bar,
            kit::hairline_h(p.border),
            container(preview_content).width(Length::Fill).clip(true),
        ])
        .width(Length::Fill)
        .padding(1)
        .clip(true)
        .style(move |_| kit::bordered_card_surface(p))
        .into()
    }

    fn view_typography_rendering_group(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let stacked = self.settings_stack_rows();
        let raster_modes = [
            RasterChoice(RasterMode::Grayscale),
            RasterChoice(RasterMode::LcdSubpixel),
        ];

        let raster_row = responsive_setting_row(
            "Glyph rasterization",
            kit::dropdown(
                raster_modes,
                Some(RasterChoice(self.settings.raster_mode)),
                Message::SetRasterMode,
                p,
            )
            .width(if stacked {
                Length::Fill
            } else {
                Length::Fixed(184.0)
            }),
            stacked,
            p,
        );

        let opentype_row: Element<'_, Message> = column![
            text("OpenType features")
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
            row![
                kit::checkbox_option(
                    self.typo.enable_ligatures,
                    "Ligatures",
                    Message::SetLigatures,
                    p,
                ),
                kit::checkbox_option(
                    self.typo.enable_hyphenation,
                    "Hyphenation",
                    Message::SetHyphenation,
                    p,
                ),
                kit::checkbox_option(
                    self.typo.enable_hanging_punctuation,
                    "Hanging punctuation",
                    Message::SetHangingPunctuation,
                    p,
                ),
            ]
            .spacing(18)
            .align_y(Alignment::Center)
            .wrap()
            .vertical_spacing(6),
        ]
        .spacing(7)
        .into();

        kit::grouped_card(vec![raster_row, opentype_row], p)
    }

    fn view_typography_page_group(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let stacked = self.settings_stack_rows();
        let ctrl_w = if stacked {
            Length::Fill
        } else {
            Length::Fixed(184.0)
        };

        let themes = PaperTheme::all().map(ThemeChoice);
        let theme_control = kit::with_id(
            "settings-theme",
            kit::dropdown(
                themes,
                Some(ThemeChoice(self.settings.theme)),
                Message::SelectTheme,
                p,
            )
            .width(ctrl_w),
        );

        let alignments = [
            AlignmentChoice(AlignmentMode::Justified),
            AlignmentChoice(AlignmentMode::RaggedRight),
        ];
        let alignment_control = kit::with_id(
            "settings-alignment",
            kit::dropdown(
                alignments,
                Some(AlignmentChoice(self.typo.alignment)),
                |AlignmentChoice(mode)| Message::SetAlignment(mode),
                p,
            )
            .width(ctrl_w),
        );

        let heading_alignments = HeadingAlignment::ALL.map(HeadingAlignmentChoice);
        let heading_alignment_control = kit::with_id(
            "settings-heading-alignment",
            kit::dropdown(
                heading_alignments,
                Some(HeadingAlignmentChoice(self.typo.heading_alignment)),
                Message::SetHeadingAlignment,
                p,
            )
            .width(ctrl_w),
        );

        let measure_control = container(kit::value_stepper(
            format!("{:.0} px", self.typo.measure_px),
            Message::StepMeasure(-40.0),
            Message::StepMeasure(40.0),
            p,
        ))
        .id(Id::new("settings-measure-stepper"))
        .width(if stacked {
            Length::Fill
        } else {
            Length::Fixed(140.0)
        });

        kit::grouped_card(
            vec![
                responsive_setting_row("Theme", theme_control, stacked, p),
                responsive_setting_row("Alignment", alignment_control, stacked, p),
                responsive_setting_row("Heading alignment", heading_alignment_control, stacked, p),
                responsive_setting_row("Column width", measure_control, stacked, p),
            ],
            p,
        )
    }

    fn view_settings_writing(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let stacked = self.settings_stack_rows();
        let focus_modes = [
            FocusDimmingChoice(FocusDimmingMode::Off),
            FocusDimmingChoice(FocusDimmingMode::Paragraph),
            FocusDimmingChoice(FocusDimmingMode::Sentence),
        ];

        let focus_group = kit::grouped_card(
            vec![
                responsive_setting_row(
                    "Focus dimming",
                    kit::dropdown(
                        focus_modes,
                        Some(FocusDimmingChoice(self.settings.focus_dimming)),
                        Message::SetFocusDimming,
                        p,
                    )
                    .width(if stacked {
                        Length::Fill
                    } else {
                        Length::Fixed(184.0)
                    }),
                    stacked,
                    p,
                ),
                kit::checkbox_option(
                    self.settings.typewriter_scroll,
                    "Typewriter scroll (keep active line centered)",
                    Message::SetTypewriter,
                    p,
                )
                .into(),
                kit::with_id(
                    "settings-show-status-bar",
                    kit::checkbox_option(
                        self.settings.show_status_bar,
                        "Show bottom status bar (writing metrics)",
                        Message::SetShowStatusBar,
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-hide-status-bar-in-focus",
                    kit::checkbox_option(
                        self.settings.focus_chrome.hide_status_bar_in_focus,
                        "Hide status bar in Focus mode",
                        Message::SetHideStatusBarInFocus,
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-show-page-breaks",
                    kit::checkbox_option(
                        self.settings.canvas_guides.show_page_breaks,
                        "Show soft page breaks",
                        Message::SetShowPageBreaks,
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-show-script-page-breaks",
                    kit::checkbox_option(
                        self.settings.canvas_guides.show_script_page_breaks,
                        "Show screenplay PDF page breaks",
                        Message::SetShowScriptPageBreaks,
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-smart-quotes",
                    kit::checkbox_option(
                        self.settings.writing.smart_quotes,
                        "Smart quotes and dashes (curly quotes, en/em dashes)",
                        Message::SetSmartQuotes,
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-autosave",
                    kit::checkbox_option(
                        self.settings.writing.autosave_enabled,
                        "Autosave backups every second (crash recovery)",
                        Message::SetAutosave,
                        p,
                    ),
                ),
                kit::with_id(
                    super::SETTINGS_REDUCE_MOTION_ID,
                    kit::checkbox_option(
                        self.settings.writing.reduce_motion,
                        "Reduce motion (disable sliding and gliding animations)",
                        Message::SetReduceMotion,
                        p,
                    ),
                ),
            ],
            p,
        );

        column![
            kit::topic_section("Focus", focus_group, p),
            kit::topic_section("Keybindings", self.view_settings_keymap_group(), p),
            kit::topic_section("Spellcheck", self.view_settings_spellcheck_group(), p),
        ]
        .spacing(16)
        .into()
    }

    fn view_settings_keymap_group(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let stacked = self.settings_stack_rows();
        let keymaps = [
            KeymapChoice(KeymapMode::Cua),
            KeymapChoice(KeymapMode::Emacs),
            KeymapChoice(KeymapMode::WordStar),
        ];
        let keymap_description = match self.settings.keymap_mode {
            KeymapMode::Cua => {
                "Standard CUA bindings: Ctrl+C/X/V/Z/Y clipboard and undo, Ctrl+A select all, Ctrl+F find, Ctrl+H replace, and Ctrl+B/I/U/K formatting."
            }
            KeymapMode::Emacs => {
                "Full Emacs bindings: C-x/C-c chords, kill ring C-k/C-w/M-w/C-y/M-y, Alt+% replace, and lossless C-/ undo."
            }
            KeymapMode::WordStar => {
                "Two-handed WordStar grammar: Ctrl owns text motion/selection/verbs (pause 180 ms for perimeter rails), Alt owns app shortcuts, Super stays free for your window manager."
            }
        };
        let mut keymap_col = column![
            responsive_setting_row(
                "Keymap",
                kit::with_id(
                    "settings-keymap",
                    kit::dropdown(
                        keymaps,
                        Some(KeymapChoice(self.settings.keymap_mode)),
                        |KeymapChoice(mode)| Message::SetKeymap(mode),
                        p,
                    )
                    .width(if stacked {
                        Length::Fill
                    } else {
                        Length::Fixed(184.0)
                    }),
                ),
                stacked,
                p,
            ),
            text(keymap_description)
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(6);
        if self.settings.keymap_mode == KeymapMode::WordStar {
            let extended = self.settings.wordstar_ring
                == crate::wordstar_grammar::WordStarRingMode::Extended;
            keymap_col = keymap_col.push(kit::with_id(
                "settings-wordstar-ring",
                kit::checkbox_option(
                    extended,
                    "Extended diamond (words A/F, sentences W/Z, blocks R/C)",
                    |on| {
                        Message::SetWordStarRing(if on {
                            crate::wordstar_grammar::WordStarRingMode::Extended
                        } else {
                            crate::wordstar_grammar::WordStarRingMode::Minimal
                        })
                    },
                    p,
                ),
            ));
        }
        kit::grouped_card(vec![keymap_col.into()], p)
    }

    fn view_settings_spellcheck_group(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let custom_words = self.spelling.personal_dict.words().len();
        let dict_note = if custom_words == 1 {
            "1 custom word saved in dictionary.txt · F7 / Shift+F7 steps issues · Tab accepts inline suggestions".to_owned()
        } else {
            format!(
                "{custom_words} custom words saved in dictionary.txt · F7 / Shift+F7 steps issues · Tab accepts inline suggestions"
            )
        };
        let threshold_label = if self.settings.ghost_min_chars == 1 {
            "1 char".to_owned()
        } else {
            format!("{} chars", self.settings.ghost_min_chars)
        };

        let threshold_stepper = row![
            kit::with_id(
                "settings-ghost-min-dec",
                kit::icon_step_button(icons::MINUS_SVG, Message::StepGhostMinChars(-1), p),
            ),
            text(threshold_label)
                .size(12.0)
                .color(kit::rgba(p.ink))
                .width(Length::Fixed(64.0))
                .align_x(Alignment::Center),
            kit::with_id(
                "settings-ghost-min-inc",
                kit::icon_step_button(icons::PLUS_SVG, Message::StepGhostMinChars(1), p),
            ),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        kit::grouped_card(
            vec![
                column![
                    kit::checkbox_option(
                        self.settings.spellcheck_enabled,
                        "Enable live spellcheck and inline suggestions",
                        Message::SetSpellcheck,
                        p,
                    ),
                    container(text(dict_note).size(11.0).color(kit::rgba(p.muted_ink))).padding(
                        Padding {
                            top: 0.0,
                            right: 0.0,
                            bottom: 0.0,
                            left: 22.0,
                        },
                    ),
                ]
                .spacing(4)
                .into(),
                kit::labeled_row("Inline suggestions after", threshold_stepper, p),
            ],
            p,
        )
    }

    fn view_settings_author<'a>(&'a self) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let stacked = self.settings_stack_rows();
        let profile = &self.settings.author;
        let field_row = |label: &'static str,
                         id_str: &'static str,
                         ph: &'static str,
                         val: &'a str,
                         f: AuthorField| {
            let input = kit::text_field(ph, val, move |s| Message::SetAuthorField(f, s), p)
                .id(Id::new(id_str))
                .width(if stacked {
                    Length::Fill
                } else {
                    Length::Fixed(310.0)
                });
            responsive_setting_row(label, input, stacked, p)
        };

        let body = column![
            text("Your name pre-fills new margin comments (blank comments display as Anonymous). These fields also seed new Document Metadata blocks.")
                .size(11.5)
                .color(kit::rgba(p.muted_ink)),
            kit::grouped_card(
                vec![
                    field_row(
                        "Name",
                        "settings-author-name",
                        "Your full name",
                        &profile.name,
                        AuthorField::Name,
                    ),
                    field_row(
                        "Email",
                        "settings-author-email",
                        "name@example.org",
                        &profile.email,
                        AuthorField::Email,
                    ),
                    field_row(
                        "Affiliation",
                        "settings-author-affiliation",
                        "University, lab, or publication",
                        &profile.affiliation,
                        AuthorField::Affiliation,
                    ),
                    field_row(
                        "ORCID",
                        "settings-author-orcid",
                        "0000-0000-0000-0000",
                        &profile.orcid,
                        AuthorField::Orcid,
                    ),
                    field_row(
                        "Website",
                        "settings-author-website",
                        "https://example.org",
                        &profile.website,
                        AuthorField::Website,
                    ),
                ],
                p,
            ),
        ]
        .spacing(10);

        kit::topic_section("Author profile", body, p)
    }

    fn view_settings_citations(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let stacked = self.settings_stack_rows();
        let ctrl_w = if stacked {
            Length::Fill
        } else {
            Length::Fixed(290.0)
        };
        let styles = CitationStyle::all().map(StyleChoice);

        let style_row = responsive_setting_row(
            "Default style",
            kit::dropdown(
                styles,
                Some(StyleChoice(self.settings.citation_style)),
                Message::SelectDefaultCitationStyle,
                p,
            )
            .width(ctrl_w),
            stacked,
            p,
        );

        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];
        let placement_row = responsive_setting_row(
            "Default placement",
            kit::with_id(
                "settings-default-placement",
                kit::dropdown(
                    placements,
                    Some(PlacementChoice(self.settings.placement)),
                    |PlacementChoice(pl)| Message::SelectDefaultPlacement(pl),
                    p,
                )
                .width(ctrl_w),
            ),
            stacked,
            p,
        );

        let body = column![
            text("New documents and files without a per-document override inherit these defaults. Override the current document in the right Citations panel.")
                .size(11.5)
                .color(kit::rgba(p.muted_ink)),
            kit::grouped_card(vec![style_row, placement_row], p),
        ]
        .spacing(10);

        kit::topic_section("Defaults for new documents", body, p)
    }
}
