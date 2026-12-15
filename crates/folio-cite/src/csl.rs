//! Hayagriva + citationberg CSL 1.0.2 citation and bibliography formatter for MLA and Chicago.

use crate::model::{BibliographyPlacement, BookmarkCitation, CitationKind, CitationStyle};
use citationberg::{IndependentStyle, Locale, Style};
use folio_core::{BibliographyEntrySpec, CitationOccurrence};
use hayagriva::archive::{ArchivedStyle, locales as archived_locales};
use hayagriva::types::{
    Date, EntryType, FormatString, MaybeTyped, Numeric, PageRanges, Person, Publisher, QualifiedUrl,
};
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
        CitationStyle::Mla => {
            MLA_STYLE.get_or_init(|| extract(ArchivedStyle::ModernLanguageAssociation))
        }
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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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
                let locator = locator_strings[occ_idx][tok_idx]
                    .as_deref()
                    .map(parse_specific_locator);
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

/// Converts one `BookmarkCitation` into a rich Hayagriva `Entry` (with parent container,
/// volume, issue, page range, structured personal/institutional authors, and accessed-date
/// fallback when no publication date exists) for accurate MLA and Chicago CSL rendering.
pub fn bookmark_to_hayagriva_entry(cite: &BookmarkCitation) -> Entry {
    let effective_kind = if cite.entry_type == CitationKind::Webpage && cite.doi.is_some() {
        CitationKind::JournalArticle
    } else {
        cite.entry_type
    };

    let (entry_type, parent_type) = match effective_kind {
        CitationKind::JournalArticle => (EntryType::Article, Some(EntryType::Periodical)),
        // Use `Chapter > Book` for conference proceedings so Hayagriva emits clean
        // `In *Proceedings*, 112–28. Publisher. https://doi.org/...` (Hayagriva's
        // `Article > Proceedings` triggers a `VolumeTitle` "Special issue" quirk, and
        // `Chapter > Proceedings` omits container-title in `get_container`).
        CitationKind::ConferencePaper => (EntryType::Chapter, Some(EntryType::Book)),
        CitationKind::Book => (EntryType::Book, None),
        CitationKind::BookChapter => (EntryType::Chapter, Some(EntryType::Book)),
        CitationKind::Preprint => (EntryType::Article, Some(EntryType::Repository)),
        CitationKind::Report => (EntryType::Report, None),
        CitationKind::Webpage => (EntryType::Web, None),
    };

    let mut entry = Entry::new(&cite.cite_key, entry_type);
    entry.set_title(FormatString::from(cite.title.clone()));

    if !cite.authors.is_empty() {
        let persons: Vec<Person> = cite
            .authors
            .iter()
            .filter_map(|a| parse_author_person(a))
            .collect();
        if !persons.is_empty() {
            entry.set_authors(persons);
        }
    }

    let accessed = parse_flexible_date(&cite.accessed_at);
    let pub_date = cite.date.as_deref().and_then(parse_flexible_date);
    if let Some(d) = pub_date {
        entry.set_date(d);
    }

    if let Some(ref pages) = cite.pages
        && !pages.trim().is_empty()
    {
        let pr = PageRanges::from_str(pages.trim())
            .map(MaybeTyped::Typed)
            .unwrap_or_else(|_| MaybeTyped::String(pages.trim().to_owned()));
        entry.set_page_range(pr);
    }

    if let Some(ref doi) = cite.doi
        && !doi.trim().is_empty()
    {
        entry.set_doi(doi.trim().to_owned());
    }

    if let Ok(parsed_url) = url::Url::parse(&cite.url) {
        entry.set_url(QualifiedUrl {
            value: parsed_url,
            visit_date: accessed,
        });
    }

    let clean_container = cite
        .container_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_pub = cite
        .publisher
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_vol = cite
        .volume
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let clean_issue = cite
        .issue
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(p_kind) = parent_type {
        let mut parent = Entry::new(&format!("{}-parent", cite.cite_key), p_kind);
        let mut has_parent_info = false;
        if let Some(ct) = clean_container {
            parent.set_title(FormatString::from(ct.to_owned()));
            has_parent_info = true;
        }
        if let Some(v) = clean_vol
            && effective_kind != CitationKind::ConferencePaper
        {
            let num = Numeric::from_str(v)
                .map(MaybeTyped::Typed)
                .unwrap_or_else(|_| MaybeTyped::String(v.to_owned()));
            parent.set_volume(num);
            has_parent_info = true;
        }
        if let Some(iss) = clean_issue
            && p_kind == EntryType::Periodical
        {
            let num = Numeric::from_str(iss)
                .map(MaybeTyped::Typed)
                .unwrap_or_else(|_| MaybeTyped::String(iss.to_owned()));
            parent.set_issue(num);
            has_parent_info = true;
        }
        if let Some(pub_name) = clean_pub {
            parent.set_publisher(Publisher::new(
                Some(FormatString::from(pub_name.to_owned())),
                None,
            ));
            has_parent_info = true;
        }
        if has_parent_info {
            entry.set_parents(vec![parent]);
        }
    } else {
        if let Some(v) = clean_vol {
            let num = Numeric::from_str(v)
                .map(MaybeTyped::Typed)
                .unwrap_or_else(|_| MaybeTyped::String(v.to_owned()));
            entry.set_volume(num);
        }
        if let Some(pub_name) = clean_pub.or(clean_container) {
            entry.set_publisher(Publisher::new(
                Some(FormatString::from(pub_name.to_owned())),
                None,
            ));
        }
    }

    entry
}

