//! Unified `Publish` modal (`ActiveOverlay::Publish`) for publishing essays to ATProto
//! `standard.site` publications (Leaflet, Offprint, Pckt, GreenGale, Markdown) and Substack
//! publications in one checklist.

use super::integrations_ops::IntegrationsAction;
use super::publish_ops::{
    PUBLISH_CANCEL_ID, PUBLISH_CLOSE_ID, PUBLISH_DESCRIPTION_INPUT_ID, PUBLISH_DIALOG_ID,
    PUBLISH_REFRESH_PUBLICATIONS_ID, PUBLISH_SUBMIT_ID, PUBLISH_TITLE_INPUT_ID,
    PublicationFormatChoice, PublishDialogState,
};
use super::substack_ops::PUBLISH_SUBSTACK_NOTICE_ID;
use super::{FolioApp, Message};
use crate::theme::ThemePalette;
use crate::{icons, kit};
use folio_integrations::atproto::{
    PublicationFormat, PublicationPublishResult, ScannedPublication,
};
use folio_integrations::substack::{
    SubstackPublishOutcome, SubstackPublication, parse_substack_target_id,
};
use iced::widget::{
    Id, button, checkbox, column, container, image, row, scrollable, space, text,
};
use iced::{Alignment, Background, Border, Element, Length};

impl FolioApp {
    pub(super) fn view_publish_dialog<'a>(
        &'a self,
        state: &'a PublishDialogState,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(520.0);
        let pad = resp.modal_padding();
        let spacing: f32 = if resp.is_short_height() { 8.0 } else { 12.0 };
        let max_card_h = (resp.window_size.height - 16.0).max(180.0);
        let max_middle_h =
            (max_card_h - f32::from(pad) * 2.0 - 4.0 * spacing - 76.0).max(60.0);

        let header = self.view_publish_header(p);
        let inputs = view_publish_inputs(state, p);
        let pubs_section = self.view_publish_publications_list(state, p);
        let footer = view_publish_footer(state, p);

        let mut middle = column![inputs, pubs_section].spacing(spacing);
        if let Some(notice_el) = view_substack_fallback_notice(state, p) {
            middle = middle.push(notice_el);
        }

        let body = column![
            header,
            kit::hairline_h(p.border),
            container(scrollable(middle).height(Length::Shrink))
                .width(Length::Fill)
                .max_height(max_middle_h),
            kit::hairline_h(p.border),
            footer,
        ]
        .spacing(spacing);

