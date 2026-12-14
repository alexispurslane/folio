//! `Settings > Integrations` tab view (Local Firefox / Zen archive, Firefox Sync,
//! ATProto / `standard.site` publishing, and Substack browser-companion publishing).

use super::integrations_ops::{
    ATPROTO_2FA_INPUT_ID, ATPROTO_HANDLE_INPUT_ID, ATPROTO_LEGACY_SUBMIT_ID,
    ATPROTO_OAUTH_START_ID, ATPROTO_PASSWORD_INPUT_ID, ATPROTO_SIGNIN_CANCEL_ID,
    ATPROTO_TOGGLE_LEGACY_MODE_ID, AtprotoSignInMode, IntegrationsAction,
    SETTINGS_ATPROTO_CHECKBOX_ID, SETTINGS_ATPROTO_DISCONNECT_ID, SETTINGS_ATPROTO_SIGNIN_ID,
    SETTINGS_FIREFOX_DISCONNECT_ID, SETTINGS_FIREFOX_SIGNIN_ID, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
    SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
};
use super::substack_ops::{
    SETTINGS_SUBSTACK_ADD_ID, SETTINGS_SUBSTACK_CHECKBOX_ID, SETTINGS_SUBSTACK_CONNECT_ID,
    SETTINGS_SUBSTACK_DISCONNECT_ID, SUBSTACK_ADD_SUBMIT_ID, SUBSTACK_CONNECT_CANCEL_ID,
    SUBSTACK_DETECT_BROWSER_ID, SUBSTACK_NAME_INPUT_ID, SUBSTACK_URL_INPUT_ID,
};
use super::{FolioApp, Message};
use crate::theme::ThemePalette;
use crate::{icons, kit};
use iced::widget::{Id, column, container, row, text};
use iced::{Alignment, Element, Length};

impl FolioApp {
    pub(super) fn view_settings_integrations(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let local_row = self.view_settings_local_firefox_row(p);
        let fx_sync_row = self.view_settings_firefox_sync_row(p);
        let atproto_row = self.view_settings_atproto_row(p);
        let substack_row = self.view_settings_substack_row(p);

        kit::topic_section(
            "Connected services",
            kit::grouped_card(vec![local_row, fx_sync_row, atproto_row, substack_row], p),
            p,
        )
    }

    fn view_settings_local_firefox_row(&self, p: ThemePalette) -> Element<'_, Message> {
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

    fn view_settings_atproto_row(&self, p: ThemePalette) -> Element<'_, Message> {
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
                .align_y(Alignment::Center),
        )
        .into()
    }

    fn view_settings_substack_row(&self, p: ThemePalette) -> Element<'_, Message> {
        let pubs = &self.substack_ui.config.publications;
        if pubs.is_empty() {
            if !self.substack_ui.connect_form_open {
                return row![
                    column![
                        text("Substack").size(12.5).color(kit::rgba(p.ink)),
                        text("Push formatted drafts to Substack using the Folio browser companion.")
                            .size(11.0)
                            .color(kit::rgba(p.muted_ink)),
                    ]
                    .spacing(3)
                    .width(Length::Fill),
                    kit::with_id(
                        SETTINGS_SUBSTACK_CONNECT_ID,
                        kit::icon_label_button(
                            icons::GLOBE_SVG,
                            "Connect Substack",
                            Message::Integrations(IntegrationsAction::OpenSubstackConnectForm),
                            p,
                        ),
                    ),
                ]
                .spacing(12)
                .align_y(Alignment::Center)
                .into();
            }
            return self.view_settings_substack_connect_form(p, true);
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
        let header = row![
            column![
                toggle,
                text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill),
            kit::with_id(
                SETTINGS_SUBSTACK_ADD_ID,
                kit::secondary_button(
                    "Add",
                    Message::Integrations(IntegrationsAction::OpenSubstackConnectForm),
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
        .align_y(Alignment::Center);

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

        if self.substack_ui.connect_form_open {
            col = col.push(self.view_settings_substack_connect_form(p, false));
        }

        col.into()
    }

    fn view_settings_substack_connect_form(
        &self,
        p: ThemePalette,
        include_title: bool,
    ) -> Element<'_, Message> {
        let in_flight = self.substack_ui.is_detect_in_flight();
        let url_input = kit::text_field(
            "name.substack.com or custom domain",
            &self.substack_ui.url_input,
            |v| Message::Integrations(IntegrationsAction::SubstackUrlChanged(v)),
            p,
        )
        .id(Id::new(SUBSTACK_URL_INPUT_ID))
        .on_submit(Message::Integrations(
            IntegrationsAction::AddSubstackPublication,
        ));
        let name_input = kit::text_field(
            "Publication name (optional)",
            &self.substack_ui.name_input,
            |v| Message::Integrations(IntegrationsAction::SubstackNameChanged(v)),
            p,
        )
        .id(Id::new(SUBSTACK_NAME_INPUT_ID))
        .on_submit(Message::Integrations(
            IntegrationsAction::AddSubstackPublication,
        ));

        let mut form = column![].spacing(8);
        if include_title {
            form = form.push(text("Substack").size(12.5).color(kit::rgba(p.ink)));
        }
        form = form.push(url_input).push(name_input);

        if let Some(ref msg) = self.substack_ui.status_message {
            let col = if self.substack_ui.status_is_error {
                p.spell_error
            } else {
                p.muted_ink
            };
            form = form.push(text(msg).size(11.0).color(kit::rgba(col)));
        }

        let add_btn = kit::with_id(
            SUBSTACK_ADD_SUBMIT_ID,
            kit::primary_button(
                "Add",
                Message::Integrations(IntegrationsAction::AddSubstackPublication),
                p,
            ),
        );
        let detect_btn = kit::with_id(
            SUBSTACK_DETECT_BROWSER_ID,
            kit::secondary_button(
                if in_flight {
                    "Detecting…"
                } else {
                    "Detect via browser"
                },
                Message::Integrations(IntegrationsAction::StartSubstackBrowserDetect),
                p,
            ),
        );
        let cancel_btn = kit::with_id(
            SUBSTACK_CONNECT_CANCEL_ID,
            kit::subtle_button(
                "Cancel",
                Message::Integrations(IntegrationsAction::CancelSubstackConnectForm),
                p,
            ),
        );

        form.push(
            row![add_btn, detect_btn, cancel_btn]
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .into()
    }
}
