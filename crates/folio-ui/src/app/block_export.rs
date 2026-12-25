//! Upper-right hover export trigger and dropdown menu for Table (CSV / Excel `.xlsx`)
//! and Bibliography (all supported citation formats) blocks.

use super::{ActiveOverlay, FolioApp, Message};
use crate::kit;
use crate::render_list::VisibleBlockRect;
use crate::workspace::{DocId, PaneId};
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationKind, FormattedBibEntry,
    FormattedDocumentCitations, SourceKind, export_bibliography_html, export_bibliography_markdown,
    export_bibliography_plain_text, export_bibtex, export_csl_json, export_hayagriva_yaml,
};
use folio_core::{BlockData, table_to_csv, table_to_xlsx};
use iced::widget::{Id, button, column, container, pin, row, space, text};
use iced::{Alignment, Color, Element, Length, Shadow, Task, Vector};
use std::path::Path;

/// Iced widget ID for the upper-right hover "Export" trigger button.
pub const BLOCK_EXPORT_TRIGGER_ID: &str = "block-export-trigger";
/// Iced widget ID for the open upper-right export format dropdown card.
pub const BLOCK_EXPORT_DROPDOWN_ID: &str = "block-export-dropdown";

const TRIGGER_W_EST: f32 = 84.0;
const TABLE_DROPDOWN_W: f32 = 196.0;
const BIB_DROPDOWN_W: f32 = 212.0;

/// Block class whose upper-right hover button opens an export format dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockExportKind {
    Table,
    Bibliography,
}

/// Export formats offered by the Table block hover dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableExportFormat {
    Csv,
    Xlsx,
}

impl TableExportFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::Csv => "Save as CSV (.csv)",
            Self::Xlsx => "Save as Excel (.xlsx)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Xlsx => "xlsx",
        }
    }

    pub fn filter_name(self) -> &'static str {
        match self {
            Self::Csv => "CSV Spreadsheet",
            Self::Xlsx => "Excel Workbook",
        }
    }
}

/// Export formats offered by the Bibliography block hover dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BibExportFormat {
    Bibtex,
    CslJson,
    HayagrivaYaml,
    Markdown,
    Html,
    PlainText,
}

impl BibExportFormat {
    pub const ALL: [Self; 6] = [
        Self::Bibtex,
        Self::CslJson,
        Self::HayagrivaYaml,
        Self::Markdown,
        Self::Html,
        Self::PlainText,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bibtex => "BibTeX (.bib)",
            Self::CslJson => "CSL-JSON (.json)",
            Self::HayagrivaYaml => "Hayagriva YAML (.yaml)",
            Self::Markdown => "Markdown (.md)",
            Self::Html => "HTML (.html)",
            Self::PlainText => "Plain Text (.txt)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Bibtex => "bib",
            Self::CslJson => "json",
            Self::HayagrivaYaml => "yaml",
            Self::Markdown => "md",
            Self::Html => "html",
            Self::PlainText => "txt",
        }
    }

    pub fn filter_name(self) -> &'static str {
        match self {
            Self::Bibtex => "BibTeX",
            Self::CslJson => "CSL-JSON",
            Self::HayagrivaYaml => "Hayagriva YAML",
            Self::Markdown => "Markdown",
            Self::Html => "HTML",
            Self::PlainText => "Plain Text",
        }
    }
}

/// Messages emitted by the Table and Bibliography upper-right export trigger and dropdown.
#[derive(Debug, Clone)]
pub enum BlockExportAction {
    Open {
        pane_id: PaneId,
        block_idx: usize,
        kind: BlockExportKind,
        right_x: f32,
        top_y: f32,
    },
    Close,
    ExportTable {
        pane_id: PaneId,
        block_idx: usize,
        format: TableExportFormat,
    },
    ExportBibliography {
        pane_id: PaneId,
        format: BibExportFormat,
    },
}

