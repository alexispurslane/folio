//! Fixed-schema singleton [`DocumentMetadata`] block payload and lossless standard YAML
//! frontmatter (`---\n...\n---`) parser and serializer.

use super::block::BlockData;
use super::flags::{
    AnnotatedBlock, consume_leading_annotations, is_folio_annotation_line,
    is_multiline_folio_comment_open,
};
use super::md_escape::normalize_crlf_to_lf;
use std::borrow::Cow;
use serde::{Deserialize, Serialize};

/// Default reserved logical height (pixels) for the inline interactive Document Metadata form card.
pub const DOCUMENT_METADATA_HEIGHT_PX: f32 = 408.0;

/// Closed four-variant category for indexed document entities across prose and screenplays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntityCategory {
    Character,
    Location,
    Concept,
    Term,
}

impl EntityCategory {
    pub const ALL: [Self; 4] = [
        Self::Character,
        Self::Location,
        Self::Concept,
        Self::Term,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Character => "Character",
            Self::Location => "Location",
            Self::Concept => "Concept",
            Self::Term => "Term",
        }
    }

    pub const fn plural_label(self) -> &'static str {
        match self {
            Self::Character => "Characters",
            Self::Location => "Locations",
            Self::Concept => "Concepts",
            Self::Term => "Terms",
        }
    }

    pub const fn as_yaml_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Location => "location",
            Self::Concept => "concept",
            Self::Term => "term",
        }
    }

    pub fn from_yaml_str(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("character") {
            Some(Self::Character)
        } else if trimmed.eq_ignore_ascii_case("location") {
            Some(Self::Location)
        } else if trimmed.eq_ignore_ascii_case("concept") {
            Some(Self::Concept)
        } else if trimmed.eq_ignore_ascii_case("term") {
            Some(Self::Term)
        } else {
            None
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Explicit entity definition persisted inside [`DocumentMetadata::entities`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityEntry {
    pub canonical_name: String,
    pub category: EntityCategory,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub case_sensitive: bool,
}

/// Fixed-schema document metadata stored in a singleton `BlockData::DocumentMetadata` block.
///
/// Covers both scholarly frontmatter and screenplay title-page fields in one authoritative store.
/// Serializes as standard YAML frontmatter at the top of `.md` files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DocumentMetadata {
    pub title: String,
    pub subtitle: String,
    pub author: String,
    pub affiliation: String,
    pub email: String,
    pub orcid: String,
    pub website: String,
    pub date: String,
    #[serde(rename = "abstract")]
    pub abstract_text: String,
    pub keywords: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credit: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub draft: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub contact: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entities: Vec<EntityEntry>,
    /// Unrecognized top-level YAML frontmatter entries preserved verbatim across open/save.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_yaml: Vec<String>,
}

/// Identifies one editable core field inside [`DocumentMetadata`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DocumentMetadataField {
    Title,
    Subtitle,
    Author,
    Affiliation,
    Email,
    Orcid,
    Website,
    Date,
    Abstract,
    Keywords,
    Credit,
    Draft,
    Contact,
}

impl DocumentMetadata {
    pub fn is_empty(&self) -> bool {
        self.title.is_empty()
            && self.subtitle.is_empty()
            && self.author.is_empty()
            && self.affiliation.is_empty()
            && self.email.is_empty()
            && self.orcid.is_empty()
            && self.website.is_empty()
            && self.date.is_empty()
            && self.abstract_text.is_empty()
            && self.keywords.is_empty()
            && self.credit.is_empty()
            && self.draft.is_empty()
            && self.contact.is_empty()
            && self.entities.is_empty()
            && self.extra_yaml.is_empty()
    }

    /// Returns `true` when any screenplay title-page field (`credit`, `draft`, or `contact`) is set.
    pub fn has_title_page_fields(&self) -> bool {
        !self.credit.is_empty() || !self.draft.is_empty() || !self.contact.is_empty()
    }

    /// Returns `true` when any scholarly metadata field is set.
    pub fn has_scholarly_fields(&self) -> bool {
        !self.affiliation.is_empty()
            || !self.email.is_empty()
            || !self.orcid.is_empty()
            || !self.website.is_empty()
            || !self.keywords.is_empty()
            || !self.abstract_text.is_empty()
    }

    /// Returns trimmed `contact` when non-empty, otherwise joins non-empty trimmed `email` and
    /// `website` with `"\n"`.
    pub fn effective_contact(&self) -> Option<String> {
        let contact = self.contact.trim();
        if !contact.is_empty() {
            return Some(contact.to_owned());
        }
        let fallback: Vec<&str> = [self.email.trim(), self.website.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
        (!fallback.is_empty()).then(|| fallback.join("\n"))
    }

    pub fn get_field(&self, field: DocumentMetadataField) -> &str {
        match field {
            DocumentMetadataField::Title => &self.title,
            DocumentMetadataField::Subtitle => &self.subtitle,
            DocumentMetadataField::Author => &self.author,
            DocumentMetadataField::Affiliation => &self.affiliation,
            DocumentMetadataField::Email => &self.email,
            DocumentMetadataField::Orcid => &self.orcid,
            DocumentMetadataField::Website => &self.website,
            DocumentMetadataField::Date => &self.date,
            DocumentMetadataField::Abstract => &self.abstract_text,
            DocumentMetadataField::Keywords => &self.keywords,
            DocumentMetadataField::Credit => &self.credit,
            DocumentMetadataField::Draft => &self.draft,
            DocumentMetadataField::Contact => &self.contact,
        }
    }

    pub fn set_field(&mut self, field: DocumentMetadataField, value: String) {
        match field {
            DocumentMetadataField::Title => self.title = value,
            DocumentMetadataField::Subtitle => self.subtitle = value,
            DocumentMetadataField::Author => self.author = value,
            DocumentMetadataField::Affiliation => self.affiliation = value,
            DocumentMetadataField::Email => self.email = value,
            DocumentMetadataField::Orcid => self.orcid = value,
            DocumentMetadataField::Website => self.website = value,
            DocumentMetadataField::Date => self.date = value,
            DocumentMetadataField::Abstract => self.abstract_text = value,
            DocumentMetadataField::Keywords => self.keywords = value,
            DocumentMetadataField::Credit => self.credit = value,
            DocumentMetadataField::Draft => self.draft = value,
            DocumentMetadataField::Contact => self.contact = value,
        }
    }

    /// Fills any currently blank (whitespace-only) fields from `inferred` without overwriting
    /// user-entered values. Returns `true` when at least one field changed.
    pub fn fill_blank_from(&mut self, inferred: &Self) -> bool {
        let mut changed = false;
        let fields = [
            DocumentMetadataField::Title,
            DocumentMetadataField::Subtitle,
            DocumentMetadataField::Author,
            DocumentMetadataField::Affiliation,
            DocumentMetadataField::Email,
            DocumentMetadataField::Orcid,
            DocumentMetadataField::Website,
            DocumentMetadataField::Date,
            DocumentMetadataField::Abstract,
            DocumentMetadataField::Keywords,
            DocumentMetadataField::Credit,
            DocumentMetadataField::Draft,
            DocumentMetadataField::Contact,
        ];
        for field in fields {
            let cur = self.get_field(field);
            let next = inferred.get_field(field);
            if cur.trim().is_empty() && !next.trim().is_empty() {
                self.set_field(field, next.to_owned());
                changed = true;
            }
        }
        changed
    }
}

/// Formats `meta` as standard YAML frontmatter (`---\n...\n---`) into `out`.
pub fn write_yaml_frontmatter(meta: &DocumentMetadata, out: &mut String) {
    out.push_str("---\n");
    write_opt_scalar_field("title", &meta.title, out);
    write_opt_scalar_field("subtitle", &meta.subtitle, out);
    write_opt_scalar_field("credit", &meta.credit, out);
    write_opt_scalar_field("author", &meta.author, out);
    write_opt_scalar_field("affiliation", &meta.affiliation, out);
    write_opt_scalar_field("email", &meta.email, out);
    write_opt_scalar_field("orcid", &meta.orcid, out);
    write_opt_scalar_field("website", &meta.website, out);
    write_opt_scalar_field("draft", &meta.draft, out);
    write_opt_scalar_field("date", &meta.date, out);
    if !meta.keywords.is_empty() {
        write_yaml_keywords(&meta.keywords, out);
    }
    if !meta.contact.is_empty() {
        write_yaml_multiline_field("contact", &meta.contact, out);
    }
    if !meta.abstract_text.is_empty() {
        write_yaml_multiline_field("abstract", &meta.abstract_text, out);
    }
    if !meta.entities.is_empty() {
        write_yaml_entities(&meta.entities, out);
    }
    for raw_entry in &meta.extra_yaml {
        if !raw_entry.is_empty() {
            out.push_str(raw_entry);
            out.push('\n');
        }
    }
    out.push_str("---");
}

fn write_yaml_entities(entities: &[EntityEntry], out: &mut String) {
    out.push_str("entities:\n");
    for entry in entities {
        out.push_str("  - name: ");
        write_yaml_scalar(&entry.canonical_name, out);
        out.push('\n');
        out.push_str("    category: ");
        out.push_str(entry.category.as_yaml_str());
        out.push('\n');
        if !entry.aliases.is_empty() {
            out.push_str("    aliases: [");
            for (idx, alias) in entry.aliases.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                if is_safe_flow_yaml_scalar(alias) {
                    out.push_str(alias);
                } else {
                    write_yaml_double_quoted(alias, out);
                }
            }
            out.push_str("]\n");
        }
        if entry.case_sensitive {
            out.push_str("    case_sensitive: true\n");
        }
    }
}

fn write_opt_scalar_field(key: &str, value: &str, out: &mut String) {
    if value.is_empty() {
        return;
    }
    out.push_str(key);
    out.push_str(": ");
    write_yaml_scalar(value, out);
    out.push('\n');
}

/// Formats a single non-canonical top-level YAML key/value pair into a canonical `extra_yaml`
/// entry, returning `None` if `key` is a known frontmatter key or cannot form a valid YAML key.
pub(crate) fn format_extra_yaml_entry(key: &str, value: &str) -> Option<String> {
    if value.is_empty() || is_known_yaml_key(key) {
        return None;
    }
    let mut out = String::new();
    write_yaml_multiline_field(key, value, &mut out);
    let trimmed = out.trim_end_matches('\n').to_owned();
    is_valid_extra_yaml_entry(&trimmed).then_some(trimmed)
}

fn write_yaml_multiline_field(key: &str, value: &str, out: &mut String) {
    let can_block = value.contains('\n')
        && !value.contains('\r')
        && !value.contains('\t')
        && !value.starts_with(char::is_whitespace)
        && !value.ends_with('\n')
        && !value.chars().any(|c| c != '\n' && c.is_control())
        && !value
            .split('\n')
            .any(|l| !l.is_empty() && l.trim().is_empty())
        && value.split('\n').next_back().is_some_and(|l| !l.is_empty());
    if can_block {
        out.push_str(key);
        out.push_str(": |-\n");
        for line in value.split('\n') {
            if !line.is_empty() {
                out.push_str("  ");
                out.push_str(line);
            }
            out.push('\n');
        }
    } else {
        write_opt_scalar_field(key, value, out);
    }
}

fn write_yaml_keywords(value: &str, out: &mut String) {
    let parts: Vec<&str> = value.split(", ").collect();
    let clean_flow = parts.iter().all(|p| {
        !p.is_empty()
            && p.trim() == *p
            && !p.contains(',')
            && !p.contains('\n')
            && !p.contains('\r')
    });
    if clean_flow {
        out.push_str("keywords: [");
        for (idx, item) in parts.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            if is_safe_flow_yaml_scalar(item) {
                out.push_str(item);
            } else {
                write_yaml_double_quoted(item, out);
            }
        }
        out.push_str("]\n");
    } else {
        write_opt_scalar_field("keywords", value, out);
    }
}

