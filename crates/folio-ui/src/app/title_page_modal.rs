//! Compact `TitlePageMeta` modal editor and unified active-document file export pipeline
//! (`.md`, `.bib`, `.json`, `.yaml`, `.html`, `.fountain`, `.fdx`, and Screenplay `.pdf`).

use super::{ActiveOverlay, FolioApp, Message};
use crate::kit;
use folio_cite::{
    export_bibtex, export_csl_json, export_hayagriva_yaml, export_html, export_markdown,
};
use folio_core::{EditOrigin, TitlePageMeta, export_fdx, export_fountain};
use folio_typo::{ScreenplayPdfOptions, export_screenplay_pdf};
use iced::widget::{Id, column, container, row, space, text};
use iced::{Alignment, Element, Length, Task};
use std::fs;
use std::path::Path;

/// Stable semantic widget ID for the Title Page Metadata modal card.
pub const TITLE_PAGE_MODAL_ID: &str = "title-page-modal";
/// Stable semantic widget ID for the primary Save button in the Title Page modal.
pub const TITLE_PAGE_SAVE_ID: &str = "title-page-save";
/// Stable semantic widget ID for the Clear button in the Title Page modal.
pub const TITLE_PAGE_CLEAR_ID: &str = "title-page-clear";

/// Identifies one editable field inside [`TitlePageEditorState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitlePageField {
    Title,
    Subtitle,
    Author,
    Credit,
    Draft,
    Date,
    Contact,
}

/// Ephemeral form state while editing a document's optional [`TitlePageMeta`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitlePageEditorState {
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub credit: String,
    pub draft: String,
    pub date: String,
    pub contact: String,
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

impl TitlePageEditorState {
    pub fn from_meta(meta: Option<&TitlePageMeta>) -> Self {
        let Some(tp) = meta else {
            return Self::default();
        };
        Self {
            title: tp.title.clone().unwrap_or_default(),
            subtitle: tp.subtitle.clone().unwrap_or_default(),
            author: tp.author.clone().unwrap_or_default(),
            credit: tp.credit.clone().unwrap_or_default(),
            draft: tp.draft.clone().unwrap_or_default(),
            date: tp.date.clone().unwrap_or_default(),
            contact: tp.contact.clone().unwrap_or_default(),
        }
    }

    pub fn to_meta(&self) -> Option<TitlePageMeta> {
        let meta = TitlePageMeta {
            title: non_empty_trimmed(&self.title),
            subtitle: non_empty_trimmed(&self.subtitle),
            author: non_empty_trimmed(&self.author),
            credit: non_empty_trimmed(&self.credit),
            draft: non_empty_trimmed(&self.draft),
            date: non_empty_trimmed(&self.date),
            contact: non_empty_trimmed(&self.contact),
        };
        (!meta.is_empty()).then_some(meta)
    }

    fn set_field(&mut self, field: TitlePageField, value: String) {
        match field {
            TitlePageField::Title => self.title = value,
            TitlePageField::Subtitle => self.subtitle = value,
            TitlePageField::Author => self.author = value,
            TitlePageField::Credit => self.credit = value,
            TitlePageField::Draft => self.draft = value,
            TitlePageField::Date => self.date = value,
            TitlePageField::Contact => self.contact = value,
        }
    }
}

/// Strips a recognized Folio, Markdown, or screenplay extension from `filename` cleanly.
pub(super) fn strip_document_extension(filename: &str) -> &str {
    for suffix in [".folio", ".markdown", ".md", ".fountain", ".fdx"] {
        if filename.len() > suffix.len() {
            let tail_start = filename.len() - suffix.len();
            if filename.is_char_boundary(tail_start)
                && filename[tail_start..].eq_ignore_ascii_case(suffix)
            {
                return &filename[..tail_start];
            }
        }
    }
    filename
}