        let card = container(body)
            .id(Id::new(PUBLISH_DIALOG_ID))
            .width(Length::Fixed(card_w))
            .max_height(max_card_h)
            .padding(pad)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.28,
            self.motion.modal_appear.value(),
            Message::Integrations(IntegrationsAction::ClosePublishDialog),
        )
    }

    fn view_publish_header(&self, p: ThemePalette) -> Element<'_, Message> {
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
        let mut bar = row![
            text("Publish")
                .size(15.0)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            space::horizontal(),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        if self.is_atproto_publish_available() {
            bar = bar.push(kit::with_id(
                PUBLISH_REFRESH_PUBLICATIONS_ID,
                kit::icon_button(
                    icons::REFRESH_CW_SVG,
                    14.0,
                    self.atproto_ui.is_scan_in_flight(),
                    Message::Integrations(IntegrationsAction::RefreshAtprotoPublications),
                    p,
                ),
            ));
        }
        bar.push(close_btn).into()
    }

    fn view_publish_publications_list<'a>(
        &'a self,
        state: &'a PublishDialogState,
        p: ThemePalette,
    ) -> Element<'a, Message> {
        let atproto_pubs: &[ScannedPublication] = if self.is_atproto_publish_available() {
            self.atproto_ui
                .session
                .as_ref()
                .map(|s| s.publications.as_slice())
                .unwrap_or(&[])
        } else {
            &[]
        };
        let substack_pubs: &[SubstackPublication] = if self.is_substack_publish_available() {
            &self.substack_ui.config.publications
        } else {
            &[]
        };

        if atproto_pubs.is_empty() && substack_pubs.is_empty() {
            return self.view_empty_publications_card(p);
        }

        let sidecar = self.documents.get(&state.doc_id).map(|doc| &doc.sidecar);
        let mut rows: Vec<Element<'a, Message>> =
            Vec::with_capacity(atproto_pubs.len() + substack_pubs.len());

        for (idx, pub_rec) in atproto_pubs.iter().enumerate() {
            let is_update = sidecar.is_some_and(|s| s.published_posts.contains_key(&pub_rec.at_uri));
            let result = state
                .results
                .iter()
                .find(|r| r.publication_uri == pub_rec.at_uri);
            rows.push(self.view_atproto_publication_row(
                AtprotoRowView {
                    idx,
                    pub_rec,
                    is_update,
                    result,
                },
                state,
                p,
            ));
        }

        for (offset, pub_rec) in substack_pubs.iter().enumerate() {
            let idx = atproto_pubs.len() + offset;
            let is_update = sidecar.is_some_and(|s| s.substack_drafts.contains_key(&pub_rec.url));
            let result = state
                .substack_results
                .iter()
                .find(|r| r.target_id == pub_rec.id);
            rows.push(self.view_substack_publication_row(
                SubstackRowView {
                    idx,
                    pub_rec,
                    is_update,
                    result,
                },
                state,
                p,
            ));
        }

        let list_card = scrollable(kit::grouped_card(rows, p)).height(Length::Shrink);
        kit::topic_section(
            "Publications",
            container(list_card).max_height(260.0),
            p,
        )
    }

    fn view_empty_publications_card(&self, p: ThemePalette) -> Element<'_, Message> {
        let empty_body = row![
            column![
                text("No publications found")
                    .size(12.5)
                    .color(kit::rgba(p.ink)),
                text("Create a standard.site publication, connect Substack, or refresh your account.")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(2)
            .width(Length::Fill),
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

        kit::topic_section(
            "Publications",
            kit::grouped_card(vec![empty_body.into()], p),
            p,
        )
    }

    fn view_atproto_publication_row<'a>(
        &'a self,
        item: AtprotoRowView<'a>,
        state: &'a PublishDialogState,
        p: ThemePalette,
    ) -> Element<'a, Message> {
        let AtprotoRowView {
            idx,
            pub_rec,
            is_update,
            result,
        } = item;
        let status = result.map(|res| {
            let was_existing = state.pre_existing_uris.contains(&pub_rec.at_uri);
            match &res.outcome {
                Ok(_) => (
                    if was_existing {
                        "Updated".to_owned()
                    } else {
                        "Published".to_owned()
                    },
                    p.accent,
                ),
                Err(err) => (err.clone(), p.spell_error),
            }
        });
        let trailing = pub_rec.format_inferred_by_fallback.then(|| {
            let uri_for_fmt = pub_rec.at_uri.clone();
            let formats = PublicationFormat::all().map(PublicationFormatChoice);
            container(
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
            .id(Id::from(format!("publish-pub-format-{idx}")))
            .into()
        });
        let subtitle = format!(
            "{} · {}",
            pub_rec.url,
            pub_rec.effective_format().display_name()
        );
        let icon_el = self.view_publication_icon(Some(&pub_rec.at_uri), p);
        build_publish_row(
            PublishRowParts {
                idx,
                target_id: &pub_rec.at_uri,
                name: &pub_rec.name,
                subtitle,
                is_checked: state.checked_uris.contains(&pub_rec.at_uri),
                is_update,
                status,
                icon_el,
                trailing,
            },
            p,
        )
    }

    fn view_substack_publication_row<'a>(
        &'a self,
        item: SubstackRowView<'a>,
        state: &'a PublishDialogState,
        p: ThemePalette,
    ) -> Element<'a, Message> {
        let SubstackRowView {
            idx,
            pub_rec,
            is_update,
            result,
        } = item;
        let status = result.map(|res| {
            let was_existing = state.pre_existing_uris.contains(&pub_rec.id);
            match &res.outcome {
                Ok(_) => (
                    if was_existing {
                        "Draft updated".to_owned()
                    } else {
                        "Draft ready".to_owned()
                    },
                    p.accent,
                ),
                Err(err) => (err.clone(), p.spell_error),
            }
        });
        let subtitle = format!("{} · Substack draft", pub_rec.url);
        let icon_el = self.view_publication_icon(None, p);
        build_publish_row(
            PublishRowParts {
                idx,
                target_id: &pub_rec.id,
                name: &pub_rec.name,
                subtitle,
                is_checked: state.checked_uris.contains(&pub_rec.id),
                is_update,
                status,
                icon_el,
                trailing: None,
            },
            p,
        )
    }

    fn view_publication_icon(
        &self,
        at_uri: Option<&str>,
        p: ThemePalette,
    ) -> Element<'_, Message> {
        let inner: Element<'_, Message> = if let Some(handle) =
            at_uri.and_then(|u| self.atproto_ui.icon_handles.get(u))
        {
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

struct PublishRowParts<'a> {
    idx: usize,
    target_id: &'a str,
    name: &'a str,
    subtitle: String,
    is_checked: bool,
    is_update: bool,
    status: Option<(String, [f32; 4])>,
    icon_el: Element<'a, Message>,
    trailing: Option<Element<'a, Message>>,
}