fn is_safe_plain_yaml_scalar(value: &str) -> bool {
    if value.is_empty() || value.trim() != value {
        return false;
    }
    if value.chars().any(char::is_control) {
        return false;
    }
    let first = value.as_bytes()[0];
    if matches!(
        first,
        b'-' | b'?'
            | b':'
            | b','
            | b'['
            | b']'
            | b'{'
            | b'}'
            | b'#'
            | b'&'
            | b'*'
            | b'!'
            | b'|'
            | b'>'
            | b'\''
            | b'"'
            | b'%'
            | b'@'
            | b'`'
    ) {
        return false;
    }
    if value.contains(": ") || value.contains(" #") || value.ends_with(':') {
        return false;
    }
    !matches!(
        value.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
    )
}

fn is_safe_flow_yaml_scalar(value: &str) -> bool {
    is_safe_plain_yaml_scalar(value)
        && !value.contains(',')
        && !value.contains('[')
        && !value.contains(']')
        && !value.contains('{')
        && !value.contains('}')
        && !value.contains('\'')
        && !value.contains('"')
}

fn write_yaml_scalar(value: &str, out: &mut String) {
    if is_safe_plain_yaml_scalar(value) {
        out.push_str(value);
    } else {
        write_yaml_double_quoted(value, out);
    }
}