/// State of an open upper-right Table or Bibliography export dropdown.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BlockExportMenuState {
    pub(super) pane_id: PaneId,
    pub(super) block_idx: usize,
    pub(super) kind: BlockExportKind,
    pub(super) right_x: f32,
    pub(super) top_y: f32,
}

impl FolioApp {
    /// Returns `true` when the upper-right Table or Bibliography export dropdown is open.
    pub fn is_block_export_menu_open(&self) -> bool {
        matches!(self.overlay, ActiveOverlay::BlockExportMenu(_))
    }

    fn doc_id_for_pane(&self, pane_id: PaneId) -> Option<DocId> {
        self.workspace.active_tab_of(pane_id).map(|t| t.doc_id)
    }

    fn serialize_table_block(
        &self,
        pane_id: PaneId,
        block_idx: usize,
        format: TableExportFormat,
    ) -> Result<Vec<u8>, String> {
        let doc_id = self
            .doc_id_for_pane(pane_id)
            .ok_or_else(|| "No active document in pane".to_owned())?;
        let open = self
            .documents
            .get(&doc_id)
            .ok_or_else(|| "Document not found".to_owned())?;
        let (headers, rows) = open.doc.read(|doc| {
            if block_idx >= doc.block_count() {
                return Err("Table block index out of range".to_owned());
            }
            match &doc.block(block_idx).data {
                BlockData::Table { headers, rows, .. } => Ok((headers.clone(), rows.clone())),
                _ => Err("Target block is not a table".to_owned()),
            }
        })?;
        Ok(match format {
            TableExportFormat::Csv => table_to_csv(&headers, &rows).into_bytes(),
            TableExportFormat::Xlsx => table_to_xlsx(&headers, &rows),
        })
    }

    /// Exports one `BlockData::Table` block in `pane_id` to `path` as CSV or `.xlsx`.
    pub fn export_table_block_to_path(
        &self,
        pane_id: PaneId,
        block_idx: usize,
        format: TableExportFormat,
        path: &Path,
    ) -> Result<(), String> {
        let bytes = self.serialize_table_block(pane_id, block_idx, format)?;
        folio_core::vfs::write(path, &bytes).map_err(|e| e.to_string())
    }

    fn resolve_bibliography_export_inputs(
        &self,
        doc_id: DocId,
    ) -> Result<(Vec<BookmarkCitation>, FormattedDocumentCitations, String), String> {
        let open = self
            .documents
            .get(&doc_id)
            .ok_or_else(|| "Document not found".to_owned())?;
        let mut records = self.citation_records_for_doc(doc_id);
        let cite_out = self.services.citation_cache.doc_output(doc_id.0);
        let mut formatted = cite_out.formatted.clone();

        if formatted.entries.is_empty() || records.is_empty() {
            let fallback_entries: Vec<(String, String)> = open.doc.read(|doc| {
                doc.iter_blocks(0..doc.block_count())
                    .filter_map(|b| match &b.data {
                        BlockData::BibliographyEntry { cite_key, text } => {
                            Some((cite_key.clone(), text.to_string()))
                        }
                        _ => None,
                    })
                    .collect()
            });

            if formatted.entries.is_empty() && !fallback_entries.is_empty() {
                formatted = FormattedDocumentCitations {
                    placement: BibliographyPlacement::Bibliography,
                    heading_title: "Works Cited".to_owned(),
                    managed_markdown: String::new(),
                    inline_labels: Vec::new(),
                    inline_markdown_labels: Vec::new(),
                    entries: fallback_entries
                        .iter()
                        .enumerate()
                        .map(|(idx, (cite_key, line))| FormattedBibEntry {
                            cite_key: cite_key.clone(),
                            number: idx + 1,
                            formatted_text: line.clone(),
                            formatted_markdown: line.clone(),
                        })
                        .collect(),
                };
            }

            if records.is_empty() && !fallback_entries.is_empty() {
                records = fallback_entries
                    .into_iter()
                    .enumerate()
                    .map(|(idx, (cite_key, line))| BookmarkCitation {
                        id: (idx + 1) as i64,
                        cite_key,
                        title: line,
                        url: String::new(),
                        folder: String::new(),
                        firefox_tags: Vec::new(),
                        authors: Vec::new(),
                        date: None,
                        publisher: None,
                        doi: None,
                        entry_type: CitationKind::Webpage,
                        container_title: None,
                        volume: None,
                        issue: None,
                        pages: None,
                        accessed_at: String::new(),
                        enriched: false,
                        used_in_docs: Vec::new(),
                        is_bookmark: false,
                        visit_count: 0,
                        last_visit_secs: 0,
                        frecency: 0,
                        source: SourceKind::Bookmark,
                    })
                    .collect();
            }
        }

        let heading = if formatted.heading_title.is_empty() {
            format!("{} — Bibliography", open.title)
        } else {
            formatted.heading_title.clone()
        };
        Ok((records, formatted, heading))
    }

