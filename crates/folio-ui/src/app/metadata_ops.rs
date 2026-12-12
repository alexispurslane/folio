//! Singleton `DocumentMetadata` inline interactive form overlay, smart inference from
//! Author Settings / headings / filename / local date, and `text_editor` synchronization.

use super::{FolioApp, Message};
use crate::kit;
use crate::render_list::VisibleMetadataRect;
use crate::settings::AuthorProfile;
use crate::workspace::{DocId, PaneId};
use folio_core::{BlockData, DocumentBuffer, DocumentMetadata, DocumentMetadataField, EditOrigin};
use iced::widget::{Id, button, column, container, opaque, row, space, text, text_editor};
use iced::{Alignment, Background, Border, Element, Font, Length, Task};
use std::path::Path;

/// Widget ID for the pinned inline Document Metadata form card.
pub const METADATA_CARD_ID: &str = "document-metadata-card";

/// Widget ID for the `"Refresh inferred"` button inside the Document Metadata card.
pub const METADATA_REFRESH_BUTTON_ID: &str = "metadata-refresh-inferred";

pub const METADATA_FIELD_TITLE_ID: &str = "metadata-field-title";
pub const METADATA_FIELD_SUBTITLE_ID: &str = "metadata-field-subtitle";
pub const METADATA_FIELD_AUTHOR_ID: &str = "metadata-field-author";
pub const METADATA_FIELD_AFFILIATION_ID: &str = "metadata-field-affiliation";
pub const METADATA_FIELD_EMAIL_ID: &str = "metadata-field-email";
pub const METADATA_FIELD_ORCID_ID: &str = "metadata-field-orcid";
pub const METADATA_FIELD_WEBSITE_ID: &str = "metadata-field-website";
pub const METADATA_FIELD_DATE_ID: &str = "metadata-field-date";
pub const METADATA_FIELD_KEYWORDS_ID: &str = "metadata-field-keywords";
pub const METADATA_FIELD_ABSTRACT_ID: &str = "metadata-field-abstract";

/// User actions emitted by the inline interactive `DocumentMetadata` form card.
#[derive(Debug, Clone)]
pub enum MetadataAction {
    FieldChanged {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
        field: DocumentMetadataField,
        value: String,
    },
    AbstractAction {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
        action: text_editor::Action,
    },
    RefreshInferred {
        pane_id: PaneId,
        block_id: u64,
        block_idx: usize,
    },
}

/// Synchronized metadata snapshot and `text_editor::Content` backing the inline form card.
pub(super) struct MetadataAbstractCache {
    pub(super) block_id: u64,
    pub(super) doc_version: u64,
    pub(super) meta: DocumentMetadata,
    pub(super) content: text_editor::Content,
}

/// Returns today's local calendar date formatted as `YYYY-MM-DD`.
pub fn local_today_ymd() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Infers initial [`DocumentMetadata`] values from the document's headings, file path stem,
/// global [`AuthorProfile`] settings, and current `YYYY-MM-DD` date string.
pub fn infer_document_metadata(
    doc: &DocumentBuffer,
    path: Option<&Path>,
    author: &AuthorProfile,
    today_ymd: &str,
) -> DocumentMetadata {
    let title = infer_document_title(doc, path);
    DocumentMetadata {
        title,
        subtitle: String::new(),
        author: author.name.trim().to_owned(),
        affiliation: author.affiliation.trim().to_owned(),
        email: author.email.trim().to_owned(),
        orcid: author.orcid.trim().to_owned(),
        website: author.website.trim().to_owned(),
        date: today_ymd.trim().to_owned(),
        abstract_text: String::new(),
        keywords: String::new(),
    }
}

