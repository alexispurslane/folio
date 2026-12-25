//! `Settings > Integrations` tab view (Local Firefox / Zen archive, Firefox Sync,
//! ATProto / `standard.site` publishing, and Substack browser-companion publishing).

use super::integrations_ops::{
    ATPROTO_2FA_INPUT_ID, ATPROTO_HANDLE_INPUT_ID, ATPROTO_LEGACY_SUBMIT_ID,
    ATPROTO_OAUTH_START_ID, ATPROTO_PASSWORD_INPUT_ID, ATPROTO_SIGNIN_CANCEL_ID,
    ATPROTO_TOGGLE_LEGACY_MODE_ID, AtprotoSignInMode, IntegrationsAction,
    SETTINGS_ATPROTO_CHECKBOX_ID, SETTINGS_ATPROTO_DISCONNECT_ID, SETTINGS_ATPROTO_SIGNIN_ID,
    SETTINGS_FIREFOX_DISCONNECT_ID, SETTINGS_FIREFOX_SIGNIN_ID, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
    SETTINGS_LOCAL_CHROME_CHECKBOX_ID, SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
};
use super::substack_ops::{
    SETTINGS_SUBSTACK_ADD_ID, SETTINGS_SUBSTACK_CHECKBOX_ID, SETTINGS_SUBSTACK_CONNECT_ID,
    SETTINGS_SUBSTACK_DISCONNECT_ID, SETTINGS_SUBSTACK_EXTENSION_ID, SubstackWizardStep,
};
use super::{FolioApp, Message};
use crate::theme::ThemePalette;
use crate::{icons, kit};
use iced::widget::{Id, column, container, row, text};
use iced::{Alignment, Element, Length};

/// Stable semantic widget ID for inline Firefox Sync status and error messages in Settings.
pub const SETTINGS_FIREFOX_STATUS_ID: &str = "settings-firefox-sync-status";

fn firefox_status_line<'a>(msg: &'a str, color: [f32; 4]) -> Element<'a, Message> {
    container(text(msg).size(11.0).color(kit::rgba(color)))
        .id(Id::new(SETTINGS_FIREFOX_STATUS_ID))
        .into()
}

fn responsive_integration_row<'a>(
    info: Element<'a, Message>,
    actions: Element<'a, Message>,
    stacked: bool,
) -> Element<'a, Message> {
    if stacked {
        column![info, actions].spacing(8).width(Length::Fill).into()
    } else {
        row![info, actions]
            .spacing(12)
            .align_y(Alignment::Center)
            .into()
    }
}

impl FolioApp {
    pub(super) fn view_settings_integrations(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let local_ff_row = self.view_settings_local_firefox_row(p);
        let local_chrome_row = self.view_settings_local_chrome_row(p);
        let fx_sync_row = self.view_settings_firefox_sync_row(p);
        let atproto_row = self.view_settings_atproto_row(p);
        let substack_row = self.view_settings_substack_row(p);

        kit::topic_section(
            "Connected services",
            kit::grouped_card(
                vec![
                    local_ff_row,
                    local_chrome_row,
                    fx_sync_row,
                    atproto_row,
                    substack_row,
                ],
                p,
            ),
            p,
        )
    }

    fn view_settings_local_firefox_row(&self, p: ThemePalette) -> Element<'_, Message> {
        let toggle = kit::with_id(
            SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
            kit::checkbox_option(
                self.settings.integrations.local_firefox_archive_enabled,
                "Local Firefox-family browser archive",
                |v| Message::Integrations(IntegrationsAction::SetLocalFirefoxArchiveEnabled(v)),
                p,
            ),
        );
        column![
            toggle,
            text("Watch Firefox, Zen, Waterfox, LibreWolf, Floorp, and Mullvad profiles for bookmarks and history.")
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(4)
        .into()
    }