fn export_format_label(ext: &str) -> &'static str {
    match ext {
        "md" => "Markdown",
        "bib" => "BibTeX",
        "json" => "CSL-JSON",
        "yaml" => "Hayagriva YAML",
        "html" => "HTML Essay",
        "fountain" => "Fountain",
        "fdx" => "Final Draft",
        "pdf" => "Screenplay PDF",
        _ => "Document",
    }
}

impl FolioApp {
    /// Returns `true` when the Title Page Metadata modal is open.
    pub fn is_title_page_editor_open(&self) -> bool {
        self.overlay.is_title_page_editor()
    }

    /// Returns a cloned copy of the active document's [`TitlePageMeta`], if present.
    pub fn active_doc_title_page(&self) -> Option<TitlePageMeta> {
        self.active_document()
            .and_then(|open| open.doc.read(|doc| doc.title_page().cloned()))
    }

    /// Exports the active document to `path` according to extension `ext` (`md`, `bib`, `json`,
    /// `yaml`, `html`, `fountain`, `fdx`, or `pdf`).
    pub fn export_active_document_to_path(&mut self, ext: &str, path: &Path) -> Result<(), String> {
        let Some(doc_id) = self.active_doc_id() else {
            return Err("No active document to export".into());
        };
        self.ensure_citations_formatted_sync(doc_id);
        let Some(open) = self.documents.get(&doc_id) else {
            return Err("Active document not found".into());
        };

        let doc_citations = self.active_document_citation_records();
        let cite_out = self.services.citation_cache.doc_output(doc_id.0);
        let ext_lower = ext.to_ascii_lowercase();
        let bytes: Vec<u8> = match ext_lower.as_str() {
            "md" => open
                .doc
                .read(|buf| export_markdown(buf, &cite_out.formatted))
                .into_bytes(),
            "bib" => export_bibtex(&doc_citations).into_bytes(),
            "json" => export_csl_json(&doc_citations).into_bytes(),
            "yaml" => export_hayagriva_yaml(&doc_citations).into_bytes(),
            "html" => open
                .doc
                .read(|buf| export_html(buf, &cite_out.formatted, &open.title))
                .into_bytes(),
            "fountain" => open.doc.read(export_fountain).into_bytes(),
            "fdx" => open.doc.read(|buf| export_fdx(buf, false)).into_bytes(),
            "pdf" => open
                .doc
                .read(|buf| export_screenplay_pdf(buf, &ScreenplayPdfOptions::default()).bytes),
            other => return Err(format!("Unsupported export format: .{other}")),
        };

        let label = export_format_label(&ext_lower);
        match fs::write(path, bytes) {
            Ok(()) => {
                self.status_toast = format!("Exported {label} to {}", path.display());
                Ok(())
            }
            Err(err) => {
                self.status_toast = format!("Export failed: {err}");
                Err(err.to_string())
            }
        }
    }

    pub(super) fn open_title_page_editor(&mut self) -> Task<Message> {
        let current = self.active_doc_title_page();
        let editor = TitlePageEditorState::from_meta(current.as_ref());
        self.open_overlay(ActiveOverlay::TitlePageEditor(Box::new(editor)));
        self.focus_chrome_input("title-page-title")
    }

    pub(super) fn update_title_page_field(
        &mut self,
        field: TitlePageField,
        value: String,
    ) -> Task<Message> {
        if let Some(ed) = self.overlay.as_title_page_editor_mut() {
            ed.set_field(field, value);
        }
        Task::none()
    }

    pub(super) fn save_title_page_editor(&mut self) -> Task<Message> {
        let next_meta = self
            .overlay
            .as_title_page_editor()
            .and_then(TitlePageEditorState::to_meta);
        self.apply_title_page_meta(next_meta, "Updated title page metadata")
    }

    pub(super) fn clear_title_page_metadata(&mut self) -> Task<Message> {
        self.apply_title_page_meta(None, "Cleared title page metadata")
    }

