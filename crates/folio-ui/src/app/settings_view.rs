//! Tabbed Settings modal (Typography, Writing, Author, Citations, Integrations) built on
//! `crate::kit` topic sections and grouped preference cards.

use super::integrations_ops::{
    ATPROTO_2FA_INPUT_ID, ATPROTO_HANDLE_INPUT_ID, ATPROTO_LEGACY_SUBMIT_ID,
    ATPROTO_OAUTH_START_ID, ATPROTO_PASSWORD_INPUT_ID, ATPROTO_SIGNIN_CANCEL_ID,
    ATPROTO_TOGGLE_LEGACY_MODE_ID, AtprotoSignInMode, IntegrationsAction,
    SETTINGS_ATPROTO_CHECKBOX_ID, SETTINGS_ATPROTO_DISCONNECT_ID, SETTINGS_ATPROTO_SIGNIN_ID,
    SETTINGS_FIREFOX_DISCONNECT_ID, SETTINGS_FIREFOX_SIGNIN_ID, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
    SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
};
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
use iced::{Alignment, Element, Font, Length, Padding};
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
            KeymapMode::Cua => f.write_str("Hybrid CUA"),
            KeymapMode::Emacs => f.write_str("Emacs"),
        }
    }
}

impl FolioApp {
    pub(super) fn view_settings_popover(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let sidebar = self.view_settings_sidebar();

        let page_title = match self.chrome.settings_tab {
            SettingsTab::Typography => "Typography",
            SettingsTab::Writing => "Writing",
            SettingsTab::Author => "Author",
            SettingsTab::Citations => "Citations",
            SettingsTab::Integrations => "Integrations",
        };

        let content_header = container(
            row![
                text(page_title)
                    .size(14.5)
                    .font(Font {
                        weight: iced::font::Weight::Semibold,
                        ..Font::DEFAULT
                    })
                    .color(kit::rgba(p.ink)),
                space::horizontal(),
                kit::with_id(
                    "settings-close",
                    kit::icon_button(icons::CLOSE_SVG, 15.0, false, Message::CloseSettings, p),
                ),
            ]
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(48.0))
        .width(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 14.0,
            bottom: 0.0,
            left: 20.0,
        })
        .align_y(Alignment::Center);

        let page_body = match self.chrome.settings_tab {
            SettingsTab::Typography => self.view_settings_typography(),
            SettingsTab::Writing => self.view_settings_writing(),
            SettingsTab::Author => self.view_settings_author(),
            SettingsTab::Citations => self.view_settings_citations(),
            SettingsTab::Integrations => self.view_settings_integrations(),
        };

