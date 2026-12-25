//! Unified active-document file export pipeline (`.md`, `.bib`, `.json`, `.yaml`, `.html`,
//! `.fountain`, `.fdx`, and Screenplay `.pdf`) and filename extension helpers.

use super::FolioApp;
use folio_cite::{
    export_bibtex, export_csl_json, export_hayagriva_yaml, export_html, export_markdown,
};
use folio_core::{export_fdx, export_fountain};
use folio_typo::{ScreenplayPdfOptions, export_screenplay_pdf_with_fonts};
use std::path::Path;

/// Strips a recognized Markdown or screenplay extension from `filename` cleanly.
pub(super) fn strip_document_extension(filename: &str) -> &str {
    for suffix in [
        ".markdown",
        ".md",
        ".fountain",
        ".fadein",
        ".osf",
        ".fdx",
    ] {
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

fn export_format_mime(ext: &str) -> &'static str {
    match ext {
        "md" => "text/markdown;charset=utf-8",
        "bib" => "application/x-bibtex;charset=utf-8",
        "json" => "application/json;charset=utf-8",
        "yaml" => "application/yaml;charset=utf-8",
        "html" => "text/html;charset=utf-8",
        "fountain" => "text/plain;charset=utf-8",
        "fdx" => "application/xml;charset=utf-8",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

impl FolioApp {
    /// Serializes the active document in memory for export, returning
    /// `(suggested_filename, mime_type, raw_bytes)`.
    pub fn serialize_active_document_export(
        &mut self,
        ext: &str,
    ) -> Result<(String, &'static str, Vec<u8>), String> {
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
            "pdf" => {
                let courier_fonts = self
                    .services
                    .layout
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .fonts()
                    .courier_prime_pdf_fonts();
                let fonts_opt = (!courier_fonts.is_empty()).then_some(&courier_fonts);
                open.doc.read(|buf| {
                    export_screenplay_pdf_with_fonts(
                        buf,
                        &ScreenplayPdfOptions::default(),
                        fonts_opt,
                    )
                    .bytes
                })
            }
            other => return Err(format!("Unsupported export format: .{other}")),
        };

        let stem = strip_document_extension(&open.title);
        let suggested = format!("{stem}.{ext_lower}");
        Ok((suggested, export_format_mime(&ext_lower), bytes))
    }

    /// Exports the active document to `path` according to extension `ext` (`md`, `bib`, `json`,
    /// `yaml`, `html`, `fountain`, `fdx`, or `pdf`).
    pub fn export_active_document_to_path(&mut self, ext: &str, path: &Path) -> Result<(), String> {
        let ext_lower = ext.to_ascii_lowercase();
        let (_, _, bytes) = self.serialize_active_document_export(&ext_lower)?;
        let label = export_format_label(&ext_lower);
        match folio_core::vfs::write(path, &bytes) {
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
}

#[cfg(test)]
mod tests {
    use super::strip_document_extension;

    #[test]
    fn strip_document_extension_recognizes_markdown_and_scripts_only() {
        assert_eq!(strip_document_extension("draft.md"), "draft");
        assert_eq!(strip_document_extension("Essay.MARKDOWN"), "Essay");
        assert_eq!(strip_document_extension("pilot.fadein"), "pilot");
        assert_eq!(strip_document_extension("scene.osf"), "scene");
        assert_eq!(strip_document_extension("scene.fdx"), "scene");
        assert_eq!(strip_document_extension("scene.fountain"), "scene");
        assert_eq!(strip_document_extension("legacy.folio"), "legacy.folio");
        assert_eq!(strip_document_extension("notes"), "notes");
    }
}