fn parse_specific_locator(raw: &str) -> SpecificLocator<'_> {
    use citationberg::taxonomy::Locator;
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let prefixes: &[(&str, Locator)] = &[
        ("chapters ", Locator::Chapter),
        ("chapter ", Locator::Chapter),
        ("chap. ", Locator::Chapter),
        ("chap.", Locator::Chapter),
        ("ch. ", Locator::Chapter),
        ("ch.", Locator::Chapter),
        ("sections ", Locator::Section),
        ("section ", Locator::Section),
        ("sec. ", Locator::Section),
        ("sec.", Locator::Section),
        ("§ ", Locator::Section),
        ("§", Locator::Section),
        ("paragraphs ", Locator::Paragraph),
        ("paragraph ", Locator::Paragraph),
        ("para. ", Locator::Paragraph),
        ("para.", Locator::Paragraph),
        ("par. ", Locator::Paragraph),
        ("par.", Locator::Paragraph),
        ("¶ ", Locator::Paragraph),
        ("¶", Locator::Paragraph),
        ("figures ", Locator::Figure),
        ("figure ", Locator::Figure),
        ("fig. ", Locator::Figure),
        ("fig.", Locator::Figure),
        ("parts ", Locator::Part),
        ("part ", Locator::Part),
        ("pt. ", Locator::Part),
        ("pt.", Locator::Part),
        ("volumes ", Locator::Volume),
        ("volume ", Locator::Volume),
        ("vol. ", Locator::Volume),
        ("vol.", Locator::Volume),
        ("notes ", Locator::Note),
        ("note ", Locator::Note),
        ("n. ", Locator::Note),
        ("n.", Locator::Note),
        ("lines ", Locator::Line),
        ("line ", Locator::Line),
        ("ll. ", Locator::Line),
        ("l. ", Locator::Line),
        ("pp. ", Locator::Page),
        ("pp.", Locator::Page),
        ("p. ", Locator::Page),
        ("p.", Locator::Page),
    ];
    for &(prefix, kind) in prefixes {
        if lower.starts_with(prefix) {
            let rest = trimmed[prefix.len()..].trim();
            if !rest.is_empty() {
                return SpecificLocator(kind, hayagriva::LocatorPayload::Str(rest));
            }
        }
    }
    SpecificLocator(Locator::Page, hayagriva::LocatorPayload::Str(trimmed))
}

fn is_name_particle(word: &str) -> bool {
    const PARTICLES: &[&str] = &[
        "van", "von", "de", "del", "della", "da", "di", "du", "la", "le", "den", "der", "ter",
        "ten", "dos", "das", "al", "bin", "ibn", "st.", "st", "mac", "mc", "el",
    ];
    PARTICLES.contains(&word.to_ascii_lowercase().as_str())
}

fn is_name_suffix(word: &str) -> bool {
    matches!(
        word,
        "Jr." | "Jr" | "Sr." | "Sr" | "II" | "III" | "IV" | "V"
    )
}