    fn view_settings_local_chrome_row(&self, p: ThemePalette) -> Element<'_, Message> {
        let toggle = kit::with_id(
            SETTINGS_LOCAL_CHROME_CHECKBOX_ID,
            kit::checkbox_option(
                self.settings.integrations.local_chrome_archive_enabled,
                "Local Chrome / Chromium browser archive",
                |v| Message::Integrations(IntegrationsAction::SetLocalChromeArchiveEnabled(v)),
                p,
            ),
        );
        column![
            toggle,
            text("Watch Chrome, Chromium, Brave, Vivaldi, Edge, Arc, and Opera profiles for bookmarks and history.")
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(4)
        .into()
    }

    fn view_settings_firefox_sync_row(&self, p: ThemePalette) -> Element<'_, Message> {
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
            let stacked = self.settings_stack_rows();
            let header = responsive_integration_row(
                column![
                    toggle,
                    text(acct).size(11.0).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill)
                .into(),
                actions.into(),
                stacked,
            );
            return if let Some(ref err) = self.citations_ui.cloud_sync.fxa_error {
                column![header, firefox_status_line(err, p.spell_error)]
                    .spacing(6)
                    .into()
            } else {
                header
            };
        }

        if self.citations_ui.cloud_sync.pending_fxa.is_some() {
            let connect_label = if self.citations_ui.cloud_sync.in_flight {
                "Connecting…"
            } else {
                "Connect"
            };
            let mut col = column![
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
                    kit::primary_button(connect_label, Message::CompleteFirefoxSyncSignIn, p),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ]
            .spacing(8);
            if self.citations_ui.cloud_sync.in_flight {
                col = col.push(firefox_status_line(
                    "Connecting Mozilla Accounts…",
                    p.muted_ink,
                ));
            } else if let Some(ref err) = self.citations_ui.cloud_sync.fxa_error {
                col = col.push(firefox_status_line(err, p.spell_error));
            }
            return col
                .push(
                    row![
                        kit::secondary_button("Copy Sign-In URL", Message::CopyFirefoxAuthUrl, p),
                        kit::subtle_button("Cancel", Message::CancelFirefoxSyncSignIn, p),
                    ]
                    .spacing(6),
                )
                .into();
        }

        let stacked = self.settings_stack_rows();
        let header = responsive_integration_row(
            column![
                text("Firefox Sync").size(12.5).color(kit::rgba(p.ink)),
                text("Sync Firefox bookmarks and browsing history into Folio's citation Library.")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill)
            .into(),
            kit::with_id(
                SETTINGS_FIREFOX_SIGNIN_ID,
                kit::icon_label_button(
                    icons::FIREFOX_SVG,
                    "Sign in with Firefox Sync",
                    Message::StartFirefoxSyncSignIn,
                    p,
                ),
            ),
            stacked,
        );
        if let Some(ref err) = self.citations_ui.cloud_sync.fxa_error {
            column![header, firefox_status_line(err, p.spell_error)]
                .spacing(6)
                .into()
        } else {
            header
        }
    }

    fn view_settings_atproto_row(&self, p: ThemePalette) -> Element<'_, Message> {
        let stacked = self.settings_stack_rows();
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
                    self.settings.integrations.publishing.atproto_publishing_enabled,
                    "ATProto / standard.site publishing",
                    |v| Message::Integrations(IntegrationsAction::SetAtprotoPublishingEnabled(v)),
                    p,
                ),
            );
            return responsive_integration_row(
                column![
                    toggle,
                    text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill)
                .into(),
                kit::with_id(
                    SETTINGS_ATPROTO_DISCONNECT_ID,
                    kit::subtle_button(
                        "Disconnect",
                        Message::Integrations(IntegrationsAction::DisconnectAtproto),
                        p,
                    ),
                ),
                stacked,
            );
        }

        if self.atproto_ui.signin_mode == AtprotoSignInMode::Collapsed {
            return responsive_integration_row(
                column![
                    text("ATProto / standard.site publishing")
                        .size(12.5)
                        .color(kit::rgba(p.ink)),
                    text("Publish essays to Leaflet, Offprint, Pckt, GreenGale, and standard.site blogs.")
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill)
                .into(),
                kit::with_id(
                    SETTINGS_ATPROTO_SIGNIN_ID,
                    kit::icon_label_button(
                        icons::GLOBE_SVG,
                        "Sign in with ATProto",
                        Message::Integrations(IntegrationsAction::OpenAtprotoSignIn),
                        p,
                    ),
                ),
                stacked,
            );
        }

        self.view_settings_atproto_signin_form(p)
    }

    fn view_settings_atproto_signin_form(&self, p: ThemePalette) -> Element<'_, Message> {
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
                .align_y(Alignment::Center)
                .wrap()
                .vertical_spacing(6),
        )
        .into()
    }

    fn view_settings_substack_row(&self, p: ThemePalette) -> Element<'_, Message> {
        let stacked = self.settings_stack_rows();
        let pubs = &self.substack_ui.config.publications;
        if pubs.is_empty() {
            return responsive_integration_row(
                column![
                    text("Substack").size(12.5).color(kit::rgba(p.ink)),
                    text("Push formatted drafts to Substack using the Folio browser companion.")
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .width(Length::Fill)
                .into(),
                kit::with_id(
                    SETTINGS_SUBSTACK_CONNECT_ID,
                    kit::icon_label_button(
                        icons::GLOBE_SVG,
                        "Connect Substack",
                        Message::Integrations(IntegrationsAction::OpenSubstackConnectForm),
                        p,
                    ),
                ),
                stacked,
            );
        }

        let pub_count = pubs.len();
        let subtitle = format!(
            "{pub_count} {} · Browser companion",
            if pub_count == 1 {
                "publication"
            } else {
                "publications"
            }
        );
        let toggle = kit::with_id(
            SETTINGS_SUBSTACK_CHECKBOX_ID,
            kit::checkbox_option(
                self.settings.integrations.publishing.substack_publishing_enabled,
                "Substack",
                |v| Message::Integrations(IntegrationsAction::SetSubstackPublishingEnabled(v)),
                p,
            ),
        );
        let actions = row![
            kit::with_id(
                SETTINGS_SUBSTACK_EXTENSION_ID,
                kit::subtle_button(
                    "Extension",
                    Message::Integrations(IntegrationsAction::OpenSubstackWizardAt(
                        SubstackWizardStep::Install,
                    )),
                    p,
                ),
            ),
            kit::with_id(
                SETTINGS_SUBSTACK_ADD_ID,
                kit::secondary_button(
                    "Add",
                    Message::Integrations(IntegrationsAction::OpenSubstackWizardAt(
                        SubstackWizardStep::Connect,
                    )),
                    p,
                ),
            ),
            kit::with_id(
                SETTINGS_SUBSTACK_DISCONNECT_ID,
                kit::subtle_button(
                    "Disconnect",
                    Message::Integrations(IntegrationsAction::DisconnectSubstack),
                    p,
                ),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center)
        .wrap()
        .vertical_spacing(6);
        let header = responsive_integration_row(
            column![
                toggle,
                text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill)
            .into(),
            actions.into(),
            stacked,
        );

        let mut col = column![header].spacing(8);
        for (idx, pub_rec) in pubs.iter().enumerate() {
            let remove_id = pub_rec.id.clone();
            let item_row = row![
                column![
                    text(&pub_rec.name).size(11.5).color(kit::rgba(p.ink)),
                    text(&pub_rec.url).size(10.5).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(1)
                .width(Length::Fill),
                container(kit::subtle_button(
                    "Remove",
                    Message::Integrations(IntegrationsAction::RemoveSubstackPublication(
                        remove_id,
                    )),
                    p,
                ))
                .id(Id::from(format!("settings-substack-remove-{idx}"))),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            col = col.push(item_row);
        }

        col.into()
    }
}
