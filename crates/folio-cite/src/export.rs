//! Portable exporters for BibTeX, CSL-JSON, Hayagriva YAML, and self-contained HTML essays.

use crate::csl::FormattedDocumentCitations;
use crate::model::{BibliographyPlacement, BookmarkCitation, CitationKind};
use folio_core::{BlockData, DocumentBuffer};
use std::cell::Cell;

/// Exports citations in portable BibTeX / BibLaTeX format.
pub fn export_bibtex(citations: &[BookmarkCitation]) -> String {
    let mut out = String::new();
    for cite in citations {
        let effective = if cite.entry_type == CitationKind::Webpage && cite.doi.is_some() {
            CitationKind::JournalArticle
        } else {
            cite.entry_type
        };
        let kind = match effective {
            CitationKind::JournalArticle => "article",
            CitationKind::ConferencePaper => "inproceedings",
            CitationKind::Book => "book",
            CitationKind::BookChapter => "incollection",
            CitationKind::Report => "techreport",
            CitationKind::Preprint => "misc",
            CitationKind::Webpage => "online",
        };
        out.push_str(&format!("@{kind}{{{},\n", sanitize_bibtex_key(&cite.cite_key)));
        out.push_str(&format!("  title = {{{}}},\n", escape_bibtex(&cite.title)));
        if !cite.authors.is_empty() {
            let formatted_authors: Vec<String> = cite
                .authors
                .iter()
                .map(|a| format_bibtex_author(a))
                .collect();
            out.push_str(&format!(
                "  author = {{{}}},\n",
                formatted_authors.join(" and ")
            ));
        }
        if let Some(ref container) = cite.container_title {
            let field = match effective {
                CitationKind::ConferencePaper | CitationKind::BookChapter => "booktitle",
                _ => "journal",
            };
            out.push_str(&format!("  {field} = {{{}}},\n", escape_bibtex(container)));
        }
        if let Some(ref date) = cite.date {
            out.push_str(&format!("  date = {{{}}},\n", escape_bibtex(date)));
        }
        if let Some(ref volume) = cite.volume {
            out.push_str(&format!("  volume = {{{}}},\n", escape_bibtex(volume)));
        }
        if let Some(ref issue) = cite.issue {
            out.push_str(&format!("  number = {{{}}},\n", escape_bibtex(issue)));
        }
        if let Some(ref pages) = cite.pages {
            out.push_str(&format!("  pages = {{{}}},\n", escape_bibtex(pages)));
        }
        if let Some(ref publisher) = cite.publisher {
            out.push_str(&format!(
                "  publisher = {{{}}},\n",
                escape_bibtex(publisher)
            ));
        }
        if let Some(ref doi) = cite.doi {
            out.push_str(&format!("  doi = {{{}}},\n", escape_bibtex(doi)));
        }
        out.push_str(&format!("  url = {{{}}},\n", escape_bibtex(&cite.url)));
        out.push_str(&format!(
            "  urldate = {{{}}}\n",
            escape_bibtex(&cite.accessed_at)
        ));
        out.push_str("}\n\n");
    }
    out
}

