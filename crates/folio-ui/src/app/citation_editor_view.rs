//! Responsive Citation Editor modal (`ActiveOverlay::CitationEditor`), extracted from
//! `overlays.rs` to keep module boundaries small and adapt multi-column rows for mobile screens.

use super::widgets::truncate;
use super::{CitationEditorState, FolioApp, Message};
use crate::kit;
use folio_cite::CitationKind;
use iced::widget::{Id, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Length};

impl FolioApp {
    pub(super) fn view_citation_editor_modal<'a>(
        &'a self,
        ed: &'a CitationEditorState,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(580.0);
        let pad = resp.modal_padding();
        let stacked = card_w < 500.0;
        let max_card_h = (resp.window_size.height - 16.0).max(180.0);
        let spacing: f32 = if resp.is_short_height() { 8.0 } else { 10.0 };
        let max_fields_h =
            (max_card_h - f32::from(pad) * 2.0 - 4.0 * spacing - 96.0).max(60.0);

        let enrich_label = if ed.enriching {
            if stacked { "Fetching…" } else { "Fetching DOI / URL…" }
        } else if stacked {
            "Enrich"
        } else {
            "Enrich from DOI / URL"
        };
        let url_limit = if stacked { 32 } else { 68 };

        let body = column![
            row![
                container(
                    column![
                        text(format!("Edit citation @{}", ed.cite_key))
                            .size(if stacked { 13.5 } else { 15.0 })
                            .wrapping(text::Wrapping::None)
                            .color(kit::rgba(p.ink)),
                        text(truncate(&ed.url, url_limit))
                            .size(11.0)
                            .wrapping(text::Wrapping::None)
                            .color(kit::rgba(p.muted_ink)),
                    ]
                    .spacing(2),
                )
                .width(Length::Fill)
                .clip(true),
                kit::subtle_button("Close", Message::CloseCitationEditor, p),
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            kit::hairline_h(p.border),
            container(
                scrollable(self.view_citation_editor_fields(ed, stacked)).height(Length::Shrink),
            )
            .width(Length::Fill)
            .max_height(max_fields_h),
            kit::hairline_h(p.border),
            row![
                kit::subtle_button(enrich_label, Message::EnrichFromEditor, p),
                space::horizontal(),
                kit::secondary_button("Cancel", Message::CloseCitationEditor, p),
                kit::primary_button("Save changes", Message::SaveCitationEditor, p),
            ]
            .spacing(if stacked { 6 } else { 8 })
            .align_y(Alignment::Center),
        ]
        .spacing(spacing);

        let card = container(body)
            .id(Id::new(super::CITATION_EDITOR_MODAL_ID))
            .width(Length::Fixed(card_w))
            .max_height(max_card_h)
            .padding(pad)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.24,
            self.motion.modal_appear.value(),
            Message::CloseCitationEditor,
        )
    }

    fn view_citation_editor_fields<'a>(
        &'a self,
        ed: &'a CitationEditorState,
        stacked: bool,
    ) -> Element<'a, Message> {
        let p = self.active_theme().palette();
        let kinds = CitationKind::all();

        let title_field = kit::labeled_field(
            "Title",
            kit::text_field(
                "Article, paper, book, or page title",
                &ed.title,
                Message::EditorTitleChanged,
                p,
            )
            .id(Id::new("citation-editor-title"))
            .on_submit(Message::SaveCitationEditor),
            p,
        );

        let authors_field = kit::labeled_field(
            "Authors (separate multiple with ;)",
            kit::text_field(
                "Knuth, Donald E.; Plass, Michael F.",
                &ed.authors,
                Message::EditorAuthorsChanged,
                p,
            )
            .on_submit(Message::SaveCitationEditor),
            p,
        );

        let source_type_field = kit::labeled_field(
            "Source type",
            kit::dropdown(
                kinds,
                Some(ed.entry_type),
                Message::EditorEntryTypeSelected,
                p,
            ),
            p,
        );
        let pub_date_field = kit::labeled_field(
            "Published date",
            kit::text_field("YYYY-MM-DD", &ed.date, Message::EditorDateChanged, p)
                .on_submit(Message::SaveCitationEditor),
            p,
        );
        let accessed_field = kit::labeled_field(
            "Accessed date",
            kit::text_field(
                "YYYY-MM-DD",
                &ed.accessed_at,
                Message::EditorAccessedChanged,
                p,
            )
            .on_submit(Message::SaveCitationEditor),
            p,
        );

        let type_and_dates: Element<'a, Message> = if stacked {
            column![
                source_type_field,
                row![
                    container(pub_date_field).width(Length::FillPortion(1)),
                    container(accessed_field).width(Length::FillPortion(1)),
                ]
                .spacing(8),
            ]
            .spacing(8)
            .into()
        } else {
            row![
                container(source_type_field).width(Length::FillPortion(5)),
                container(pub_date_field).width(Length::FillPortion(4)),
                container(accessed_field).width(Length::FillPortion(4)),
            ]
            .spacing(8)
            .into()
        };

        let container_field = kit::labeled_field(
            "Journal / Proceedings / Book",
            kit::text_field(
                "Container title (optional)",
                &ed.container_title,
                Message::EditorContainerChanged,
                p,
            )
            .on_submit(Message::SaveCitationEditor),
            p,
        );
        let publisher_field = kit::labeled_field(
            "Publisher / Site",
            kit::text_field(
                "Publisher or site name",
                &ed.publisher,
                Message::EditorPublisherChanged,
                p,
            )
            .on_submit(Message::SaveCitationEditor),
            p,
        );
        let container_and_pub: Element<'a, Message> = if stacked {
            column![container_field, publisher_field].spacing(8).into()
        } else {
            row![
                container(container_field).width(Length::FillPortion(6)),
                container(publisher_field).width(Length::FillPortion(5)),
            ]
            .spacing(8)
            .into()
        };

        let locator_and_doi = view_citation_locator_fields(ed, stacked, p);

        let work_section = kit::topic_section(
            "Work",
            kit::grouped_card(vec![title_field, authors_field, type_and_dates], p),
            p,
        );
        let pub_section = kit::topic_section(
            "Publication",
            kit::grouped_card(vec![container_and_pub, locator_and_doi], p),
            p,
        );

        column![work_section, pub_section].spacing(14).into()
    }
}