        let right_pane = column![
            content_header,
            kit::hairline_h(p.border),
            scrollable(container(page_body).padding([16, 20]).width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        let card = container(
            row![sidebar, kit::hairline_v(p.border), right_pane]
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fixed(740.0))
        .height(Length::Fixed(636.0))
        .padding(1)
        .style(move |_| kit::elevated_popover_surface(p));

        kit::modal_dialog(
            card,
            self.window_outer_radius(),
            0.22,
            Message::CloseSettings,
        )
    }

    fn view_settings_sidebar(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let nav_item = |tab: SettingsTab,
                        id_str: &'static str,
                        icon_bytes: &'static [u8],
                        label: &'static str| {
            let active = self.chrome.settings_tab == tab;
            let icon_col = kit::rgba(if active { p.accent } else { p.muted_ink });
            let text_col = kit::rgba(if active { p.accent } else { p.ink });
            container(
                button(
                    row![
                        icons::icon_svg(icon_bytes, 15.0, icon_col),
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
            .width(Length::Fill)
        };

        let sidebar_header = container(
            text("Settings")
                .size(14.5)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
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

        let sidebar_nav = column![
            nav_item(
                SettingsTab::Typography,
                "settings-nav-typography",
                icons::TYPE_FACE_SVG,
                "Typography",
            ),
            nav_item(
                SettingsTab::Writing,
                "settings-nav-writing",
                icons::PEN_LINE_SVG,
                "Writing",
            ),
            nav_item(
                SettingsTab::Author,
                "settings-nav-author",
                icons::USER_SVG,
                "Author",
            ),
            nav_item(
                SettingsTab::Citations,
                "settings-nav-citations",
                icons::BOOK_OPEN_SVG,
                "Citations",
            ),
            nav_item(
                SettingsTab::Integrations,
                super::SETTINGS_NAV_INTEGRATIONS_ID,
                icons::PLUG_SVG,
                "Integrations",
            ),
        ]
        .spacing(4)
        .padding([10, 10]);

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
        let fonts = ArticleFont::all().map(FontChoice);

        let preview_content: Element<'_, Message> =
            if let Some((_, ref handle, logical_h)) = self.media.font_preview_cache {
                image(handle.clone())
                    .width(Length::Fixed(505.0))
                    .height(Length::Fixed(logical_h as f32))
                    .content_fit(iced::ContentFit::Fill)
                    .into()
            } else {
                container(
                    text("Print Typography preview")
                        .size(13.0)
                        .color(kit::rgba(p.muted_ink)),
                )
                .height(Length::Fixed(136.0))
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
            };

        let controls_bar = container(
            row![
                container(kit::labeled_field(
                    "Font family",
                    kit::dropdown(
                        fonts,
                        Some(FontChoice(self.typo.article_font)),
                        Message::SelectArticleFont,
                        p,
                    ),
                    p,
                ))
                .width(Length::FillPortion(5)),
                container(kit::labeled_field(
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
                ))
                .width(Length::FillPortion(3)),
                container(kit::labeled_field(
                    "Line height",
                    container(kit::value_stepper(
                        format!("{:.2}×", self.typo.line_height_mult),
                        Message::StepLineHeight(-0.05),
                        Message::StepLineHeight(0.05),
                        p,
                    ))
                    .height(Length::Fixed(28.0))
                    .align_y(Alignment::Center),
                    p,
                ))
                .width(Length::FillPortion(3)),
            ]
            .spacing(12)
            .align_y(Alignment::Start),
        )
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
        let raster_modes = [
            RasterChoice(RasterMode::Grayscale),
            RasterChoice(RasterMode::LcdSubpixel),
        ];

        let raster_row = kit::labeled_row(
            "Glyph rasterization",
            kit::dropdown(
                raster_modes,
                Some(RasterChoice(self.settings.raster_mode)),
                Message::SetRasterMode,
                p,
            )
            .width(Length::Fixed(184.0)),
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
            .align_y(Alignment::Center),
        ]
        .spacing(7)
        .into();

        kit::grouped_card(vec![raster_row, opentype_row], p)
    }

    fn view_typography_page_group(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();

        let themes = PaperTheme::all().map(ThemeChoice);
        let theme_control = kit::with_id(
            "settings-theme",
            kit::dropdown(
                themes,
                Some(ThemeChoice(self.settings.theme)),
                Message::SelectTheme,
                p,
            )
            .width(Length::Fixed(184.0)),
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
            .width(Length::Fixed(184.0)),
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
            .width(Length::Fixed(184.0)),
        );

        let measure_control = container(kit::value_stepper(
            format!("{:.0} px", self.typo.measure_px),
            Message::StepMeasure(-40.0),
            Message::StepMeasure(40.0),
            p,
        ))
        .width(Length::Fixed(140.0));

        kit::grouped_card(
            vec![
                kit::labeled_row("Theme", theme_control, p),
                kit::labeled_row("Alignment", alignment_control, p),
                kit::labeled_row("Heading alignment", heading_alignment_control, p),
                kit::labeled_row("Column width", measure_control, p),
            ],
            p,
        )
    }

    fn view_settings_writing(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let focus_modes = [
            FocusDimmingChoice(FocusDimmingMode::Off),
            FocusDimmingChoice(FocusDimmingMode::Paragraph),
            FocusDimmingChoice(FocusDimmingMode::Sentence),
        ];

        let focus_group = kit::grouped_card(
            vec![
                kit::labeled_row(
                    "Focus dimming",
                    kit::dropdown(
                        focus_modes,
                        Some(FocusDimmingChoice(self.settings.focus_dimming)),
                        Message::SetFocusDimming,
                        p,
                    )
                    .width(Length::Fixed(184.0)),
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
            ],
            p,
        );

        let keymaps = [
            KeymapChoice(KeymapMode::Cua),
            KeymapChoice(KeymapMode::Emacs),
        ];
        let keymap_description = match self.settings.keymap_mode {
            KeymapMode::Cua => {
                "Ctrl+C/X/V/Z/Y clipboard and undo, Ctrl+Shift+A select all, Ctrl+Shift+F find, Ctrl+H replace, plus Emacs Ctrl+A/E/F/B/P/N/K/D."
            }
            KeymapMode::Emacs => {
                "Full Emacs bindings: C-x/C-c chords, kill ring C-k/C-w/M-w/C-y/M-y, Alt+% replace, and lossless C-/ undo."
            }
        };
        let keymap_group = kit::grouped_card(
            vec![
                column![
                    kit::labeled_row(
                        "Keymap",
                        kit::with_id(
                            "settings-keymap",
                            kit::dropdown(
                                keymaps,
                                Some(KeymapChoice(self.settings.keymap_mode)),
                                |KeymapChoice(mode)| Message::SetKeymap(mode),
                                p,
                            )
                            .width(Length::Fixed(184.0)),
                        ),
                        p,
                    ),
                    text(keymap_description)
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(6)
                .into(),
            ],
            p,
        );

        column![
            kit::topic_section("Focus", focus_group, p),
            kit::topic_section("Keybindings", keymap_group, p),
            kit::topic_section("Spellcheck", self.view_settings_spellcheck_group(), p),
        ]
        .spacing(16)
        .into()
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
        let profile = &self.settings.author;
        let field_row = |label: &'static str,
                         id_str: &'static str,
                         ph: &'static str,
                         val: &'a str,
                         f: AuthorField| {
            let input = kit::text_field(ph, val, move |s| Message::SetAuthorField(f, s), p)
                .id(Id::new(id_str))
                .width(Length::Fixed(310.0));
            kit::labeled_row(label, input, p)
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
        let styles = CitationStyle::all().map(StyleChoice);

        let style_row = kit::labeled_row(
            "Default style",
            kit::dropdown(
                styles,
                Some(StyleChoice(self.settings.citation_style)),
                Message::SelectDefaultCitationStyle,
                p,
            )
            .width(Length::Fixed(290.0)),
            p,
        );

        let placements = [
            PlacementChoice(BibliographyPlacement::Bibliography),
            PlacementChoice(BibliographyPlacement::Footnote),
        ];
        let placement_row = kit::labeled_row(
            "Default placement",
            kit::with_id(
                "settings-default-placement",
                kit::dropdown(
                    placements,
                    Some(PlacementChoice(self.settings.placement)),
                    |PlacementChoice(pl)| Message::SelectDefaultPlacement(pl),
                    p,
                )
                .width(Length::Fixed(290.0)),
            ),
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

    fn view_settings_integrations(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let local_row = self.view_settings_local_firefox_row(p);
        let fx_sync_row = self.view_settings_firefox_sync_row(p);
        let atproto_row = self.view_settings_atproto_row(p);

        kit::topic_section(
            "Connected services",
            kit::grouped_card(vec![local_row, fx_sync_row, atproto_row], p),
            p,
        )
    }

    fn view_settings_local_firefox_row(
        &self,
        p: crate::theme::ThemePalette,
    ) -> Element<'_, Message> {
        let snap = self.citations_ui.search_index.load();
        let bm_count = snap.bookmarks_count();
        let hist_count = snap.history_count();
        let toggle = kit::with_id(
            SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
            kit::checkbox_option(
                self.settings.integrations.local_firefox_archive_enabled,
                "Local Firefox / Zen browser archive",
                |v| Message::Integrations(IntegrationsAction::SetLocalFirefoxArchiveEnabled(v)),
                p,
            ),
        );
        column![
            toggle,
            text(format!(
                "Watch local browser profiles for citations ({bm_count} bookmarks · {hist_count} history entries)."
            ))
            .size(11.0)
            .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(4)
        .into()
    }

    fn view_settings_firefox_sync_row(
        &self,
        p: crate::theme::ThemePalette,
    ) -> Element<'_, Message> {
        if let Some(ref creds) = self.citations_ui.cloud_sync.creds {
            let acct = creds
                .email
                .as_deref()
                .unwrap_or("Mozilla Account connected");
            let enabled = self.settings.integrations.firefox_sync_enabled;
            let toggle = kit::with_id(
                SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
                kit::checkbox_option(
                    enabled,
                    "Firefox Sync",
                    |v| Message::Integrations(IntegrationsAction::SetFirefoxSyncEnabled(v)),
                    p,
                ),
            );
            let mut actions = row![].spacing(6).align_y(Alignment::Center);
            if enabled {
                let sync_label = if self.citations_ui.cloud_sync.in_flight {
                    "Syncing…"
                } else {
                    "Sync Now"
                };
                actions = actions.push(kit::secondary_button(
                    sync_label,
                    Message::TriggerCloudSync,
                    p,
                ));
            }
            actions = actions.push(kit::with_id(
                SETTINGS_FIREFOX_DISCONNECT_ID,
                kit::subtle_button("Disconnect", Message::DisconnectFirefoxSync, p),
            ));
            return row![
                column![
                    toggle,
                    text(acct).size(11.0).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill),
                actions,
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into();
        }

        if self.citations_ui.cloud_sync.pending_fxa.is_some() {
            return column![
                text("Firefox Sync").size(12.5).color(kit::rgba(p.ink)),
                text("Sign in via your browser, then paste the redirect URL or code:")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
                row![
                    kit::text_field(
                        "https://accounts.firefox.com/oauth/success/...?code=...",
                        &self.citations_ui.cloud_sync.fxa_redirect_input,
                        Message::FxaRedirectInputChanged,
                        p,
                    )
                    .id(Id::new("fxa-redirect-input"))
                    .on_submit(Message::CompleteFirefoxSyncSignIn),
                    kit::primary_button("Connect", Message::CompleteFirefoxSyncSignIn, p),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
                row![
                    kit::secondary_button("Copy Sign-In URL", Message::CopyFirefoxAuthUrl, p),
                    kit::subtle_button("Cancel", Message::CancelFirefoxSyncSignIn, p),
                ]
                .spacing(6),
            ]
            .spacing(8)
            .into();
        }

        row![
            column![
                text("Firefox Sync").size(12.5).color(kit::rgba(p.ink)),
                text("Sync Firefox bookmarks and browsing history into Folio's citation Library.")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill),
            kit::with_id(
                SETTINGS_FIREFOX_SIGNIN_ID,
                kit::icon_label_button(
                    icons::FIREFOX_SVG,
                    "Sign in with Firefox Sync",
                    Message::StartFirefoxSyncSignIn,
                    p,
                ),
            ),
        ]
        .spacing(12)
        .align_y(Alignment::Center)
        .into()
    }

    fn view_settings_atproto_row(&self, p: crate::theme::ThemePalette) -> Element<'_, Message> {
        if let Some(ref session) = self.atproto_ui.session {
            let pub_count = session.publications.len();
            let pub_word = if pub_count == 1 {
                "publication"
            } else {
                "publications"
            };
            let subtitle = format!("@{} · {pub_count} {pub_word}", session.handle);
            let toggle = kit::with_id(
                SETTINGS_ATPROTO_CHECKBOX_ID,
                kit::checkbox_option(
                    self.settings.integrations.atproto_publishing_enabled,
                    "ATProto / standard.site publishing",
                    |v| Message::Integrations(IntegrationsAction::SetAtprotoPublishingEnabled(v)),
                    p,
                ),
            );
            return row![
                column![
                    toggle,
                    text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill),
                kit::with_id(
                    SETTINGS_ATPROTO_DISCONNECT_ID,
                    kit::subtle_button(
                        "Disconnect",
                        Message::Integrations(IntegrationsAction::DisconnectAtproto),
                        p,
                    ),
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into();
        }

        if self.atproto_ui.signin_mode == AtprotoSignInMode::Collapsed {
            return row![
                column![
                    text("ATProto / standard.site publishing")
                        .size(12.5)
                        .color(kit::rgba(p.ink)),
                    text("Publish essays to Leaflet, Offprint, Pckt, GreenGale, and standard.site blogs.")
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill),
                kit::with_id(
                    SETTINGS_ATPROTO_SIGNIN_ID,
                    kit::icon_label_button(
                        icons::GLOBE_SVG,
                        "Sign in with ATProto",
                        Message::Integrations(IntegrationsAction::OpenAtprotoSignIn),
                        p,
                    ),
                ),
            ]
            .spacing(12)
            .align_y(Alignment::Center)
            .into();
        }

        self.view_settings_atproto_signin_form(p)
    }

    fn view_settings_atproto_signin_form(
        &self,
        p: crate::theme::ThemePalette,
    ) -> Element<'_, Message> {
        let is_legacy = matches!(
            self.atproto_ui.signin_mode,
            AtprotoSignInMode::Legacy | AtprotoSignInMode::LegacyNeeds2Fa
        );
        let in_flight = self.atproto_ui.is_auth_in_flight();

        let handle_submit = if is_legacy {
            Message::Integrations(IntegrationsAction::SubmitAtprotoLegacy)
        } else {
            Message::Integrations(IntegrationsAction::StartAtprotoOAuth)
        };
        let handle_input = kit::text_field(
            "handle.bsky.social or did:plc:…",
            &self.atproto_ui.handle_input,
            |v| Message::Integrations(IntegrationsAction::AtprotoHandleChanged(v)),
            p,
        )
        .id(Id::new(ATPROTO_HANDLE_INPUT_ID))
        .on_submit(handle_submit);

        let mut form = column![
            text("ATProto / standard.site publishing")
                .size(12.5)
                .color(kit::rgba(p.ink)),
            handle_input,
        ]
        .spacing(8);

        if is_legacy {
            let pass_input = kit::text_field(
                "App password or account password",
                &self.atproto_ui.password_input,
                |v| Message::Integrations(IntegrationsAction::AtprotoPasswordChanged(v)),
                p,
            )
            .id(Id::new(ATPROTO_PASSWORD_INPUT_ID))
            .secure(true)
            .on_submit(Message::Integrations(
                IntegrationsAction::SubmitAtprotoLegacy,
            ));
            form = form.push(pass_input);

            if self.atproto_ui.signin_mode == AtprotoSignInMode::LegacyNeeds2Fa {
                let code_input = kit::text_field(
                    "Email 2FA code",
                    &self.atproto_ui.two_factor_input,
                    |v| Message::Integrations(IntegrationsAction::AtprotoTwoFactorChanged(v)),
                    p,
                )
                .id(Id::new(ATPROTO_2FA_INPUT_ID))
                .on_submit(Message::Integrations(
                    IntegrationsAction::SubmitAtprotoLegacy,
                ));
                form = form.push(code_input);
            }
        }

        if let Some(ref msg) = self.atproto_ui.signin_message {
            let col = if self.atproto_ui.signin_is_error {
                p.spell_error
            } else {
                p.muted_ink
            };
            form = form.push(text(msg).size(11.0).color(kit::rgba(col)));
        }

        let primary_btn = if is_legacy {
            kit::with_id(
                ATPROTO_LEGACY_SUBMIT_ID,
                kit::primary_button(
                    if in_flight { "Signing in…" } else { "Sign in" },
                    Message::Integrations(IntegrationsAction::SubmitAtprotoLegacy),
                    p,
                ),
            )
        } else {
            kit::with_id(
                ATPROTO_OAUTH_START_ID,
                kit::primary_button(
                    if in_flight {
                        "Waiting for browser…"
                    } else {
                        "Sign in with browser"
                    },
                    Message::Integrations(IntegrationsAction::StartAtprotoOAuth),
                    p,
                ),
            )
        };
        let mode_toggle = kit::with_id(
            ATPROTO_TOGGLE_LEGACY_MODE_ID,
            kit::secondary_button(
                if is_legacy {
                    "Use browser OAuth"
                } else {
                    "Use app password or 2FA"
                },
                Message::Integrations(IntegrationsAction::ToggleAtprotoLegacyMode),
                p,
            ),
        );
        let cancel_btn = kit::with_id(
            ATPROTO_SIGNIN_CANCEL_ID,
            kit::subtle_button(
                "Cancel",
                Message::Integrations(IntegrationsAction::CancelAtprotoSignIn),
                p,
            ),
        );

        form.push(
            row![primary_btn, mode_toggle, cancel_btn]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .into()
    }
}
