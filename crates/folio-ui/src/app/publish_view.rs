//! `Publish` modal (`ActiveOverlay::Publish`) for publishing essays to ATProto `standard.site`
//! publications (Leaflet, Offprint, Pckt, GreenGale, Markdown).

use super::integrations_ops::{
    IntegrationsAction, PUBLISH_CANCEL_ID, PUBLISH_CLOSE_ID, PUBLISH_DESCRIPTION_INPUT_ID,
    PUBLISH_DIALOG_ID, PUBLISH_REFRESH_PUBLICATIONS_ID, PUBLISH_SUBMIT_ID, PUBLISH_TITLE_INPUT_ID,
    PublicationFormatChoice, PublishDialogState,
};
use super::{FolioApp, Message};
use crate::theme::ThemePalette;
use crate::{icons, kit};
use folio_integrations::atproto::{
    PublicationFormat, PublicationPublishResult, ScannedPublication,
};
use iced::widget::{
    Id, button, checkbox, column, container, image, row, scrollable, space, text,
};
use iced::{Alignment, Background, Border, Element, Font, Length};

impl FolioApp {
    pub(super) fn view_publish_dialog<'a>(
        &'a self,
        state: &'a PublishDialogState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let header = self.view_publish_header(p);
        let inputs = view_publish_inputs(state, p);
        let pubs_section = self.view_publish_publications_list(state, p);
        let footer = view_publish_footer(state, p);

        let body = column![
            header,
            kit::hairline_h(p.border),
            inputs,
            pubs_section,
            kit::hairline_h(p.border),
            footer,
        ]
        .spacing(12);

        let card = container(body)
            .id(Id::new(PUBLISH_DIALOG_ID))
            .width(Length::Fixed(520.0))
            .padding(20)
            .style(move |_| kit::elevated_popover_surface(p));

        kit::modal_dialog(
            card,
            self.window_outer_radius(),
            0.28,
            Message::Integrations(IntegrationsAction::ClosePublishDialog),
        )
    }

    fn view_publish_header(&self, p: ThemePalette) -> Element<'_, Message> {
        let refresh_btn = kit::with_id(
            PUBLISH_REFRESH_PUBLICATIONS_ID,
            kit::icon_button(
                icons::REFRESH_CW_SVG,
                14.0,
                self.atproto_ui.is_scan_in_flight(),
                Message::Integrations(IntegrationsAction::RefreshAtprotoPublications),
                p,
            ),
        );
        let close_btn = kit::with_id(
            PUBLISH_CLOSE_ID,
            kit::icon_button(
                icons::CLOSE_SVG,
                14.0,
                false,
                Message::Integrations(IntegrationsAction::ClosePublishDialog),
                p,
            ),
        );
        row![
            text("Publish")
                .size(15.0)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(kit::rgba(p.ink)),
            space::horizontal(),
            refresh_btn,
            close_btn,
        ]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
    }

    fn view_publish_publications_list<'a>(
        &'a self,
        state: &'a PublishDialogState,
        p: ThemePalette,
    ) -> Element<'a, Message> {
        let pubs = self
            .atproto_ui
            .session
            .as_ref()
            .map(|s| s.publications.as_slice())
            .unwrap_or(&[]);

        if pubs.is_empty() {
            let empty_body = row![
                column![
                    text("No publications found")
                        .size(12.5)
                        .color(kit::rgba(p.ink)),
                    text("Create a standard.site publication or refresh your account.")
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(2),
                space::horizontal(),
                kit::secondary_button(
                    if self.atproto_ui.is_scan_in_flight() {
                        "Refreshing…"
                    } else {
                        "Refresh"
                    },
                    Message::Integrations(IntegrationsAction::RefreshAtprotoPublications),
                    p,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center);

            return kit::topic_section(
                "Publications",
                kit::grouped_card(vec![empty_body.into()], p),
                p,
            );
        }

        let published_posts = self
            .documents
            .get(&state.doc_id)
            .map(|doc| &doc.sidecar.published_posts);

        let rows: Vec<Element<'a, Message>> = pubs
            .iter()
            .enumerate()
            .map(|(idx, pub_rec)| {
                let is_update = published_posts.is_some_and(|m| m.contains_key(&pub_rec.at_uri));
                let result = state
                    .results
                    .iter()
                    .find(|r| r.publication_uri == pub_rec.at_uri);
                self.view_publish_publication_row(
                    PublishRowView {
                        idx,
                        pub_rec,
                        is_update,
                        result,
                    },
                    state,
                    p,
                )
            })
            .collect();

        let list_card = scrollable(kit::grouped_card(rows, p)).height(Length::Shrink);
        kit::topic_section(
            "Publications",
            container(list_card).max_height(260.0),
            p,
        )
    }

    fn view_publish_publication_row<'a>(
        &'a self,
        item: PublishRowView<'a>,
        state: &'a PublishDialogState,
        p: ThemePalette,
    ) -> Element<'a, Message> {
        let PublishRowView {
            idx,
            pub_rec,
            is_update,
            result,
        } = item;
        let is_checked = state.checked_uris.contains(&pub_rec.at_uri);
        let uri_for_toggle = pub_rec.at_uri.clone();
        let check_el = container(
            checkbox(is_checked)
                .on_toggle(move |checked| {
                    Message::Integrations(IntegrationsAction::TogglePublishPublication {
                        uri: uri_for_toggle.clone(),
                        checked,
                    })
                })
                .size(16.0)
                .style(move |_, status| kit::checkbox_style(status, p)),
        )
        .id(Id::from(format!("publish-pub-check-{idx}")));

        let icon_el = self.view_publication_icon(&pub_rec.at_uri, p);

        let mut name_row = row![
            text(&pub_rec.name)
                .size(12.5)
                .color(kit::rgba(p.ink)),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if is_update {
            name_row = name_row.push(kit::token_badge(
                "Update",
                kit::rgba(p.selection),
                kit::rgba(p.accent),
            ));
        }

        let subtitle = format!(
            "{} · {}",
            pub_rec.url,
            pub_rec.effective_format().display_name()
        );
        let mut info_col = column![
            name_row,
            text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
        ]
        .spacing(2)
        .width(Length::Fill);

        if let Some(res) = result {
            let was_existing = state.pre_existing_uris.contains(&pub_rec.at_uri);
            let (msg_text, col) = match &res.outcome {
                Ok(_) => (
                    if was_existing {
                        "Updated".to_owned()
                    } else {
                        "Published".to_owned()
                    },
                    p.accent,
                ),
                Err(err) => (err.clone(), p.spell_error),
            };
            info_col = info_col.push(text(msg_text).size(10.5).color(kit::rgba(col)));
        }

        let mut row_content = row![check_el, icon_el, info_col]
            .spacing(10)
            .align_y(Alignment::Center);

        if pub_rec.format_inferred_by_fallback {
            let uri_for_fmt = pub_rec.at_uri.clone();
            let formats = PublicationFormat::all().map(PublicationFormatChoice);
            let dropdown = container(
                kit::dropdown(
                    formats,
                    Some(PublicationFormatChoice(pub_rec.effective_format())),
                    move |PublicationFormatChoice(format)| {
                        Message::Integrations(IntegrationsAction::SetPublicationFormatOverride {
                            uri: uri_for_fmt.clone(),
                            format,
                        })
                    },
                    p,
                )
                .width(Length::Fixed(112.0)),
            )
            .id(Id::from(format!("publish-pub-format-{idx}")));
            row_content = row_content.push(dropdown);
        }

        container(row_content)
            .id(Id::from(format!("publish-pub-row-{idx}")))
            .width(Length::Fill)
            .into()
    }

    fn view_publication_icon(&self, at_uri: &str, p: ThemePalette) -> Element<'_, Message> {
        let inner: Element<'_, Message> =
            if let Some(handle) = self.atproto_ui.icon_handles.get(at_uri) {
                image(handle.clone())
                    .width(Length::Fixed(24.0))
                    .height(Length::Fixed(24.0))
                    .into()
            } else {
                icons::icon_svg(icons::GLOBE_SVG, 14.0, kit::rgba(p.muted_ink)).into()
            };
        container(inner)
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .center_x(Length::Fixed(24.0))
            .center_y(Length::Fixed(24.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(p.paper))),
                border: Border {
                    color: kit::rgba(p.border),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }
}

