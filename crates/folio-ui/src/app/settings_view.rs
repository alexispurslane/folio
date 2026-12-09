//! Tabbed Settings modal (Typography, Writing, Citations, Firefox Sync).

use super::{
    FocusDimmingChoice, FolioApp, FontChoice, Message, RasterChoice, SettingsTab, StyleChoice,
    ThemeChoice,
};
use crate::icons;
use crate::kit;
use crate::render_list::FocusDimmingMode;
use crate::theme::PaperTheme;
use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::KeymapMode;
use folio_typo::{AlignmentMode, ArticleFont, RasterMode};
use iced::widget::{Id, button, column, container, image, row, space, text};
use iced::{Alignment, Background, Border, Element, Length, Padding};

impl FolioApp {
    pub(super) fn view_settings_popover(&self) -> Element<'_, Message> {
        let p = self.theme.palette();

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

        let sidebar_header = container(text("Settings").size(14.5).color(kit::rgba(p.ink)))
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
                SettingsTab::Citations,
                "settings-nav-citations",
                icons::BOOK_OPEN_SVG,
                "Citations",
            ),
            nav_item(
                SettingsTab::FirefoxSync,
                "settings-nav-firefox-sync",
                icons::FIREFOX_SVG,
                "Firefox Sync",
            ),
        ]
        .spacing(4)
        .padding([10, 10]);

        let sidebar = container(column![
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
        });

        let page_title = match self.chrome.settings_tab {
            SettingsTab::Typography => "Typography",
            SettingsTab::Writing => "Writing",
            SettingsTab::Citations => "Citations",
            SettingsTab::FirefoxSync => "Firefox Sync",
        };

        let content_header = container(
            row![
                text(page_title).size(14.5).color(kit::rgba(p.ink)),
                space::horizontal(),
                kit::icon_button(icons::CLOSE_SVG, 15.0, false, Message::CloseSettings, p),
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
            SettingsTab::Citations => self.view_settings_citations(),
            SettingsTab::FirefoxSync => self.view_settings_sync(),
        };

        let right_pane = column![
            content_header,
            kit::hairline_h(p.border),
            container(page_body)
                .padding([16, 20])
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
        .height(Length::Fixed(560.0))
        .padding(1)
        .style(move |_| kit::elevated_popover_surface(p));

        kit::modal_dialog(
            card,
            self.window_outer_radius(),
            0.22,
            Message::CloseSettings,
        )
    }

    fn view_settings_typography(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let fonts = ArticleFont::all().map(FontChoice);

        let font_picker = row![
            text("Font family").size(12.0).color(kit::rgba(p.ink)),
            space::horizontal(),
            kit::dropdown(
                fonts,
                Some(FontChoice(self.typo.article_font)),
                Message::SelectArticleFont,
                p,
            )
            .width(Length::Fixed(236.0)),
        ]
        .align_y(Alignment::Center);

        let theme_radios = column![
            text("Theme").size(11.0).color(kit::rgba(p.muted_ink)),
            row![
                kit::with_id(
                    "settings-theme-paper",
                    kit::radio_option(
                        "Paper Light",
                        PaperTheme::PaperLight,
                        Some(self.theme),
                        |t| Message::SelectTheme(ThemeChoice(t)),
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-theme-sepia",
                    kit::radio_option(
                        "Warm Sepia",
                        PaperTheme::WarmSepia,
                        Some(self.theme),
                        |t| Message::SelectTheme(ThemeChoice(t)),
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-theme-dark",
                    kit::radio_option(
                        "Dark Ink",
                        PaperTheme::DarkInk,
                        Some(self.theme),
                        |t| Message::SelectTheme(ThemeChoice(t)),
                        p,
                    ),
                ),
            ]
            .spacing(22)
            .align_y(Alignment::Center),
        ]
        .spacing(6);

        let stepper = |label: &'static str,
                       value: String,
                       dec: Message,
                       inc: Message|
         -> Element<'_, Message> {
            column![
                text(label).size(11.0).color(kit::rgba(p.muted_ink)),
                kit::value_stepper(value, dec, inc, p),
            ]
            .spacing(4)
            .width(Length::Fill)
            .into()
        };

        column![
            font_picker,
            self.view_typography_preview_card(),
            theme_radios,
            row![
                stepper(
                    "Font size",
                    format!("{:.0} pt", self.typo.font_size_px),
                    Message::StepFontSize(-1.0),
                    Message::StepFontSize(1.0),
                ),
                stepper(
                    "Line height",
                    format!("{:.2}×", self.typo.line_height_mult),
                    Message::StepLineHeight(-0.05),
                    Message::StepLineHeight(0.05),
                ),
                stepper(
                    "Column width",
                    format!("{:.0} px", self.typo.measure_px),
                    Message::StepMeasure(-40.0),
                    Message::StepMeasure(40.0),
                ),
            ]
            .spacing(12),
            self.view_typography_alignment_and_opentype(),
        ]
        .spacing(13)
        .into()
    }

    fn view_typography_preview_card(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let preview_caption = format!(
            "{} · {:.0} pt · {:.2}× leading · {:.0} px · {}",
            self.typo.article_font.display_name(),
            self.typo.font_size_px,
            self.typo.line_height_mult,
            self.typo.measure_px,
            match self.typo.alignment {
                AlignmentMode::Justified => "Justified",
                AlignmentMode::RaggedRight => "Ragged right",
            },
        );

        let preview_content: Element<'_, Message> =
            if let Some((_, ref handle)) = self.font_preview_cache {
                image(handle.clone())
                    .width(Length::Fill)
                    .height(Length::Fixed(142.0))
                    .content_fit(iced::ContentFit::Contain)
                    .into()
            } else {
                container(
                    text("Print Typography preview")
                        .size(13.0)
                        .color(kit::rgba(p.muted_ink)),
                )
                .height(Length::Fixed(142.0))
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
            };

        container(column![
            container(preview_content).width(Length::Fill).clip(true),
            kit::hairline_h(p.border),
            container(
                text(preview_caption)
                    .size(10.5)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([5, 12])
            .width(Length::Fill)
            .style(move |_| kit::flat_surface(p.chrome_bg)),
        ])
        .width(Length::Fill)
        .padding(1)
        .clip(true)
        .style(move |_| kit::bordered_card_surface(p))
        .into()
    }

    fn view_typography_alignment_and_opentype(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let raster_modes = [
            RasterChoice(RasterMode::Grayscale),
            RasterChoice(RasterMode::LcdSubpixel),
        ];

        let alignment_and_raster = row![
            column![
                text("Alignment").size(11.0).color(kit::rgba(p.muted_ink)),
                row![
                    kit::with_id(
                        "settings-align-justified",
                        kit::radio_option(
                            "Justified",
                            AlignmentMode::Justified,
                            Some(self.typo.alignment),
                            Message::SetAlignment,
                            p,
                        ),
                    ),
                    kit::with_id(
                        "settings-align-ragged",
                        kit::radio_option(
                            "Ragged right",
                            AlignmentMode::RaggedRight,
                            Some(self.typo.alignment),
                            Message::SetAlignment,
                            p,
                        ),
                    ),
                ]
                .spacing(16)
                .align_y(Alignment::Center),
            ]
            .spacing(8)
            .width(Length::Fill),
            column![
                text("Rasterization")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
                kit::dropdown(
                    raster_modes,
                    Some(RasterChoice(self.raster_mode)),
                    Message::SetRasterMode,
                    p,
                )
                .width(Length::Fixed(180.0)),
            ]
            .spacing(5),
        ]
        .spacing(16)
        .align_y(Alignment::Start);

        let opentype_checks = column![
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
        .spacing(7);

        column![alignment_and_raster, opentype_checks]
            .spacing(13)
            .into()
    }

    fn view_settings_writing(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let focus_modes = [
            FocusDimmingChoice(FocusDimmingMode::Off),
            FocusDimmingChoice(FocusDimmingMode::Paragraph),
            FocusDimmingChoice(FocusDimmingMode::Sentence),
        ];

        column![
            column![
                text("Focus").size(11.0).color(kit::rgba(p.muted_ink)),
                row![
                    text("Focus dimming").size(12.0).color(kit::rgba(p.ink)),
                    space::horizontal(),
                    kit::dropdown(
                        focus_modes,
                        Some(FocusDimmingChoice(self.focus_dimming)),
                        Message::SetFocusDimming,
                        p,
                    )
                    .width(Length::Fixed(180.0)),
                ]
                .align_y(Alignment::Center),
                kit::checkbox_option(
                    self.typewriter_scroll,
                    "Typewriter scroll (keep active line centered)",
                    Message::SetTypewriter,
                    p,
                ),
            ]
            .spacing(10),
            kit::hairline_h(p.border),
            column![
                text("Keybindings").size(11.0).color(kit::rgba(p.muted_ink)),
                column![
                    kit::with_id(
                        "settings-keymap-cua",
                        kit::radio_option(
                            "Hybrid CUA",
                            KeymapMode::Cua,
                            Some(self.keymap_mode),
                            Message::SetKeymap,
                            p,
                        )
                        .text_size(12.5),
                    ),
                    container(
                        text("Ctrl+C/X/V/Z/Y clipboard and undo, Ctrl+Shift+A select all, Ctrl+Shift+F find, Ctrl+H replace, plus Emacs Ctrl+A/E/F/B/P/N/K/D.")
                            .size(11.0)
                            .color(kit::rgba(p.muted_ink)),
                    )
                    .padding(Padding {
                        top: 0.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 23.0,
                    }),
                ]
                .spacing(3),
                column![
                    kit::with_id(
                        "settings-keymap-emacs",
                        kit::radio_option(
                            "Emacs",
                            KeymapMode::Emacs,
                            Some(self.keymap_mode),
                            Message::SetKeymap,
                            p,
                        )
                        .text_size(12.5),
                    ),
                    container(
                        text("Full Emacs bindings: C-x/C-c chords, kill ring C-k/C-w/M-w/C-y/M-y, Alt+% replace, and lossless C-/ undo.")
                            .size(11.0)
                            .color(kit::rgba(p.muted_ink)),
                    )
                    .padding(Padding {
                        top: 0.0,
                        right: 0.0,
                        bottom: 0.0,
                        left: 23.0,
                    }),
                ]
                .spacing(3),
            ]
            .spacing(10),
            kit::hairline_h(p.border),
            self.view_settings_spellcheck_section(),
        ]
        .spacing(16)
        .into()
    }

    fn view_settings_spellcheck_section(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let custom_words = self.personal_dict.words().len();
        let dict_note = if custom_words == 1 {
            "1 custom word saved in dictionary.txt · F7 / Shift+F7 steps issues · Tab accepts inline suggestions".to_owned()
        } else {
            format!(
                "{custom_words} custom words saved in dictionary.txt · F7 / Shift+F7 steps issues · Tab accepts inline suggestions"
            )
        };
        let threshold_label = if self.ghost_min_chars == 1 {
            "1 char".to_owned()
        } else {
            format!("{} chars", self.ghost_min_chars)
        };
        column![
            text("Spellcheck").size(11.0).color(kit::rgba(p.muted_ink)),
            kit::checkbox_option(
                self.spellcheck_enabled,
                "Enable live spellcheck and inline suggestions",
                Message::SetSpellcheck,
                p,
            ),
            row![
                text("Inline suggestions after")
                    .size(12.0)
                    .color(kit::rgba(p.ink)),
                space::horizontal(),
                row![
                    kit::with_id(
                        "settings-ghost-min-dec",
                        kit::icon_step_button(icons::MINUS_SVG, Message::StepGhostMinChars(-1), p,),
                    ),
                    text(threshold_label)
                        .size(12.0)
                        .color(kit::rgba(p.ink))
                        .width(Length::Fixed(64.0))
                        .align_x(Alignment::Center),
                    kit::with_id(
                        "settings-ghost-min-inc",
                        kit::icon_step_button(icons::PLUS_SVG, Message::StepGhostMinChars(1), p,),
                    ),
                ]
                .spacing(4)
                .align_y(Alignment::Center),
            ]
            .align_y(Alignment::Center),
            container(text(dict_note).size(11.0).color(kit::rgba(p.muted_ink))).padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
                left: 23.0,
            }),
        ]
        .spacing(8)
        .into()
    }

    fn view_settings_citations(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let styles = CitationStyle::all().map(StyleChoice);

        column![
            column![
                text("Defaults for new documents")
                    .size(12.5)
                    .color(kit::rgba(p.ink)),
                text("New documents and files without their own override inherit these settings. Change the current document in the right Citations panel.")
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(4),
            kit::hairline_h(p.border),
            row![
                text("Default style").size(12.0).color(kit::rgba(p.ink)),
                space::horizontal(),
                kit::dropdown(
                    styles,
                    Some(StyleChoice(self.citation_style)),
                    Message::SelectDefaultCitationStyle,
                    p,
                )
                .width(Length::Fixed(300.0)),
            ]
            .align_y(Alignment::Center),
            column![
                text("Default placement")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
                kit::with_id(
                    "settings-default-placement-bib",
                    kit::radio_option(
                        BibliographyPlacement::Bibliography.display_name(),
                        BibliographyPlacement::Bibliography,
                        Some(self.placement),
                        Message::SelectDefaultPlacement,
                        p,
                    ),
                ),
                kit::with_id(
                    "settings-default-placement-footnote",
                    kit::radio_option(
                        BibliographyPlacement::Footnote.display_name(),
                        BibliographyPlacement::Footnote,
                        Some(self.placement),
                        Message::SelectDefaultPlacement,
                        p,
                    ),
                ),
            ]
            .spacing(9),
        ]
        .spacing(16)
        .into()
    }

    fn view_settings_sync(&self) -> Element<'_, Message> {
        let p = self.theme.palette();
        let snap = self.search_index.load();
        let bm_count = snap.bookmarks_count();
        let hist_count = snap.history_count();

        let sync_section: Element<'_, Message> = if let Some(ref creds) = self.cloud_sync.creds {
            let acct = creds
                .email
                .as_deref()
                .unwrap_or("Mozilla Account connected");
            let sync_btn_label = if self.cloud_sync.in_flight {
                "Syncing…"
            } else {
                "Sync Now"
            };
            column![
                text(acct).size(12.5).color(kit::rgba(p.ink)),
                text(format!(
                    "{bm_count} bookmarks · {hist_count} history entries"
                ))
                .size(11.5)
                .color(kit::rgba(p.muted_ink)),
                row![
                    kit::primary_button(sync_btn_label, Message::TriggerCloudSync, p),
                    kit::subtle_button("Disconnect", Message::DisconnectFirefoxSync, p),
                ]
                .spacing(6),
            ]
            .spacing(8)
            .into()
        } else if self.cloud_sync.pending_fxa.is_some() {
            column![
                text("Sign in via your browser, then paste the redirect URL or code:")
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink)),
                row![
                    kit::text_field(
                        "https://accounts.firefox.com/oauth/success/...?code=...",
                        &self.cloud_sync.fxa_redirect_input,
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
                    kit::secondary_button("Cancel", Message::CancelFirefoxSyncSignIn, p),
                ]
                .spacing(6),
            ]
            .spacing(8)
            .into()
        } else {
            let sign_in_btn = kit::icon_label_button(
                icons::FIREFOX_SVG,
                "Sign in with Firefox Sync",
                Message::StartFirefoxSyncSignIn,
                p,
            );

            row![
                column![
                    text("Local browser archive")
                        .size(12.5)
                        .color(kit::rgba(p.ink)),
                    text(format!(
                        "{bm_count} bookmarks · {hist_count} history entries"
                    ))
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3),
                space::horizontal(),
                sign_in_btn,
            ]
            .spacing(10)
            .align_y(Alignment::Center)
            .into()
        };

        column![
            row![
                icons::icon_svg(icons::FIREFOX_SVG, 26.0, kit::rgba(p.accent)),
                column![
                    text("Firefox Sync").size(13.0).color(kit::rgba(p.ink)),
                    text(
                        "Sync Firefox bookmarks and browsing history into Folio's citation Library."
                    )
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(2),
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            container(sync_section)
                .width(Length::Fill)
                .padding(14)
                .style(move |_| container::Style {
                    background: Some(Background::Color(kit::rgba(p.chrome_bg))),
                    border: Border {
                        color: kit::rgba(p.border),
                        width: 1.0,
                        radius: 8.0.into(),
                    },
                    ..container::Style::default()
                }),
        ]
        .spacing(14)
        .into()
    }
}