fn write_yaml_double_quoted(value: &str, out: &mut String) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
}

/// Strips and parses a leading YAML frontmatter block (`---\n...\n---` or `...`) at the very
/// start of `md`, returning `(Some(annotated_metadata_block), remaining_markdown)`.
///
/// Immediately-following Folio annotation comments (with no intervening blank line) attach to
/// the metadata block so flags and margin comments on it round-trip losslessly while keeping
/// line 1 strictly `---` for standard Markdown tools.
pub fn split_leading_frontmatter(md: &str) -> (Option<AnnotatedBlock>, &str) {
    let Some((raw_yaml, rest)) = split_frontmatter_fence_body(md) else {
        return (None, md);
    };
    let Some(meta) = parse_yaml_frontmatter(raw_yaml) else {
        return (None, md);
    };

    let (annotations, remaining) = consume_trailing_frontmatter_annotations(rest);
    let block = AnnotatedBlock::annotated(BlockData::DocumentMetadata(Box::new(meta)), annotations);
    (Some(block), remaining)
}

fn split_frontmatter_fence_body(md: &str) -> Option<(&str, &str)> {
    let source = md.strip_prefix('\u{feff}').unwrap_or(md);
    let after_open = strip_frontmatter_fence_line(source, "---")?;
    let (body_end, after_close) = find_frontmatter_close_span(after_open)?;
    Some((&after_open[..body_end], &after_open[after_close..]))
}