fn parse_author_person(raw: &str) -> Option<Person> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains(',') {
        return Person::from_str(trimmed).ok();
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.len() == 1 || words.len() > 5 || looks_like_organization(&words) {
        return Some(Person {
            name: trimmed.to_owned(),
            given_name: None,
            prefix: None,
            suffix: None,
            comma_suffix: false,
            alias: None,
        });
    }

    let (end_idx, suffix) = if words.len() >= 3 && is_name_suffix(words[words.len() - 1]) {
        (words.len() - 1, Some(words[words.len() - 1].to_owned()))
    } else {
        (words.len(), None)
    };
    let family = words[end_idx - 1].to_owned();
    let mut prefix_start = end_idx - 1;
    while prefix_start > 1 && is_name_particle(words[prefix_start - 1]) {
        prefix_start -= 1;
    }
    let prefix = (prefix_start < end_idx - 1).then(|| words[prefix_start..end_idx - 1].join(" "));
    let given_name = (prefix_start > 0).then(|| words[..prefix_start].join(" "));

    Some(Person {
        name: family,
        given_name,
        prefix,
        suffix,
        comma_suffix: false,
        alias: None,
    })
}

fn looks_like_organization(words: &[&str]) -> bool {
    const ORG_WORDS: &[&str] = &[
        "foundation",
        "institute",
        "university",
        "association",
        "organization",
        "consortium",
        "press",
        "society",
        "department",
        "laboratory",
        "labs",
        "inc",
        "inc.",
        "llc",
        "ltd",
        "corp",
        "team",
        "project",
        "group",
        "editors",
        "committee",
        "council",
        "center",
        "centre",
        "journal",
        "times",
        "post",
        "news",
        "guardian",
        "reuters",
        "bbc",
        "nyt",
        "research",
        "google",
        "deepmind",
        "openai",
        "anthropic",
        "microsoft",
        "apple",
        "meta",
        "amazon",
        "github",
        "acm",
        "ieee",
        "w3c",
        "wikipedia",
        "mozilla",
        "associated",
        "national",
        "united",
    ];
    words
        .iter()
        .any(|w| ORG_WORDS.contains(&w.to_ascii_lowercase().as_str()))
}

fn parse_flexible_date(raw: &str) -> Option<Date> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let date_part = trimmed.split_once('T').map_or(trimmed, |(d, _)| d);
    let normalized = date_part.replace('/', "-");
    if let Ok(d) = Date::from_str(&normalized) {
        return Some(d);
    }
    // Extract a clean 4-digit year fallback (handles e.g. "March 2024" or "2024-03-15 10:00:00").
    for tok in normalized.split(|c: char| !c.is_ascii_digit()) {
        if tok.len() == 4
            && let Ok(y) = tok.parse::<i32>()
            && (1000..=2999).contains(&y)
            && let Ok(d) = Date::from_str(tok)
        {
            return Some(d);
        }
    }
    None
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
    out.trim().to_owned()
}

fn elem_children_to_markdown(children: &ElemChildren) -> String {
    let mut out = String::new();
    for child in &children.0 {
        append_child(child, &mut out, true);
    }
    out.trim().to_owned()
}

fn escape_md_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if matches!(ch, '*' | '_' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn encode_md_link_url(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            ' ' => out.push_str("%20"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            c => out.push(c),
        }
    }
    out
}

fn append_child(child: &ElemChild, out: &mut String, markdown: bool) {
    match child {
        ElemChild::Text(formatted) => {
            let italic =
                markdown && formatted.formatting.font_style == citationberg::FontStyle::Italic;
            let bold =
                markdown && formatted.formatting.font_weight == citationberg::FontWeight::Bold;
            if !italic && !bold {
                if markdown {
                    out.push_str(&escape_md_text(&formatted.text));
                } else {
                    out.push_str(&formatted.text);
                }
                return;
            }
            let raw = formatted.text.as_str();
            let trimmed_start = raw.trim_start();
            let lead_len = raw.len() - trimmed_start.len();
            let core = trimmed_start.trim_end();
            let trail_start = lead_len + core.len();
            out.push_str(&raw[..lead_len]);
            if !core.is_empty() {
                if bold {
                    out.push_str("**");
                }
                if italic {
                    out.push('*');
                }
                out.push_str(&escape_md_text(core));
                if italic {
                    out.push('*');
                }
                if bold {
                    out.push_str("**");
                }
            }
            out.push_str(&raw[trail_start..]);
        }
        ElemChild::Elem(Elem { children, .. }) => {
            for c in &children.0 {
                append_child(c, out, markdown);
            }
        }
        ElemChild::Markup(m) => {
            if markdown {
                out.push_str(&escape_md_text(m));
            } else {
                out.push_str(m);
            }
        }
        ElemChild::Link { text, url } => {
            if markdown {
                out.push_str(&format!(
                    "[{}]({})",
                    escape_md_text(&text.text),
                    encode_md_link_url(url)
                ));
            } else {
                out.push_str(&text.text);
            }
        }
        ElemChild::Transparent {
            cite_idx: _,
            format: _,
        } => {}
    }
}