fn infer_document_title(doc: &DocumentBuffer, path: Option<&Path>) -> String {
    let mut first_any_heading: Option<String> = None;
    for (idx, _id, level) in doc.collect_heading_locs() {
        if folio_core::is_managed_bibliography_heading(doc, idx) {
            continue;
        }
        if let BlockData::Heading { text, .. } = &doc.block(idx).data {
            let trimmed = text.to_string().trim().to_owned();
            if trimmed.is_empty() {
                continue;
            }
            if level == 1 {
                return trimmed;
            }
            if first_any_heading.is_none() {
                first_any_heading = Some(trimmed);
            }
        }
    }
    if let Some(h) = first_any_heading {
        return h;
    }
    path.and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .map(|stem| {
            stem.replace(['-', '_'], " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

impl FolioApp {
    pub(super) fn today_ymd(&self) -> String {
        self.test_hooks.today_ymd_override
            .clone()
            .unwrap_or_else(local_today_ymd)
    }

    pub(super) fn infer_metadata_for_doc(
        &self,
        doc: &DocumentBuffer,
        doc_id: DocId,
    ) -> DocumentMetadata {
        let path = self
            .documents
            .get(&doc_id)
            .and_then(|open| open.path.as_deref());
        infer_document_metadata(doc, path, &self.settings.author, &self.today_ymd())
    }

    /// Ensures every open document with a `DocumentMetadata` block has a version-matched
    /// `text_editor::Content` for its multi-line Abstract box.
    pub(super) fn sync_metadata_abstract_editors(&mut self) {
        self.media.metadata_abstracts
            .retain(|doc_id, _| self.documents.contains_key(doc_id));
        let doc_ids: Vec<DocId> = self.documents.keys().copied().collect();
        for doc_id in doc_ids {
            let Some(open) = self.documents.get(&doc_id) else {
                continue;
            };
            let state = open.doc.read(|doc| {
                let idx = doc.metadata_block_index()?;
                let blk = doc.block(idx);
                let BlockData::DocumentMetadata(meta) = &blk.data else {
                    return None;
                };
                Some((blk.id, doc.version(), (**meta).clone()))
            });
            let Some((block_id, version, meta)) = state else {
                self.media.metadata_abstracts.remove(&doc_id);
                continue;
            };
            let up_to_date = self
                .media
                .metadata_abstracts
                .get(&doc_id)
                .is_some_and(|c| c.block_id == block_id && c.doc_version == version);
            if !up_to_date {
                let abstract_text = meta.abstract_text.clone();
                self.media.metadata_abstracts.insert(
                    doc_id,
                    MetadataAbstractCache {
                        block_id,
                        doc_version: version,
                        meta,
                        content: text_editor::Content::with_text(&abstract_text),
                    },
                );
            }
        }
    }

    pub(super) fn update_metadata_action(&mut self, action: MetadataAction) -> Task<Message> {
        match action {
            MetadataAction::FieldChanged {
                pane_id,
                block_id,
                block_idx,
                field,
                value,
            } => {
                self.apply_metadata_mutation(pane_id, block_id, block_idx, |meta, _doc, _id| {
                    meta.set_field(field, value);
                    true
                });
                Task::none()
            }
            MetadataAction::AbstractAction {
                pane_id,
                block_id,
                block_idx,
                action: ed_action,
            } => {
                self.apply_metadata_abstract_action(pane_id, block_id, block_idx, ed_action);
                Task::none()
            }
            MetadataAction::RefreshInferred {
                pane_id,
                block_id,
                block_idx,
            } => {
                let author = self.settings.author.clone();
                let today = self.today_ymd();
                let path = self
                    .workspace
                    .active_tab_of(pane_id)
                    .and_then(|e| self.documents.get(&e.doc_id))
                    .and_then(|open| open.path.clone());
                let changed = self.apply_metadata_mutation(
                    pane_id,
                    block_id,
                    block_idx,
                    |meta, doc, _doc_id| {
                        let inferred =
                            infer_document_metadata(doc, path.as_deref(), &author, &today);
                        meta.fill_blank_from(&inferred)
                    },
                );
                self.status_toast = if changed {
                    "Filled blank metadata fields from document and Author settings".into()
                } else {
                    "All inferred metadata fields are already filled".into()
                };
                Task::none()
            }
        }
    }

    fn apply_metadata_mutation(
        &mut self,
        pane_id: PaneId,
        block_id: u64,
        hint_idx: usize,
        mutate: impl FnOnce(&mut DocumentMetadata, &DocumentBuffer, DocId) -> bool,
    ) -> bool {
        self.workspace.focused_pane = pane_id;
        let Some((doc_id, tab_arc)) = self.active_tab_entry_and_model(pane_id) else {
            return false;
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return false;
        };
        let doc_handle = open.doc.clone();
        let next_payload = doc_handle.read(|doc| {
            let idx = doc.block_index_by_id(block_id, Some(hint_idx))?;
            let BlockData::DocumentMetadata(cur) = &doc.block(idx).data else {
                return None;
            };
            let mut next = (**cur).clone();
            if !mutate(&mut next, doc, doc_id) {
                return None;
            }
            Some((idx, next))
        });
        let Some((idx, next)) = next_payload else {
            return false;
        };
        let changed = if let Ok(mut tab) = tab_arc.lock() {
            let cur = tab.session.cursor;
            let did = doc_handle.edit(EditOrigin::User, |doc| {
                doc.update_document_metadata(idx, next, cur)
            });
            if did {
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            }
            did
        } else {
            false
        };
        if changed {
            self.mark_document_dirty(doc_id);
            self.refresh_active_doc_map();
            self.sync_metadata_abstract_editors();
        }
        changed
    }

    fn apply_metadata_abstract_action(
        &mut self,
        pane_id: PaneId,
        block_id: u64,
        hint_idx: usize,
        ed_action: text_editor::Action,
    ) {
        self.workspace.focused_pane = pane_id;
        let Some((doc_id, tab_arc)) = self.active_tab_entry_and_model(pane_id) else {
            return;
        };
        self.sync_metadata_abstract_editors();
        let Some(cache) = self.media.metadata_abstracts.get_mut(&doc_id) else {
            return;
        };
        let is_edit = ed_action.is_edit();
        cache.content.perform(ed_action);
        if !is_edit {
            return;
        }
        let next_abstract = cache.content.text().replace("\r\n", "\n");
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let doc_handle = open.doc.clone();
        let (changed, new_version) = if let Ok(mut tab) = tab_arc.lock() {
            let cur = tab.session.cursor;
            let res = doc_handle.edit(EditOrigin::User, |doc| {
                let Some(idx) = doc.block_index_by_id(block_id, Some(hint_idx)) else {
                    return (false, doc.version());
                };
                let BlockData::DocumentMetadata(cur_meta) = &doc.block(idx).data else {
                    return (false, doc.version());
                };
                let mut next = (**cur_meta).clone();
                next.abstract_text = next_abstract;
                let did = doc.update_document_metadata(idx, next, cur);
                (did, doc.version())
            });
            if res.0 {
                tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
            }
            res
        } else {
            return;
        };
        if let Some(cache) = self.media.metadata_abstracts.get_mut(&doc_id) {
            cache.doc_version = new_version;
            cache.meta.abstract_text = cache.content.text().replace("\r\n", "\n");
        }
        if changed {
            self.mark_document_dirty(doc_id);
            self.refresh_active_doc_map();
        }
    }

    /// Renders the pinned interactive Document Metadata form card inside `metadata_layer`.
    pub(super) fn view_metadata_form_overlay<'a>(
        &'a self,
        pane_id: PaneId,
        doc_id: DocId,
        rect: &VisibleMetadataRect,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let block_id = rect.block_id;
        let block_idx = rect.block_idx;
        let Some(cache) = self
            .media
            .metadata_abstracts
            .get(&doc_id)
            .filter(|c| c.block_id == block_id)
        else {
            return space::horizontal().width(0).height(0).into();
        };
        let meta = &cache.meta;
        let abstract_content = &cache.content;

        let refresh_btn = container(
            button(
                text("Refresh inferred")
                    .size(10.5)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.muted_ink)),
            )
            .padding([3, 8])
            .style(move |_, status| kit::secondary_button_style(status, p))
            .on_press(Message::Metadata(MetadataAction::RefreshInferred {
                pane_id,
                block_id,
                block_idx,
            })),
        )
        .id(Id::new(METADATA_REFRESH_BUTTON_ID));

        let header = row![
            text("DOCUMENT METADATA")
                .size(9.5)
                .font(Font {
                    weight: iced::font::Weight::Semibold,
                    ..Font::DEFAULT
                })
                .color(kit::rgba(p.muted_ink)),
            space::horizontal(),
            refresh_btn,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let abstract_box = text_editor(abstract_content)
            .id(Id::new(METADATA_FIELD_ABSTRACT_ID))
            .placeholder("Brief summary or abstract…")
            .wrapping(text::Wrapping::Word)
            .height(Length::Fixed(54.0))
            .size(11.5)
            .padding([5, 8])
            .style(move |_, status| kit::text_editor_style(status, p))
            .on_action(move |action| {
                Message::Metadata(MetadataAction::AbstractAction {
                    pane_id,
                    block_id,
                    block_idx,
                    action,
                })
            });

        let row_abstract = column![
            text("Abstract").size(10.0).color(kit::rgba(p.muted_ink)),
            abstract_box,
        ]
        .spacing(2)
        .width(Length::Fill);

        let fields_col =
            view_metadata_field_rows(pane_id, block_id, block_idx, meta, p);

        let card_body = column![
            header,
            kit::hairline_h(p.border),
            fields_col,
            row_abstract,
        ]
        .spacing(6)
        .width(Length::Fill);

        let card_bg = p.chrome_bg;
        let card = container(card_body)
            .id(Id::new(METADATA_CARD_ID))
            .width(Length::Fixed(rect.width))
            .height(Length::Fixed(rect.height))
            .padding([10, 14])
            .style(move |_| container::Style {
                background: Some(Background::Color(kit::rgba(card_bg))),
                border: Border {
                    color: kit::rgba(p.border),
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            });

        opaque(card)
    }
}

fn view_metadata_field_rows<'a>(
    pane_id: PaneId,
    block_id: u64,
    block_idx: usize,
    meta: &'a DocumentMetadata,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let field = |label: &'static str,
                 id_str: &'static str,
                 ph: &'static str,
                 val: &'a str,
                 f: DocumentMetadataField|
     -> Element<'a, Message> {
        let input = kit::text_field(
            ph,
            val,
            move |value| {
                Message::Metadata(MetadataAction::FieldChanged {
                    pane_id,
                    block_id,
                    block_idx,
                    field: f,
                    value,
                })
            },
            p,
        )
        .id(Id::new(id_str))
        .size(12.0)
        .padding([4, 8]);
        column![
            text(label).size(10.0).color(kit::rgba(p.muted_ink)),
            input,
        ]
        .spacing(2)
        .width(Length::Fill)
        .into()
    };

    let row_title_date = row![
        container(field(
            "Title",
            METADATA_FIELD_TITLE_ID,
            "Document title",
            &meta.title,
            DocumentMetadataField::Title,
        ))
        .width(Length::FillPortion(3)),
        container(field(
            "Date",
            METADATA_FIELD_DATE_ID,
            "YYYY-MM-DD",
            &meta.date,
            DocumentMetadataField::Date,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_subtitle = field(
        "Subtitle",
        METADATA_FIELD_SUBTITLE_ID,
        "Optional subtitle",
        &meta.subtitle,
        DocumentMetadataField::Subtitle,
    );

    let row_author_affil = row![
        container(field(
            "Author",
            METADATA_FIELD_AUTHOR_ID,
            "Author name",
            &meta.author,
            DocumentMetadataField::Author,
        ))
        .width(Length::FillPortion(1)),
        container(field(
            "Affiliation",
            METADATA_FIELD_AFFILIATION_ID,
            "University, lab, or publication",
            &meta.affiliation,
            DocumentMetadataField::Affiliation,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_email_orcid = row![
        container(field(
            "Email",
            METADATA_FIELD_EMAIL_ID,
            "name@example.org",
            &meta.email,
            DocumentMetadataField::Email,
        ))
        .width(Length::FillPortion(1)),
        container(field(
            "ORCID",
            METADATA_FIELD_ORCID_ID,
            "0000-0000-0000-0000",
            &meta.orcid,
            DocumentMetadataField::Orcid,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    let row_web_keywords = row![
        container(field(
            "Website",
            METADATA_FIELD_WEBSITE_ID,
            "https://example.org",
            &meta.website,
            DocumentMetadataField::Website,
        ))
        .width(Length::FillPortion(1)),
        container(field(
            "Keywords",
            METADATA_FIELD_KEYWORDS_ID,
            "comma-separated keywords",
            &meta.keywords,
            DocumentMetadataField::Keywords,
        ))
        .width(Length::FillPortion(1)),
    ]
    .spacing(10)
    .width(Length::Fill);

    column![
        row_title_date,
        row_subtitle,
        row_author_affil,
        row_email_orcid,
        row_web_keywords,
    ]
    .spacing(6)
    .width(Length::Fill)
    .into()
}