fn strip_frontmatter_fence_line<'a>(s: &'a str, fence: &str) -> Option<&'a str> {
    let line_end = s.find('\n')?;
    let first_line = s[..line_end].strip_suffix('\r').unwrap_or(&s[..line_end]);
    if first_line.trim() == fence {
        Some(&s[line_end + 1..])
    } else {
        None
    }
}

fn find_frontmatter_close_span(after_open: &str) -> Option<(usize, usize)> {
    let bytes = after_open.as_bytes();
    let mut pos = 0usize;
    while pos <= bytes.len() {
        let line_end = bytes[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |rel| pos + rel);
        let raw_line = &after_open[pos..line_end];
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let next_pos = if line_end < bytes.len() {
            line_end + 1
        } else {
            bytes.len()
        };
        let no_trail = line.trim_end();
        if no_trail == "---" || no_trail == "..." {
            return Some((pos, next_pos));
        }
        if line_end == bytes.len() {
            break;
        }
        pos = next_pos;
    }
    None
}

fn consume_trailing_frontmatter_annotations(rest: &str) -> (super::flags::BlockAnnotations, &str) {
    let mut line_starts = Vec::new();
    let mut lines = Vec::new();
    let mut cursor = 0usize;
    let mut in_multiline_comment = false;
    while cursor < rest.len() {
        let line_end = rest[cursor..]
            .find('\n')
            .map_or(rest.len(), |rel| cursor + rel);
        let line = rest[cursor..line_end]
            .strip_suffix('\r')
            .unwrap_or(&rest[cursor..line_end]);
        let trimmed = line.trim();
        line_starts.push(cursor);
        lines.push(line);
        cursor = if line_end < rest.len() {
            line_end + 1
        } else {
            rest.len()
        };
        if lines.len() == 1 && !is_folio_annotation_line(trimmed) {
            return (Default::default(), rest);
        }
        if in_multiline_comment {
            if trimmed == "-->" {
                in_multiline_comment = false;
            }
            continue;
        }
        if is_multiline_folio_comment_open(trimmed) {
            in_multiline_comment = true;
            continue;
        }
        if trimmed.is_empty() {
            break;
        }
    }
    if lines.is_empty() || !is_folio_annotation_line(lines[0].trim()) {
        return (Default::default(), rest);
    }
    let mut idx = 0usize;
    let annotations = consume_leading_annotations(&lines, &mut idx);
    let consumed_bytes = if idx < line_starts.len() {
        line_starts[idx]
    } else {
        cursor
    };
    (annotations, &rest[consumed_bytes..])
}