fn build_publish_row<'a>(parts: PublishRowParts<'a>, p: ThemePalette) -> Element<'a, Message> {
    let PublishRowParts {
        idx,
        target_id,
        name,
        subtitle,
        is_checked,
        is_update,
        status,
        icon_el,
        trailing,
    } = parts;
    let uri_for_toggle = target_id.to_owned();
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

    let mut name_row = row![text(name).size(12.5).color(kit::rgba(p.ink))]
        .spacing(6)
        .align_y(Alignment::Center);
    if is_update {
        name_row = name_row.push(kit::token_badge(
            "Update",
            kit::rgba(p.selection),
            kit::rgba(p.accent),
        ));
    }

    let mut info_col = column![
        name_row,
        text(subtitle).size(11.0).color(kit::rgba(p.muted_ink)),
    ]
    .spacing(2)
    .width(Length::Fill);

    if let Some((msg_text, col)) = status {
        info_col = info_col.push(text(msg_text).size(10.5).color(kit::rgba(col)));
    }

    let mut row_content = row![check_el, icon_el, info_col]
        .spacing(10)
        .align_y(Alignment::Center);
    if let Some(extra) = trailing {
        row_content = row_content.push(extra);
    }

    container(row_content)
        .id(Id::from(format!("publish-pub-row-{idx}")))
        .width(Length::Fill)
        .into()
}

fn view_substack_fallback_notice<'a>(
    state: &'a PublishDialogState,
    p: ThemePalette,
) -> Option<Element<'a, Message>> {
    let notice = state.substack_notice.as_deref()?;
    let has_checked_substack = state
        .checked_uris
        .iter()
        .any(|id| parse_substack_target_id(id).is_some());
    if !has_checked_substack {
        return None;
    }
    Some(
        container(text(notice).size(11.0).color(kit::rgba(p.muted_ink)))
            .id(Id::new(PUBLISH_SUBSTACK_NOTICE_ID))
            .width(Length::Fill)
            .padding([7, 10])
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(p.code_bg))),
                border: Border {
                    color: kit::rgba(p.border),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            })
            .into(),
    )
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

struct AtprotoRowView<'a> {
    idx: usize,
    pub_rec: &'a ScannedPublication,
    is_update: bool,
    result: Option<&'a PublicationPublishResult>,
}

struct SubstackRowView<'a> {
    idx: usize,
    pub_rec: &'a SubstackPublication,
    is_update: bool,
    result: Option<&'a SubstackPublishOutcome>,
}
