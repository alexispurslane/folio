//! Hayagriva + citationberg CSL 1.0.2 citation and bibliography formatter for MLA and Chicago.

use crate::model::{BibliographyPlacement, BookmarkCitation, CitationStyle};
use citationberg::{IndependentStyle, Locale, Style};
use folio_core::{BibliographyEntrySpec, CitationOccurrence};
use hayagriva::archive::{ArchivedStyle, locales as archived_locales};
use hayagriva::types::{Date, EntryType, FormatString, Person, QualifiedUrl};
use hayagriva::{
    BibliographyDriver, BibliographyRequest, CitationItem, CitationRequest, Elem, ElemChild,
    ElemChildren, Entry, SpecificLocator,
};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::OnceLock;

static BUNDLED_LOCALES: OnceLock<Vec<Locale>> = OnceLock::new();
static MLA_STYLE: OnceLock<IndependentStyle> = OnceLock::new();
static CHICAGO_AUTHOR_DATE_STYLE: OnceLock<IndependentStyle> = OnceLock::new();
static CHICAGO_NOTES_STYLE: OnceLock<IndependentStyle> = OnceLock::new();

fn locales() -> &'static [Locale] {
    BUNDLED_LOCALES.get_or_init(archived_locales)
}

fn load_style(style: CitationStyle) -> &'static IndependentStyle {
    let extract = |archived: ArchivedStyle| match archived.get() {
        Style::Independent(ind) => ind,
        Style::Dependent(_) => panic!("archived primary style must be independent"),
    };
    match style {
        CitationStyle::Mla => MLA_STYLE.get_or_init(|| extract(ArchivedStyle::ModernLanguageAssociation)),
        CitationStyle::ChicagoAuthorDate => {
            CHICAGO_AUTHOR_DATE_STYLE.get_or_init(|| extract(ArchivedStyle::ChicagoAuthorDate))
        }
        CitationStyle::ChicagoNotes => {
            CHICAGO_NOTES_STYLE.get_or_init(|| extract(ArchivedStyle::ChicagoNotes))
        }
    }
}

/// One formatted bibliography or footnote entry ready for display or export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedBibEntry {
    pub cite_key: String,
    pub number: usize,
    pub formatted_text: String,
    pub formatted_markdown: String,
}

/// Complete formatted citation state for an entire document.
#[derive(Debug, Clone, Default)]
pub struct FormattedDocumentCitations {
    /// Inline WYSIWYG display string aligned 1:1 with the input `occurrences` slice.
    pub inline_labels: Vec<String>,
    /// Inline rendered Markdown string aligned 1:1 with `occurrences` (uses `[^1]` in footnote mode).
    pub inline_markdown_labels: Vec<String>,
    /// Heading title for the bibliography section (`"Works Cited"`, `"Bibliography"`, or `"Notes"`).
    pub heading_title: String,
    /// Placement mode used to produce these entries.
    pub placement: BibliographyPlacement,
    /// Rendered Markdown body of the bibliography section (heading + entries).
    pub managed_markdown: String,
    /// Structured bibliography or footnote entries for derived entry blocks, UI drawers, and exports.
    pub entries: Vec<FormattedBibEntry>,
}

impl FormattedDocumentCitations {
    /// Builds the derived `BibliographyEntrySpec` slice consumed by `folio_core::reconcile_bibliography`.
    pub fn bibliography_specs(&self) -> Vec<BibliographyEntrySpec> {
        self.entries
            .iter()
            .map(|e| BibliographyEntrySpec {
                cite_key: e.cite_key.clone(),
                formatted_markdown: match self.placement {
                    BibliographyPlacement::Bibliography => e.formatted_markdown.clone(),
                    BibliographyPlacement::Footnote => {
                        format!("{}. {}", e.number, e.formatted_markdown)
                    }
                },
            })
            .collect()
    }
}