/// Parses a YAML frontmatter body (between `---` fences) into [`DocumentMetadata`].
///
/// Returns `None` if non-empty content contains no valid `key: value` mappings so two
/// horizontal rules separated by ordinary prose are never mistaken for frontmatter.
pub fn parse_yaml_frontmatter(raw_yaml: &str) -> Option<DocumentMetadata> {
    if raw_yaml.starts_with('\n') || raw_yaml.starts_with("\r\n") {
        return None;
    }
    let lines: Vec<&str> = raw_yaml
        .lines()
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let mut meta = DocumentMetadata::default();
    let mut saw_non_empty = false;
    let mut saw_mapping = false;
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            i += 1;
            continue;
        }
        saw_non_empty = true;
        let Some((key, val_rest)) = split_yaml_mapping_line(line) else {
            // Unrecognized non-mapping top-level line: if we haven't seen any YAML mapping,
            // reject this block as non-frontmatter (e.g. prose between two `---` dividers).
            if !saw_mapping {
                return None;
            }
            i += 1;
            continue;
        };
        saw_mapping = true;
        i += 1;
        if key.eq_ignore_ascii_case("entities") {
            meta.entities = consume_yaml_entities(val_rest, &lines, &mut i);
        } else if is_known_yaml_key(key) {
            let parsed_val = parse_yaml_field_value(key, val_rest, &lines, &mut i);
            apply_parsed_yaml_field(&mut meta, key, parsed_val);
        } else {
            meta.extra_yaml
                .push(consume_unknown_yaml_entry(line, &lines, &mut i));
        }
    }

    if saw_non_empty && !saw_mapping {
        return None;
    }
    Some(meta)
}

fn split_yaml_mapping_line(line: &str) -> Option<(&str, &str)> {
    if line.starts_with(' ') || line.starts_with('\t') {
        return None;
    }
    let colon = line.find(':')?;
    let key = line[..colon].trim();
    let valid_key = !key.is_empty()
        && (key.eq_ignore_ascii_case("draft date")
            || key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    if !valid_key {
        return None;
    }
    let after = &line[colon + 1..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    Some((key, after.trim()))
}

fn parse_yaml_field_value(key: &str, val_rest: &str, lines: &[&str], i: &mut usize) -> String {
    if matches!(val_rest, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
        let folded = val_rest.starts_with('>');
        let keep_trailing = val_rest.ends_with('+');
        return consume_yaml_block_scalar(lines, i, folded, keep_trailing);
    }
    if val_rest.is_empty() {
        if let Some(items) = consume_yaml_block_list(lines, i) {
            return items.join(", ");
        }
        return String::new();
    }
    if key.eq_ignore_ascii_case("keywords")
        && let Some(items) = parse_yaml_flow_list(val_rest)
    {
        return items.join(", ");
    }
    parse_yaml_scalar(val_rest)
}

fn is_known_yaml_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "title"
            | "subtitle"
            | "author"
            | "credit"
            | "affiliation"
            | "institute"
            | "email"
            | "orcid"
            | "website"
            | "url"
            | "draft"
            | "date"
            | "draft_date"
            | "draft-date"
            | "draft date"
            | "contact"
            | "abstract"
            | "keywords"
            | "entities"
    )
}

fn consume_unknown_yaml_entry(first_line: &str, lines: &[&str], i: &mut usize) -> String {
    let mut collected = vec![first_line];
    while *i < lines.len() {
        let next = lines[*i];
        if next.trim().is_empty() || next.starts_with(' ') || next.starts_with('\t') {
            collected.push(next);
            *i += 1;
        } else {
            break;
        }
    }
    while collected.last().is_some_and(|l| l.trim().is_empty()) {
        collected.pop();
    }
    collected.join("\n")
}

fn canonicalize_string_lf(s: &mut String) {
    if let Cow::Owned(clean) = normalize_crlf_to_lf(s) {
        *s = clean;
    }
}

fn is_valid_extra_yaml_entry(entry: &str) -> bool {
    if entry.contains('\r') {
        return false;
    }
    let mut lines = entry.split('\n');
    let Some(first) = lines.next() else {
        return false;
    };
    let Some((key, _)) = split_yaml_mapping_line(first) else {
        return false;
    };
    if is_known_yaml_key(key) {
        return false;
    }
    let rest: Vec<&str> = lines.collect();
    if rest.last().is_some_and(|l| l.trim().is_empty()) {
        return false;
    }
    rest.iter()
        .all(|l| l.trim().is_empty() || l.starts_with(' ') || l.starts_with('\t'))
}