/// Exports citations as a standard CSL-JSON array.
pub fn export_csl_json(citations: &[BookmarkCitation]) -> String {
    let items: Vec<serde_json::Value> = citations
        .iter()
        .map(|cite| {
            let mut obj = serde_json::Map::new();
            obj.insert(
                "id".into(),
                serde_json::Value::String(cite.cite_key.clone()),
            );
            let effective = if cite.entry_type == CitationKind::Webpage && cite.doi.is_some() {
                CitationKind::JournalArticle
            } else {
                cite.entry_type
            };
            let csl_type = match effective {
                CitationKind::JournalArticle => "article-journal",
                CitationKind::ConferencePaper => "paper-conference",
                CitationKind::Book => "book",
                CitationKind::BookChapter => "chapter",
                CitationKind::Report => "report",
                CitationKind::Preprint => "article",
                CitationKind::Webpage => "webpage",
            };
            obj.insert("type".into(), serde_json::Value::String(csl_type.into()));
            obj.insert(
                "title".into(),
                serde_json::Value::String(cite.title.clone()),
            );
            obj.insert("URL".into(), serde_json::Value::String(cite.url.clone()));
            if let Some(ref container) = cite.container_title {
                obj.insert("container-title".into(), container.clone().into());
            }
            if let Some(ref vol) = cite.volume {
                obj.insert("volume".into(), vol.clone().into());
            }
            if let Some(ref issue) = cite.issue {
                obj.insert("issue".into(), issue.clone().into());
            }
            if let Some(ref pages) = cite.pages {
                obj.insert("page".into(), pages.clone().into());
            }
            if !cite.authors.is_empty() {
                let authors: Vec<serde_json::Value> = cite
                    .authors
                    .iter()
                    .map(|a| {
                        let mut p = serde_json::Map::new();
                        if let Some((family, given)) = a.split_once(',') {
                            p.insert("family".into(), family.trim().into());
                            p.insert("given".into(), given.trim().into());
                        } else {
                            p.insert("literal".into(), a.trim().into());
                        }
                        serde_json::Value::Object(p)
                    })
                    .collect();
                obj.insert("author".into(), serde_json::Value::Array(authors));
            }
            if let Some(ref date) = cite.date {
                let parts = parse_csl_date_parts(date);
                if !parts.is_empty() {
                    obj.insert(
                        "issued".into(),
                        serde_json::json!({ "date-parts": [parts] }),
                    );
                }
            }
            if let Some(ref pub_name) = cite.publisher {
                obj.insert("publisher".into(), pub_name.clone().into());
            }
            if let Some(ref doi) = cite.doi {
                obj.insert("DOI".into(), doi.clone().into());
            }
            serde_json::Value::Object(obj)
        })
        .collect();

    serde_json::to_string_pretty(&items).unwrap_or_else(|_| "[]".into())
}

/// Exports citations in Hayagriva YAML format (directly usable in Typst).
pub fn export_hayagriva_yaml(citations: &[BookmarkCitation]) -> String {
    let mut out = String::new();
    for cite in citations {
        let effective = if cite.entry_type == CitationKind::Webpage && cite.doi.is_some() {
            CitationKind::JournalArticle
        } else {
            cite.entry_type
        };
        let kind = match effective {
            CitationKind::JournalArticle
            | CitationKind::ConferencePaper
            | CitationKind::Preprint => "Article",
            CitationKind::Book => "Book",
            CitationKind::BookChapter => "Chapter",
            CitationKind::Report => "Report",
            CitationKind::Webpage => "Web",
        };
        out.push_str(&format!("{}:\n", format_yaml_key(&cite.cite_key)));
        out.push_str(&format!("  type: {kind}\n"));
        out.push_str(&format!("  title: \"{}\"\n", escape_yaml(&cite.title)));
        if cite.authors.len() == 1 {
            out.push_str(&format!(
                "  author: \"{}\"\n",
                escape_yaml(&cite.authors[0])
            ));
        } else if cite.authors.len() > 1 {
            out.push_str("  author:\n");
            for a in &cite.authors {
                out.push_str(&format!("    - \"{}\"\n", escape_yaml(a)));
            }
        }
        if let Some(ref date) = cite.date {
            if let Some(norm) = format_hayagriva_date(date) {
                out.push_str(&format!("  date: {norm}\n"));
            } else {
                out.push_str(&format!("  date: \"{}\"\n", escape_yaml(date)));
            }
        }
        if let Some(ref pages) = cite.pages {
            out.push_str(&format!("  page-range: \"{}\"\n", escape_yaml(pages)));
        }
        if let Some(ref container) = cite.container_title {
            let parent_type = match effective {
                CitationKind::ConferencePaper => "Proceedings",
                CitationKind::BookChapter => "Book",
                CitationKind::Preprint => "Repository",
                _ => "Periodical",
            };
            out.push_str("  parent:\n");
            out.push_str(&format!("    type: {parent_type}\n"));
            out.push_str(&format!("    title: \"{}\"\n", escape_yaml(container)));
            if let Some(ref vol) = cite.volume {
                out.push_str(&format!("    volume: \"{}\"\n", escape_yaml(vol)));
            }
            if let Some(ref iss) = cite.issue {
                out.push_str(&format!("    issue: \"{}\"\n", escape_yaml(iss)));
            }
            if let Some(ref pub_name) = cite.publisher {
                out.push_str(&format!("    publisher: \"{}\"\n", escape_yaml(pub_name)));
            }
        } else if let Some(ref pub_name) = cite.publisher {
            out.push_str(&format!("  publisher: \"{}\"\n", escape_yaml(pub_name)));
        }
        if let Some(norm_acc) = format_hayagriva_date(&cite.accessed_at) {
            out.push_str(&format!(
                "  url:\n    value: \"{}\"\n    date: {norm_acc}\n",
                escape_yaml(&cite.url),
            ));
        } else {
            out.push_str(&format!(
                "  url:\n    value: \"{}\"\n",
                escape_yaml(&cite.url),
            ));
        }
        if let Some(ref doi) = cite.doi {
            out.push_str(&format!(
                "  serial-number:\n    doi: \"{}\"\n",
                escape_yaml(doi)
            ));
        }
        out.push('\n');
    }
    out
}