/// Formats all citation occurrences in a document using Hayagriva's bundled MLA or Chicago CSL.
pub fn format_document_citations(
    occurrences: &[CitationOccurrence],
    library: &HashMap<String, BookmarkCitation>,
    style: CitationStyle,
    placement: BibliographyPlacement,
) -> FormattedDocumentCitations {
    if occurrences.is_empty() {
        return FormattedDocumentCitations::default();
    }

    // Build Hayagriva entries for every key referenced in `occurrences`.
    let mut haya_entries: HashMap<String, Entry> = HashMap::new();
    for occ in occurrences {
        for tok in &occ.items {
            haya_entries.entry(tok.key.clone()).or_insert_with(|| {
                if let Some(cite) = library.get(&tok.key) {
                    bookmark_to_hayagriva_entry(cite)
                } else {
                    Entry::new(&tok.key, EntryType::Web)
                }
            });
        }
    }

    let csl_style = match (style, placement) {
        (_, BibliographyPlacement::Footnote) => load_style(CitationStyle::ChicagoNotes),
        (CitationStyle::ChicagoNotes, BibliographyPlacement::Bibliography) => {
            load_style(CitationStyle::ChicagoAuthorDate)
        }
        (s, BibliographyPlacement::Bibliography) => load_style(s),
    };
    let loc = locales();

    let mut driver = BibliographyDriver::new();
    let mut locator_strings: Vec<Vec<Option<String>>> = Vec::with_capacity(occurrences.len());
    for occ in occurrences {
        locator_strings.push(occ.items.iter().map(|t| t.locator.clone()).collect());
    }

    for (occ_idx, occ) in occurrences.iter().enumerate() {
        let mut items = Vec::with_capacity(occ.items.len());
        for (tok_idx, tok) in occ.items.iter().enumerate() {
            if let Some(entry) = haya_entries.get(&tok.key) {
                let locator = locator_strings[occ_idx][tok_idx].as_deref().map(|raw| {
                    let clean = raw
                        .trim_start_matches("pp.")
                        .trim_start_matches("p.")
                        .trim();
                    SpecificLocator(
                        citationberg::taxonomy::Locator::Page,
                        hayagriva::LocatorPayload::Str(clean),
                    )
                });
                items.push(CitationItem::new(entry, locator, None, false, None));
            }
        }
        driver.citation(CitationRequest::from_items(items, csl_style, loc));
    }

    let rendered = driver.finish(BibliographyRequest {
        style: csl_style,
        locale: None,
        locale_files: loc,
    });

    match placement {
        BibliographyPlacement::Bibliography => {
            let inline_labels: Vec<String> = rendered
                .citations
                .iter()
                .map(|c| elem_children_to_plain(&c.citation))
                .collect();
            let inline_markdown_labels = inline_labels.clone();

            let heading_title = match style {
                CitationStyle::Mla => "Works Cited",
                CitationStyle::ChicagoAuthorDate | CitationStyle::ChicagoNotes => "Bibliography",
            };

            let mut entries = Vec::new();
            let mut md = format!("## {heading_title}\n\n");

            if let Some(bib) = rendered.bibliography {
                for (i, item) in bib.items.into_iter().enumerate() {
                    let text_md = elem_children_to_markdown(&item.content);
                    md.push_str(&text_md);
                    md.push_str("\n\n");
                    entries.push(FormattedBibEntry {
                        cite_key: item.key,
                        number: i + 1,
                        formatted_text: elem_children_to_plain(&item.content),
                        formatted_markdown: text_md,
                    });
                }
            }

            FormattedDocumentCitations {
                inline_labels,
                inline_markdown_labels,
                heading_title: heading_title.to_owned(),
                placement,
                managed_markdown: md.trim_end().to_owned(),
                entries,
            }
        }
        BibliographyPlacement::Footnote => {
            let mut inline_labels = Vec::with_capacity(rendered.citations.len());
            let mut inline_markdown_labels = Vec::with_capacity(rendered.citations.len());
            let mut entries = Vec::new();
            let mut md = String::from("## Notes\n\n");

            for (i, cite) in rendered.citations.iter().enumerate() {
                let num = i + 1;
                inline_labels.push(to_superscript_number(num));
                inline_markdown_labels.push(format!("[^{num}]"));
                let note_md = elem_children_to_markdown(&cite.citation);
                let note_plain = elem_children_to_plain(&cite.citation);
                let key = occurrences
                    .get(i)
                    .and_then(|o| o.items.first())
                    .map(|t| t.key.clone())
                    .unwrap_or_default();
                md.push_str(&format!("[^{num}]: {note_md}\n\n"));
                entries.push(FormattedBibEntry {
                    cite_key: key,
                    number: num,
                    formatted_text: note_plain,
                    formatted_markdown: note_md,
                });
            }

            FormattedDocumentCitations {
                inline_labels,
                inline_markdown_labels,
                heading_title: "Notes".to_owned(),
                placement,
                managed_markdown: md.trim_end().to_owned(),
                entries,
            }
        }
    }
}