pub(super) fn canonicalize_document_metadata(meta: &mut DocumentMetadata) {
    meta.entities
        .retain(|entry| !entry.canonical_name.trim().is_empty());
    meta.extra_yaml.retain_mut(|raw| {
        canonicalize_string_lf(raw);
        let mut lines: Vec<&str> = raw.split('\n').collect();
        while lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.pop();
        }
        let cleaned = lines.join("\n");
        if cleaned != *raw {
            *raw = cleaned;
        }
        is_valid_extra_yaml_entry(raw)
    });
}

pub(super) fn check_document_metadata_invariants(meta: &DocumentMetadata) {
    for entry in &meta.entities {
        assert!(
            !entry.canonical_name.trim().is_empty(),
            "DocumentMetadata entity has empty canonical_name: {entry:?}"
        );
    }
    for entry in &meta.extra_yaml {
        assert!(
            is_valid_extra_yaml_entry(entry),
            "non-canonical DocumentMetadata extra_yaml entry: {entry:?}"
        );
    }
}

fn apply_parsed_yaml_field(meta: &mut DocumentMetadata, key: &str, value: String) {
    match key.to_ascii_lowercase().as_str() {
        "title" => meta.title = value,
        "subtitle" => meta.subtitle = value,
        "author" => meta.author = value,
        "credit" => meta.credit = value,
        "affiliation" | "institute" => meta.affiliation = value,
        "email" => meta.email = value,
        "orcid" => meta.orcid = value,
        "website" | "url" => meta.website = value,
        "draft" => meta.draft = value,
        "date" | "draft_date" | "draft-date" | "draft date" => meta.date = value,
        "contact" => meta.contact = value,
        "abstract" => meta.abstract_text = value,
        "keywords" => meta.keywords = value,
        _ => {}
    }
}

fn consume_yaml_block_scalar(
    lines: &[&str],
    i: &mut usize,
    folded: bool,
    keep_trailing: bool,
) -> String {
    let mut raw_lines: Vec<Option<String>> = Vec::new();
    let mut base_indent: Option<usize> = None;

    while *i < lines.len() {
        let line = lines[*i];
        if line.trim().is_empty() {
            raw_lines.push(None);
            *i += 1;
            continue;
        }
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        if indent == 0 {
            break;
        }
        let strip = *base_indent.get_or_insert(indent);
        let cut = strip.min(indent);
        raw_lines.push(Some(line[cut..].to_owned()));
        *i += 1;
    }

    if !keep_trailing {
        while raw_lines.last().is_some_and(Option::is_none) {
            raw_lines.pop();
        }
    }

    let mut out = String::new();
    for (idx, item) in raw_lines.into_iter().enumerate() {
        if idx > 0 {
            if folded && item.is_some() && !out.ends_with('\n') && !out.is_empty() {
                out.push(' ');
            } else {
                out.push('\n');
            }
        }
        if let Some(text) = item {
            out.push_str(&text);
        }
    }
    if keep_trailing && !out.is_empty() {
        out.push('\n');
    }
    out
}

fn consume_yaml_block_list(lines: &[&str], i: &mut usize) -> Option<Vec<String>> {
    let start = *i;
    let mut items = Vec::new();
    while *i < lines.len() {
        let line = lines[*i];
        let trimmed = line.trim();
        if trimmed.is_empty() {
            *i += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("- ") {
            items.push(parse_yaml_scalar(rest.trim()));
            *i += 1;
        } else if trimmed == "-" {
            items.push(String::new());
            *i += 1;
        } else {
            break;
        }
    }
    if items.is_empty() {
        *i = start;
        None
    } else {
        Some(items)
    }
}

fn parse_yaml_flow_list(s: &str) -> Option<Vec<String>> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return Some(Vec::new());
    }
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in inner.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if quote == Some('"') && ch == '\\' {
            cur.push(ch);
            escaped = true;
            continue;
        }
        if let Some(q) = quote {
            cur.push(ch);
            if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' if cur.trim().is_empty() => {
                quote = Some(ch);
                cur.push(ch);
            }
            ',' => {
                items.push(parse_yaml_scalar(cur.trim()));
                cur.clear();
            }
            other => cur.push(other),
        }
    }
    if quote.is_some() {
        return None;
    }
    items.push(parse_yaml_scalar(cur.trim()));
    Some(items)
}