    fn apply_title_page_meta(
        &mut self,
        meta: Option<TitlePageMeta>,
        toast: &'static str,
    ) -> Task<Message> {
        self.overlay.close_title_page_editor();
        let Some(doc_id) = self.active_doc_id() else {
            return self.focus_editor();
        };
        if let Some(open) = self.documents.get(&doc_id) {
            let handle = open.doc.clone();
            handle.edit(EditOrigin::User, |buf| {
                buf.set_title_page(meta);
            });
            self.mark_document_dirty(doc_id);
            self.status_toast = toast.into();
        }
        self.focus_editor()
    }

    pub(super) fn view_title_page_modal<'a>(
        &'a self,
        ed: &'a TitlePageEditorState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();

        let header = row![
            column![
                text("Title Page Metadata")
                    .size(15.0)
                    .color(kit::rgba(p.ink)),
                text("Persisted in .folio, .md frontmatter, .fountain, .fdx, and Screenplay PDF")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(2),
            space::horizontal(),
            kit::subtle_button("Close", Message::CloseTitlePageEditor, p),
        ]
        .align_y(Alignment::Center);

        let fields = self.view_title_page_fields(ed);

        let footer = row![
            kit::with_id(
                TITLE_PAGE_CLEAR_ID,
                kit::subtle_button("Clear", Message::ClearTitlePage, p),
            ),
            space::horizontal(),
            kit::secondary_button("Cancel", Message::CloseTitlePageEditor, p),
            kit::with_id(
                TITLE_PAGE_SAVE_ID,
                kit::primary_button("Save title page", Message::SaveTitlePage, p),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let card = container(
            column![
                header,
                kit::hairline_h(p.border),
                fields,
                kit::hairline_h(p.border),
                footer,
            ]
            .spacing(10),
        )
        .id(Id::new(TITLE_PAGE_MODAL_ID))
        .width(Length::Fixed(540.0))
        .padding(20)
        .style(move |_| kit::elevated_popover_surface(p));

        kit::modal_dialog(
            card,
            self.window_outer_radius(),
            0.24,
            Message::CloseTitlePageEditor,
        )
    }

    fn view_title_page_fields<'a>(&'a self, ed: &'a TitlePageEditorState) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let make_field = |label: &'static str,
                          placeholder: &'static str,
                          value: &'a str,
                          field: TitlePageField,
                          id: &'static str| {
            kit::labeled_field(
                label,
                kit::text_field(
                    placeholder,
                    value,
                    move |v| Message::TitlePageFieldChanged(field, v),
                    p,
                )
                .id(Id::new(id))
                .on_submit(Message::SaveTitlePage),
                p,
            )
        };

        let credit_and_author = row![
            container(make_field(
                "Credit",
                "Written by",
                &ed.credit,
                TitlePageField::Credit,
                "title-page-credit",
            ))
            .width(Length::FillPortion(4)),
            container(make_field(
                "Author",
                "Writer name",
                &ed.author,
                TitlePageField::Author,
                "title-page-author",
            ))
            .width(Length::FillPortion(7)),
        ]
        .spacing(8);

        let draft_and_date = row![
            container(make_field(
                "Draft",
                "First Draft",
                &ed.draft,
                TitlePageField::Draft,
                "title-page-draft",
            ))
            .width(Length::FillPortion(6)),
            container(make_field(
                "Date",
                "YYYY-MM-DD",
                &ed.date,
                TitlePageField::Date,
                "title-page-date",
            ))
            .width(Length::FillPortion(5)),
        ]
        .spacing(8);

        column![
            make_field(
                "Title",
                "Document or screenplay title",
                &ed.title,
                TitlePageField::Title,
                "title-page-title",
            ),
            make_field(
                "Subtitle",
                "Optional subtitle or episode title",
                &ed.subtitle,
                TitlePageField::Subtitle,
                "title-page-subtitle",
            ),
            credit_and_author,
            draft_and_date,
            make_field(
                "Contact",
                "Email, agency, or phone",
                &ed.contact,
                TitlePageField::Contact,
                "title-page-contact",
            ),
        ]
        .spacing(8)
        .into()
    }
}