/// Converts one `BookmarkCitation` into a Hayagriva `Entry` for CSL rendering.
pub fn bookmark_to_hayagriva_entry(cite: &BookmarkCitation) -> Entry {
    let kind = if cite.doi.is_some() {
        EntryType::Article
    } else {
        EntryType::Web
    };
    let mut entry = Entry::new(&cite.cite_key, kind);
    entry.set_title(FormatString::from(cite.title.clone()));

    if !cite.authors.is_empty() {
        let persons: Vec<Person> = cite
            .authors
            .iter()
            .filter_map(|a| Person::from_str(a).ok())
            .collect();
        if !persons.is_empty() {
            entry.set_authors(persons);
        }
    }

    if let Some(ref date_str) = cite.date
        && let Ok(parsed) = Date::from_str(date_str)
    {
        entry.set_date(parsed);
    }

    if let Some(ref pub_name) = cite.publisher {
        entry.set_publisher(hayagriva::types::Publisher::new(
            Some(FormatString::from(pub_name.clone())),
            None,
        ));
    }

    if let Some(ref doi) = cite.doi {
        entry.set_doi(doi.clone());
    }

    if let Ok(parsed_url) = url::Url::parse(&cite.url) {
        let accessed = Date::from_str(&cite.accessed_at).ok();
        entry.set_url(QualifiedUrl {
            value: parsed_url,
            visit_date: accessed,
        });
    }

    entry
}

fn to_superscript_number(mut n: usize) -> String {
    const DIGITS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];
    if n == 0 {
        return DIGITS[0].to_string();
    }
    let mut chars = Vec::new();
    while n > 0 {
        chars.push(DIGITS[n % 10]);
        n /= 10;
    }
    chars.reverse();
    chars.into_iter().collect()
}

fn elem_children_to_plain(children: &ElemChildren) -> String {
    let mut out = String::new();
    for child in &children.0 {
        append_child(child, &mut out, false);
    }
    out.trim().replace(",.", ".")
}

fn elem_children_to_markdown(children: &ElemChildren) -> String {
    let mut out = String::new();
    for child in &children.0 {
        append_child(child, &mut out, true);
    }
    out.trim().replace(",.", ".")
}

fn append_child(child: &ElemChild, out: &mut String, markdown: bool) {
    match child {
        ElemChild::Text(formatted) => {
            let italic = markdown && formatted.formatting.font_style == citationberg::FontStyle::Italic;
            let bold = markdown && formatted.formatting.font_weight == citationberg::FontWeight::Bold;
            if bold {
                out.push_str("**");
            }
            if italic {
                out.push('*');
            }
            out.push_str(&formatted.text);
            if italic {
                out.push('*');
            }
            if bold {
                out.push_str("**");
            }
        }
        ElemChild::Elem(Elem { children, .. }) => {
            for c in &children.0 {
                append_child(c, out, markdown);
            }
        }
        ElemChild::Markup(m) => out.push_str(m),
        ElemChild::Link { text, url } => {
            if markdown {
                out.push_str(&format!("[{}]({})", text.text, url));
            } else {
                out.push_str(&text.text);
            }
        }
        ElemChild::Transparent { cite_idx: _, format: _ } => {}
    }
}