    fn serialize_bibliography(
        &self,
        pane_id: PaneId,
        format: BibExportFormat,
    ) -> Result<Vec<u8>, String> {
        let doc_id = self
            .doc_id_for_pane(pane_id)
            .ok_or_else(|| "No active document in pane".to_owned())?;
        let (records, formatted, title) = self.resolve_bibliography_export_inputs(doc_id)?;
        let content = match format {
            BibExportFormat::Bibtex => export_bibtex(&records),
            BibExportFormat::CslJson => export_csl_json(&records),
            BibExportFormat::HayagrivaYaml => export_hayagriva_yaml(&records),
            BibExportFormat::Markdown => export_bibliography_markdown(&formatted),
            BibExportFormat::Html => export_bibliography_html(&formatted, &title),
            BibExportFormat::PlainText => export_bibliography_plain_text(&formatted),
        };
        Ok(content.into_bytes())
    }

    /// Exports the bibliography of the document in `pane_id` to `path` in `format`.
    pub fn export_bibliography_to_path(
        &self,
        pane_id: PaneId,
        format: BibExportFormat,
        path: &Path,
    ) -> Result<(), String> {
        let bytes = self.serialize_bibliography(pane_id, format)?;
        folio_core::vfs::write(path, &bytes).map_err(|e| e.to_string())
    }

    pub(super) fn update_block_export(&mut self, action: BlockExportAction) -> Task<Message> {
        match action {
            BlockExportAction::Open {
                pane_id,
                block_idx,
                kind,
                right_x,
                top_y,
            } => {
                self.open_overlay(ActiveOverlay::BlockExportMenu(BlockExportMenuState {
                    pane_id,
                    block_idx,
                    kind,
                    right_x,
                    top_y,
                }));
                Task::none()
            }
            BlockExportAction::Close => {
                self.overlay.close_block_export_menu();
                self.focus_editor()
            }
            BlockExportAction::ExportTable {
                pane_id,
                block_idx,
                format,
            } => {
                self.overlay.close_block_export_menu();
                self.handle_export_table_action(pane_id, block_idx, format);
                self.focus_editor()
            }
            BlockExportAction::ExportBibliography { pane_id, format } => {
                self.overlay.close_block_export_menu();
                self.handle_export_bibliography_action(pane_id, format);
                self.focus_editor()
            }
        }
    }

    fn handle_export_table_action(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        format: TableExportFormat,
    ) {
        let default_name = format!("table.{}", format.ext());
        if crate::platform::uses_host_file_picker() {
            self.export_table_via_host(pane_id, block_idx, format, &default_name);
        } else {
            self.export_table_desktop_dialog(pane_id, block_idx, format, &default_name);
        }
    }