fn view_citation_locator_fields<'a>(
    ed: &'a CitationEditorState,
    stacked: bool,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let vol_field = kit::labeled_field(
        "Volume",
        kit::text_field("42", &ed.volume, Message::EditorVolumeChanged, p)
            .on_submit(Message::SaveCitationEditor),
        p,
    );
    let issue_field = kit::labeled_field(
        "Issue",
        kit::text_field("3", &ed.issue, Message::EditorIssueChanged, p)
            .on_submit(Message::SaveCitationEditor),
        p,
    );
    let pages_field = kit::labeled_field(
        "Pages",
        kit::text_field("112-128", &ed.pages, Message::EditorPagesChanged, p)
            .on_submit(Message::SaveCitationEditor),
        p,
    );
    let doi_field = kit::labeled_field(
        "DOI",
        kit::text_field("10.1145/...", &ed.doi, Message::EditorDoiChanged, p)
            .on_submit(Message::SaveCitationEditor),
        p,
    );

    if stacked {
        column![
            row![
                container(vol_field).width(Length::FillPortion(1)),
                container(issue_field).width(Length::FillPortion(1)),
            ]
            .spacing(8),
            row![
                container(pages_field).width(Length::FillPortion(2)),
                container(doi_field).width(Length::FillPortion(3)),
            ]
            .spacing(8),
        ]
        .spacing(8)
        .into()
    } else {
        row![
            container(vol_field).width(Length::FillPortion(2)),
            container(issue_field).width(Length::FillPortion(2)),
            container(pages_field).width(Length::FillPortion(3)),
            container(doi_field).width(Length::FillPortion(5)),
        ]
        .spacing(8)
        .into()
    }
}