fn next_indented_yaml_line<'a>(
    lines: &[&'a str],
    i: &mut usize,
    min_indent: usize,
) -> Option<(usize, &'a str)> {
    while *i < lines.len() {
        let line = lines[*i];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            *i += 1;
            continue;
        }
        let indent = line.bytes().take_while(|&b| b == b' ').count();
        if indent < min_indent {
            return None;
        }
        return Some((indent, trimmed));
    }
    None
}

fn consume_yaml_entities(val_rest: &str, lines: &[&str], i: &mut usize) -> Vec<EntityEntry> {
    if !val_rest.is_empty() {
        return Vec::new();
    }
    let mut entries = Vec::new();
    let mut current: Option<EntityEntry> = None;

    while let Some((indent, trimmed)) = next_indented_yaml_line(lines, i, 1) {
        if let Some(after_dash) = trimmed
            .strip_prefix("- ")
            .or_else(|| (trimmed == "-").then_some(""))
        {
            if let Some(entry) = current.take()
                && !entry.canonical_name.trim().is_empty()
            {
                entries.push(entry);
            }
            let mut next = EntityEntry {
                canonical_name: String::new(),
                category: EntityCategory::Character,
                aliases: Vec::new(),
                case_sensitive: false,
            };
            *i += 1;
            let item_rest = after_dash.trim();
            if !item_rest.is_empty() {
                apply_yaml_entity_kv(&mut next, item_rest, lines, i, indent + 2);
            }
            current = Some(next);
            continue;
        }
        *i += 1;
        if let Some(entry) = current.as_mut() {
            apply_yaml_entity_kv(entry, trimmed, lines, i, indent);
        }
    }

    if let Some(entry) = current
        && !entry.canonical_name.trim().is_empty()
    {
        entries.push(entry);
    }
    entries
}

fn apply_yaml_entity_kv(
    entry: &mut EntityEntry,
    kv_line: &str,
    lines: &[&str],
    i: &mut usize,
    kv_indent: usize,
) {
    let Some(colon) = kv_line.find(':') else {
        return;
    };
    let key = kv_line[..colon].trim();
    let after = &kv_line[colon + 1..];
    if !after.is_empty() && !after.starts_with(' ') && !after.starts_with('\t') {
        return;
    }
    let val = after.trim();
    if key.eq_ignore_ascii_case("name") || key.eq_ignore_ascii_case("canonical_name") {
        entry.canonical_name = parse_yaml_scalar(val);
    } else if key.eq_ignore_ascii_case("category") {
        if let Some(cat) = EntityCategory::from_yaml_str(&parse_yaml_scalar(val)) {
            entry.category = cat;
        }
    } else if key.eq_ignore_ascii_case("aliases") {
        if !val.is_empty() {
            if let Some(items) = parse_yaml_flow_list(val) {
                entry.aliases = items.into_iter().filter(|a| !a.is_empty()).collect();
            }
        } else if let Some(items) = consume_indented_yaml_list(lines, i, kv_indent) {
            entry.aliases = items.into_iter().filter(|a| !a.is_empty()).collect();
        }
    } else if key.eq_ignore_ascii_case("case_sensitive") {
        entry.case_sensitive = parse_yaml_scalar(val).eq_ignore_ascii_case("true");
    }
}

fn consume_indented_yaml_list(
    lines: &[&str],
    i: &mut usize,
    parent_indent: usize,
) -> Option<Vec<String>> {
    let start = *i;
    let mut items = Vec::new();
    while let Some((_, trimmed)) = next_indented_yaml_line(lines, i, parent_indent) {
        if let Some(rest) = trimmed.strip_prefix("- ") {
            items.push(parse_yaml_scalar(rest.trim()));
            *i += 1;
        } else {
            break;
        }
    }
    if items.is_empty() {
        *i = start;
        None
    } else {
        Some(items)
    }
}

fn parse_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        return unescape_yaml_double_quoted(&raw[1..raw.len() - 1]);
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    raw.to_owned()
}

fn unescape_yaml_double_quoted(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