    fn export_table_desktop_dialog(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        format: TableExportFormat,
        default_name: &str,
    ) {
        #[cfg(all(
            not(target_arch = "wasm32"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(format.filter_name(), &[format.ext()])
            .set_file_name(default_name)
            .save_file()
        {
            match self.export_table_block_to_path(pane_id, block_idx, format, &path) {
                Ok(()) => self.status_toast = format!("Exported table to {}", path.display()),
                Err(e) => self.status_toast = format!("Table export failed: {e}"),
            }
        }
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        let _ = (pane_id, block_idx, format, default_name);
    }

    fn handle_export_bibliography_action(&mut self, pane_id: PaneId, format: BibExportFormat) {
        if let Some(doc_id) = self.doc_id_for_pane(pane_id) {
            self.ensure_citations_formatted_sync(doc_id);
        }
        let default_name = format!("bibliography.{}", format.ext());
        if crate::platform::uses_host_file_picker() {
            match self.serialize_bibliography(pane_id, format) {
                Ok(bytes) => {
                    crate::platform::trigger_save_or_export_bytes(
                        default_name.clone(),
                        "text/plain;charset=utf-8".to_owned(),
                        bytes,
                    );
                    self.status_toast = format!(
                        "Exported {} bibliography ({default_name})",
                        format.filter_name()
                    );
                }
                Err(e) => self.status_toast = format!("Bibliography export failed: {e}"),
            }
        } else {
            self.export_bibliography_desktop_dialog(pane_id, format, &default_name);
        }
    }

    fn export_bibliography_desktop_dialog(
        &mut self,
        pane_id: PaneId,
        format: BibExportFormat,
        default_name: &str,
    ) {
        #[cfg(all(
            not(target_arch = "wasm32"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(format.filter_name(), &[format.ext()])
            .set_file_name(default_name)
            .save_file()
        {
            match self.export_bibliography_to_path(pane_id, format, &path) {
                Ok(()) => {
                    self.status_toast = format!(
                        "Exported {} bibliography to {}",
                        format.filter_name(),
                        path.display()
                    );
                }
                Err(e) => self.status_toast = format!("Bibliography export failed: {e}"),
            }
        }
        #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
        let _ = (pane_id, format, default_name);
    }

    fn export_table_via_host(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
        format: TableExportFormat,
        default_name: &str,
    ) {
        let mime = match format {
            TableExportFormat::Csv => "text/csv;charset=utf-8",
            TableExportFormat::Xlsx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            }
        };
        match self.serialize_table_block(pane_id, block_idx, format) {
            Ok(bytes) => {
                crate::platform::trigger_save_or_export_bytes(
                    default_name.to_owned(),
                    mime.to_owned(),
                    bytes,
                );
                self.status_toast = format!("Exported table ({default_name})");
            }
            Err(e) => self.status_toast = format!("Table export failed: {e}"),
        }
    }

    fn is_block_cursor_active(&self, pane_id: PaneId, block_idx: usize) -> bool {
        self.workspace
            .active_tab_of(pane_id)
            .and_then(|e| self.tab_models.get(&e.tab_id))
            .is_some_and(|t| t.session.cursor.block == block_idx)
    }

    pub(super) fn view_block_export_trigger<'a>(
        &'a self,
        pane_id: PaneId,
        br: VisibleBlockRect,
        vp_h: f32,
        kind: BlockExportKind,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        // When a Table block is in active raw-edit mode, shift the trigger left of the
        // upper-right "Table" badge so both labels remain legible with no overlap.
        let right_inset =
            if kind == BlockExportKind::Table && self.is_block_cursor_active(pane_id, br.block_idx)
            {
                58.0
            } else {
                6.0
            };
        let right_x = br.x + br.width - right_inset;
        let btn_x = (right_x - TRIGGER_W_EST).max(br.x + 6.0);
        let top_y = (br.y + 6.0).clamp(8.0, (vp_h - 36.0).max(8.0));

        let label_row = row![
            text("Export")
                .size(11.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.ink)),
            crate::icons::icon_svg(
                crate::icons::CHEVRON_DOWN_SVG,
                12.5,
                kit::rgba(p.muted_ink),
            ),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let trigger = kit::with_id(
            BLOCK_EXPORT_TRIGGER_ID,
            button(label_row)
                .padding([4, 9])
                .style(move |_, status| button::Style {
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.16),
                        offset: Vector::new(0.0, 2.0),
                        blur_radius: 6.0,
                    },
                    ..kit::secondary_button_style(status, p)
                })
                .on_press(Message::BlockExport(BlockExportAction::Open {
                    pane_id,
                    block_idx: br.block_idx,
                    kind,
                    right_x,
                    top_y,
                })),
        );

        pin(iced::widget::opaque(trigger))
            .x(btn_x)
            .y(top_y)
            .into()
    }

    pub(super) fn view_block_export_dropdown<'a>(
        &'a self,
        menu: BlockExportMenuState,
        origin_x: f32,
        origin_y: f32,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let menu_w = match menu.kind {
            BlockExportKind::Table => TABLE_DROPDOWN_W,
            BlockExportKind::Bibliography => BIB_DROPDOWN_W,
        };

        let header = button(
            row![
                text("Export")
                    .size(11.5)
                    .wrapping(text::Wrapping::None)
                    .color(kit::rgba(p.accent)),
                space::horizontal(),
                crate::icons::icon_svg(
                    crate::icons::CHEVRON_UP_SVG,
                    12.5,
                    kit::rgba(p.accent),
                ),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .padding([5, 10])
        .style(move |_, status| kit::menu_row_style(status, p))
        .on_press(Message::BlockExport(BlockExportAction::Close));

        let mut items = column![header, kit::hairline_h(p.border)].spacing(2);
        match menu.kind {
            BlockExportKind::Table => {
                for (id, format) in [
                    ("block-export-csv", TableExportFormat::Csv),
                    ("block-export-xlsx", TableExportFormat::Xlsx),
                ] {
                    items = items.push(export_format_row(
                        id,
                        format.label(),
                        Message::BlockExport(BlockExportAction::ExportTable {
                            pane_id: menu.pane_id,
                            block_idx: menu.block_idx,
                            format,
                        }),
                        p,
                    ));
                }
            }
            BlockExportKind::Bibliography => {
                for format in BibExportFormat::ALL {
                    let id = match format {
                        BibExportFormat::Bibtex => "block-export-bib",
                        BibExportFormat::CslJson => "block-export-json",
                        BibExportFormat::HayagrivaYaml => "block-export-yaml",
                        BibExportFormat::Markdown => "block-export-md",
                        BibExportFormat::Html => "block-export-html",
                        BibExportFormat::PlainText => "block-export-txt",
                    };
                    items = items.push(export_format_row(
                        id,
                        format.label(),
                        Message::BlockExport(BlockExportAction::ExportBibliography {
                            pane_id: menu.pane_id,
                            format,
                        }),
                        p,
                    ));
                }
            }
        }

        let card = container(items)
            .id(Id::new(BLOCK_EXPORT_DROPDOWN_ID))
            .width(Length::Fixed(menu_w))
            .padding([4, 4])
            .style(move |_| kit::elevated_popover_surface(p));

        let win_x = origin_x + menu.right_x - menu_w;
        let win_y = origin_y + menu.top_y;
        crate::doc_widget::UnclampedPin::clamped(iced::widget::opaque(card), win_x, win_y, 8.0)
            .into()
    }
}

fn export_format_row<'a>(
    id: &'static str,
    label: &'static str,
    on_press: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    kit::with_id(
        id,
        button(
            text(label)
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.ink)),
        )
        .width(Length::Fill)
        .padding([6, 10])
        .style(move |_, status| kit::menu_row_style(status, p))
        .on_press(on_press),
    )
}