fn view_publish_inputs<'a>(
    state: &'a PublishDialogState,
    p: ThemePalette,
) -> Element<'a, Message> {
    let title_field = kit::labeled_field(
        "Title",
        kit::text_field(
            "Post title",
            &state.title,
            |v| Message::Integrations(IntegrationsAction::PublishTitleChanged(v)),
            p,
        )
        .id(Id::new(PUBLISH_TITLE_INPUT_ID)),
        p,
    );
    let desc_field = kit::labeled_field(
        "Summary (optional)",
        kit::text_field(
            "Short summary or excerpt",
            &state.description,
            |v| Message::Integrations(IntegrationsAction::PublishDescriptionChanged(v)),
            p,
        )
        .id(Id::new(PUBLISH_DESCRIPTION_INPUT_ID)),
        p,
    );
    column![title_field, desc_field].spacing(8).into()
}

fn view_publish_footer<'a>(
    state: &'a PublishDialogState,
    p: ThemePalette,
) -> Element<'a, Message> {
    let status_el: Element<'a, Message> = if let Some(ref msg) = state.status_message {
        let col = if state.is_error {
            p.spell_error
        } else {
            p.muted_ink
        };
        text(msg).size(11.0).color(kit::rgba(col)).into()
    } else {
        space::horizontal().width(Length::Shrink).into()
    };

    let cancel_btn = kit::with_id(
        PUBLISH_CANCEL_ID,
        kit::secondary_button(
            "Cancel",
            Message::Integrations(IntegrationsAction::ClosePublishDialog),
            p,
        ),
    );

    let can_submit = !state.in_flight && !state.checked_uris.is_empty();
    let submit_label = if state.in_flight {
        "Publishing…"
    } else {
        "Publish"
    };
    let submit_btn: Element<'a, Message> = if can_submit {
        kit::with_id(
            PUBLISH_SUBMIT_ID,
            kit::primary_button(
                submit_label,
                Message::Integrations(IntegrationsAction::SubmitPublish),
                p,
            ),
        )
    } else {
        kit::with_id(
            PUBLISH_SUBMIT_ID,
            button(
                text(submit_label)
                    .size(11.5)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([5, 11])
            .style(move |_, _| button::Style {
                background: Some(Background::Color(kit::rgba(p.code_bg))),
                text_color: kit::rgba(p.muted_ink),
                border: Border {
                    color: kit::rgba(p.border),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..button::Style::default()
            }),
        )
    };

    row![status_el, space::horizontal(), cancel_btn, submit_btn]
        .spacing(8)
        .align_y(Alignment::Center)
        .into()
}

struct PublishRowView<'a> {
    idx: usize,
    pub_rec: &'a ScannedPublication,
    is_update: bool,
    result: Option<&'a PublicationPublishResult>,
}