/// Exports the full document as publication-ready Markdown where every inline Pandoc citation
/// (`[@cite_key]`) is replaced by its chosen style's rendered citation (for example
/// `(Bringhurst 2004)` or Markdown footnotes `[^1]`), followed by the formatted bibliography.
pub fn export_markdown(doc: &DocumentBuffer, formatted: &FormattedDocumentCitations) -> String {
    let has_omitted = doc.iter_blocks(0..doc.block_count()).any(|b| b.omitted);
    if !has_omitted
        && formatted.inline_labels.is_empty()
        && formatted.entries.is_empty()
        && doc.bibliography_entry_count() == 0
    {
        return doc.to_markdown();
    }
    let managed_bib_heading = find_managed_bib_heading_idx(doc);
    let mut blocks_out: Vec<String> =
        Vec::with_capacity(doc.block_count() + formatted.entries.len());
    let mut occ_idx = 0usize;
    let mut numbered_ordinal = 0usize;

    let mut format_occ = |items: &[folio_core::CitationToken]| -> String {
        let label = formatted
            .inline_markdown_labels
            .get(occ_idx)
            .or_else(|| formatted.inline_labels.get(occ_idx))
            .cloned()
            .unwrap_or_else(|| {
                let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
                format!("({})", keys.join("; "))
            });
        occ_idx += 1;
        label
    };

    for (idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        if block.omitted {
            continue;
        }
        let data = &block.data;
        if matches!(data, BlockData::BibliographyEntry { .. }) || managed_bib_heading == Some(idx) {
            numbered_ordinal = 0;
            continue;
        }
        if matches!(data, BlockData::NumberedItem { .. }) {
            numbered_ordinal += 1;
        } else {
            numbered_ordinal = 0;
        }

        let rendered_block = match data {
            BlockData::Text { .. } | BlockData::Script { .. } => {
                let raw = data.editable_text();
                folio_core::replace_inline_citations(&raw, &mut format_occ)
            }
            BlockData::Heading { level, .. } => {
                let raw = data.editable_text();
                let body = folio_core::replace_inline_citations(&raw, &mut format_occ);
                let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                format!("{hashes} {body}")
            }
            BlockData::BulletItem { .. } => {
                let raw = data.editable_text();
                let body = folio_core::replace_inline_citations(&raw, &mut format_occ);
                format!("- {body}")
            }
            BlockData::NumberedItem { .. } => {
                let raw = data.editable_text();
                let body = folio_core::replace_inline_citations(&raw, &mut format_occ);
                format!("{numbered_ordinal}. {body}")
            }
            BlockData::Quote { .. } => {
                let raw = data.editable_text();
                let body = folio_core::replace_inline_citations(&raw, &mut format_occ);
                body.lines()
                    .map(|l| format!("> {l}"))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            BlockData::Callout { kind, .. } => {
                let raw = data.editable_text();
                let body = folio_core::replace_inline_citations(&raw, &mut format_occ);
                if body.is_empty() {
                    format!("> [!{}]", kind.gfm_tag())
                } else {
                    let quoted = body
                        .lines()
                        .map(|l| format!("> {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!("> [!{}]\n{quoted}", kind.gfm_tag())
                }
            }
            _ => data.to_markdown(numbered_ordinal),
        };
        blocks_out.push(rendered_block);
    }

    if !formatted.entries.is_empty() {
        append_bibliography_markdown_blocks(formatted, &mut blocks_out);
    }

    blocks_out.join("\n\n")
}

fn append_bibliography_markdown_blocks(
    formatted: &FormattedDocumentCitations,
    blocks_out: &mut Vec<String>,
) {
    match formatted.placement {
        BibliographyPlacement::Bibliography => {
            let heading = if formatted.heading_title.is_empty() {
                "Works Cited"
            } else {
                formatted.heading_title.as_str()
            };
            blocks_out.push(format!("## {heading}"));
            for entry in &formatted.entries {
                let line = if entry.formatted_markdown.is_empty() {
                    entry.formatted_text.clone()
                } else {
                    entry.formatted_markdown.clone()
                };
                blocks_out.push(line);
            }
        }
        BibliographyPlacement::Footnote => {
            for entry in &formatted.entries {
                let body = if entry.formatted_markdown.is_empty() {
                    entry.formatted_text.as_str()
                } else {
                    entry.formatted_markdown.as_str()
                };
                blocks_out.push(format!("[^{}]: {body}", entry.number));
            }
        }
    }
}

/// Exports only the formatted bibliography entries as standalone Markdown.
pub fn export_bibliography_markdown(formatted: &FormattedDocumentCitations) -> String {
    if formatted.entries.is_empty() {
        return String::new();
    }
    let mut blocks_out = Vec::with_capacity(formatted.entries.len() + 1);
    append_bibliography_markdown_blocks(formatted, &mut blocks_out);
    blocks_out.join("\n\n")
}

/// Exports only the formatted bibliography entries as standalone plain text.
pub fn export_bibliography_plain_text(formatted: &FormattedDocumentCitations) -> String {
    if formatted.entries.is_empty() {
        return String::new();
    }
    let mut lines = Vec::with_capacity(formatted.entries.len() + 1);
    match formatted.placement {
        BibliographyPlacement::Bibliography => {
            let heading = if formatted.heading_title.is_empty() {
                "Works Cited"
            } else {
                formatted.heading_title.as_str()
            };
            lines.push(heading.to_owned());
            for entry in &formatted.entries {
                lines.push(entry.formatted_text.clone());
            }
        }
        BibliographyPlacement::Footnote => {
            for entry in &formatted.entries {
                lines.push(format!("{}. {}", entry.number, entry.formatted_text));
            }
        }
    }
    lines.join("\n\n")
}

fn append_bibliography_html_section(formatted: &FormattedDocumentCitations, body: &mut String) {
    let heading = if formatted.heading_title.is_empty() {
        "References"
    } else {
        formatted.heading_title.as_str()
    };
    let (open_tag, close_tag) = match formatted.placement {
        BibliographyPlacement::Footnote => ("<ol>", "</ol>"),
        BibliographyPlacement::Bibliography => (
            "<ul style=\"list-style: none; padding-left: 0;\">",
            "</ul>",
        ),
    };
    body.push_str(&format!(
        "<section class=\"bibliography\"><h2>{}</h2>{open_tag}\n",
        escape_html(heading)
    ));
    for entry in &formatted.entries {
        body.push_str(&format!(
            "<li>{}</li>\n",
            escape_html(&entry.formatted_text)
        ));
    }
    body.push_str(&format!("{close_tag}</section>\n"));
}

/// Exports only the formatted bibliography entries as a self-contained HTML5 page.
pub fn export_bibliography_html(formatted: &FormattedDocumentCitations, title: &str) -> String {
    let mut body = String::new();
    if !formatted.entries.is_empty() {
        append_bibliography_html_section(formatted, &mut body);
    }
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\" />\n<title>{}</title>\n<style>body {{ max-width: 68ch; margin: 4rem auto; padding: 0 1.5rem; font-family: 'iA Writer Quattro S', Georgia, serif; font-size: 18px; line-height: 1.65; color: #1c1917; background: #faf8f5; }}</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        escape_html(title)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlListKind {
    Ul,
    Ol,
}

fn sync_html_list(open_list: &mut Option<HtmlListKind>, want: Option<HtmlListKind>, body: &mut String) {
    if *open_list == want {
        return;
    }
    if let Some(prev) = open_list.take() {
        body.push_str(match prev {
            HtmlListKind::Ul => "</ul>\n",
            HtmlListKind::Ol => "</ol>\n",
        });
    }
    if let Some(next) = want {
        body.push_str(match next {
            HtmlListKind::Ul => "<ul>\n",
            HtmlListKind::Ol => "<ol>\n",
        });
        *open_list = Some(next);
    }
}

/// Exports the full document as a clean, self-contained HTML5 essay with formatted citations
/// and bibliography.
pub fn export_html(
    doc: &DocumentBuffer,
    formatted: &FormattedDocumentCitations,
    title: &str,
) -> String {
    let managed_bib_heading = find_managed_bib_heading_idx(doc);
    let occ_idx = Cell::new(0usize);

    let mut body = String::new();
    let mut open_list: Option<HtmlListKind> = None;
    for (idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        if block.omitted {
            continue;
        }
        let data = &block.data;
        if matches!(data, BlockData::BibliographyEntry { .. }) || managed_bib_heading == Some(idx) {
            sync_html_list(&mut open_list, None, &mut body);
            continue;
        }
        let want_list = match data {
            BlockData::BulletItem { .. } => Some(HtmlListKind::Ul),
            BlockData::NumberedItem { .. } => Some(HtmlListKind::Ol),
            _ => None,
        };
        sync_html_list(&mut open_list, want_list, &mut body);
        let resolve = |_items: &[folio_core::CitationToken]| {
            let cur = occ_idx.get();
            occ_idx.set(cur + 1);
            formatted.inline_labels.get(cur).cloned()
        };
        append_html_block(data, resolve, &mut body);
    }
    sync_html_list(&mut open_list, None, &mut body);

    if !formatted.entries.is_empty() {
        append_bibliography_html_section(formatted, &mut body);
    }

    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\" />\n<title>{}</title>\n<style>body {{ max-width: 68ch; margin: 4rem auto; padding: 0 1.5rem; font-family: 'iA Writer Quattro S', Georgia, serif; font-size: 18px; line-height: 1.65; color: #1c1917; background: #faf8f5; }} pre, code {{ font-family: 'iA Writer Mono V', monospace; }} table {{ border-collapse: collapse; width: 100%; }} th, td {{ border: 1px solid #d6d3d1; padding: 0.4rem 0.6rem; }}</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        escape_html(title)
    )
}

fn append_html_block<F>(data: &BlockData, resolve: F, body: &mut String)
where
    F: Fn(&[folio_core::CitationToken]) -> Option<String>,
{
    match data {
        BlockData::BibliographyEntry { .. } => {}
        BlockData::DocumentMetadata(meta) => append_metadata_html(meta, body),
        BlockData::Divider => body.push_str("<hr />\n"),
        BlockData::Code { language, code } => {
            body.push_str(&format!(
                "<pre><code class=\"language-{}\">{}</code></pre>\n",
                escape_html(language),
                escape_html(&code.to_string())
            ));
        }
        BlockData::Latex { tex } => {
            body.push_str(&format!(
                "<div class=\"math-display\">$${}$$</div>\n",
                escape_html(&tex.to_string())
            ));
        }
        BlockData::Image { alt, path, .. } => {
            if let Some(safe_src) = sanitize_html_media_src(path) {
                body.push_str(&format!(
                    "<figure><img src=\"{}\" alt=\"{}\" /><figcaption>{}</figcaption></figure>\n",
                    escape_html(safe_src),
                    escape_html(alt),
                    escape_html(alt)
                ));
            } else {
                body.push_str(&format!(
                    "<figure><figcaption>{}</figcaption></figure>\n",
                    escape_html(alt)
                ));
            }
        }
        BlockData::Video { caption, path, .. } => {
            if let Some(safe_src) = sanitize_html_media_src(path) {
                body.push_str(&format!(
                    "<figure><video controls src=\"{}\"></video><figcaption>{}</figcaption></figure>\n",
                    escape_html(safe_src),
                    escape_html(caption)
                ));
            } else {
                body.push_str(&format!(
                    "<figure><figcaption>{}</figcaption></figure>\n",
                    escape_html(caption)
                ));
            }
        }
        BlockData::Transclusion { target } => {
            if !target.trim().is_empty() {
                body.push_str(&format!(
                    "<div class=\"transclusion\" data-target=\"{}\"><p><em>Included document: {}</em></p></div>\n",
                    escape_html(target),
                    escape_html(target)
                ));
            }
        }
        BlockData::Table { headers, rows, .. } => {
            body.push_str("<table><thead><tr>");
            for h in headers {
                body.push_str(&format!("<th>{}</th>", escape_html(h)));
            }
            body.push_str("</tr></thead><tbody>");
            for row in rows {
                body.push_str("<tr>");
                for cell in row {
                    body.push_str(&format!("<td>{}</td>", escape_html(cell)));
                }
                body.push_str("</tr>");
            }
            body.push_str("</tbody></table>\n");
        }
        BlockData::Heading { level, .. } => {
            let proj = folio_core::project_block_data(data, None, resolve);
            let lvl = (*level).clamp(1, 6);
            body.push_str(&format!(
                "<h{lvl}>{}</h{lvl}>\n",
                escape_html(proj.display_text.trim())
            ));
        }
        BlockData::BulletItem { .. } | BlockData::NumberedItem { .. } => {
            let proj = folio_core::project_block_data(data, None, resolve);
            body.push_str(&format!(
                "<li>{}</li>\n",
                escape_html(proj.display_text.trim())
            ));
        }
        BlockData::Quote { .. } => {
            let proj = folio_core::project_block_data(data, None, resolve);
            body.push_str(&format!(
                "<blockquote>{}</blockquote>\n",
                escape_html(proj.display_text.trim())
            ));
        }
        BlockData::Callout { kind, .. } => {
            let proj = folio_core::project_block_data(data, None, resolve);
            let tag_lower = kind.gfm_tag().to_ascii_lowercase();
            body.push_str(&format!(
                "<div class=\"callout callout-{tag_lower}\"><strong>{}</strong><p>{}</p></div>\n",
                kind.label(),
                escape_html(proj.display_text.trim())
            ));
        }
        BlockData::Text { .. } | BlockData::Script { .. } => {
            let proj = folio_core::project_block_data(data, None, resolve);
            let txt = proj.display_text.trim();
            if !txt.is_empty() {
                body.push_str(&format!("<p>{}</p>\n", escape_html(txt)));
            }
        }
    }
}

fn find_managed_bib_heading_idx(doc: &DocumentBuffer) -> Option<usize> {
    if doc.bibliography_entry_count() == 0 {
        return None;
    }
    let first_entry = *doc.bibliography_entry_indices().first()?;
    let candidate = first_entry.checked_sub(1)?;
    folio_core::is_managed_bibliography_heading(doc, candidate).then_some(candidate)
}

fn sanitize_bibtex_key(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-'))
        .collect();
    if cleaned.is_empty() {
        "ref".to_owned()
    } else {
        cleaned
    }
}

fn format_bibtex_author(author: &str) -> String {
    let escaped = escape_bibtex(author);
    let lower = author.to_ascii_lowercase();
    if lower.contains(" and ") {
        format!("{{{escaped}}}")
    } else {
        escaped
    }
}

fn escape_bibtex(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\textbackslash{}"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '%' => out.push_str("\\%"),
            '#' => out.push_str("\\#"),
            '&' => out.push_str("\\&"),
            '\r' | '\n' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

fn format_yaml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        key.to_owned()
    } else {
        format!("\"{}\"", escape_yaml(key))
    }
}

fn escape_yaml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn format_hayagriva_date(raw: &str) -> Option<String> {
    let parts = parse_csl_date_parts(raw);
    match parts.as_slice() {
        [y, m, d] if (1000..=2999).contains(y) && (1..=12).contains(m) && (1..=31).contains(d) => {
            Some(format!("{y:04}-{m:02}-{d:02}"))
        }
        [y, m] if (1000..=2999).contains(y) && (1..=12).contains(m) => {
            Some(format!("{y:04}-{m:02}"))
        }
        [y] if (1000..=2999).contains(y) => Some(format!("{y:04}")),
        _ => None,
    }
}

fn parse_csl_date_parts(raw: &str) -> Vec<i32> {
    let trimmed = raw.trim();
    let date_part = trimmed.split_once('T').map_or(trimmed, |(d, _)| d);
    let date_part = date_part.split_whitespace().next().unwrap_or(date_part);
    let normalized = date_part.replace('/', "-");
    let parts: Vec<i32> = normalized
        .split('-')
        .take(3)
        .filter_map(|p| p.parse::<i32>().ok())
        .collect();
    if !parts.is_empty() {
        return parts;
    }
    for tok in trimmed.split(|c: char| !c.is_ascii_digit()) {
        if tok.len() == 4
            && let Ok(y) = tok.parse::<i32>()
            && (1000..=2999).contains(&y)
        {
            return vec![y];
        }
    }
    Vec::new()
}

fn append_metadata_html(meta: &folio_core::DocumentMetadata, body: &mut String) {
    if meta.is_empty() {
        return;
    }
    body.push_str("<header class=\"doc-metadata\">\n");
    if !meta.title.trim().is_empty() {
        body.push_str(&format!("<h1>{}</h1>\n", escape_html(&meta.title)));
    }
    if !meta.subtitle.trim().is_empty() {
        body.push_str(&format!(
            "<p class=\"subtitle\">{}</p>\n",
            escape_html(&meta.subtitle)
        ));
    }
    let byline: Vec<String> = [&meta.author, &meta.affiliation, &meta.date]
        .into_iter()
        .filter(|s| !s.trim().is_empty())
        .map(|s| escape_html(s.trim()))
        .collect();
    if !byline.is_empty() {
        body.push_str(&format!("<p class=\"byline\">{}</p>\n", byline.join(" · ")));
    }
    if !meta.abstract_text.trim().is_empty() {
        body.push_str(&format!(
            "<section class=\"abstract\"><p>{}</p></section>\n",
            escape_html(&meta.abstract_text)
        ));
    }
    body.push_str("</header>\n");
}

fn sanitize_html_media_src(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_control)
        || trimmed.starts_with("//")
        || trimmed.starts_with('\\')
        || trimmed.starts_with("/\\")
    {
        return None;
    }
    let prefix_end = trimmed.find(['/', '?', '#']).unwrap_or(trimmed.len());
    if let Some(colon_pos) = trimmed[..prefix_end].find(':') {
        let scheme = &trimmed[..colon_pos];
        let after_colon = &trimmed[colon_pos + 1..];
        let http_or_https =
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
        if http_or_https && after_colon.starts_with("//") {
            return Some(trimmed);
        }
        return None;
    }
    Some(trimmed)
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
