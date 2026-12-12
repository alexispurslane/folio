//! Lossless Markdown directive (`<!-- folio:block ... -->`) and YAML frontmatter
//! (`TitlePageMeta`) helpers for screenplay and title-page round-trip.

use super::block::BlockData;
use super::block_text::BlockText;
use super::flags::is_folio_annotation_line;
use super::metadata::{
    parse_yaml_scalar, split_frontmatter_fence_body, split_yaml_mapping_line, write_yaml_scalar,
};
use super::script::{ScriptElementKind, TitlePageMeta};

const TITLE_PAGE_MARKER: &str = "<!-- folio:title_page -->";

/// Emits a `<!-- folio:block <kind>[ dual] -->` directive followed by the block's text when
/// non-empty.
pub(super) fn write_script_block_markdown(
    kind: ScriptElementKind,
    text: &BlockText,
    dual: bool,
    out: &mut String,
) {
    out.push_str("<!-- folio:block ");
    out.push_str(kind.as_str());
    if dual && kind == ScriptElementKind::Character {
        out.push_str(" dual");
    }
    out.push_str(" -->");
    if text.len_bytes() > 0 {
        out.push('\n');
        text.write_to(out);
    }
}

/// Returns `true` when `trimmed` is a `<!-- folio:block ... -->` directive line.
pub(super) fn is_folio_block_line(trimmed: &str) -> bool {
    trimmed.starts_with("<!-- folio:block ") && trimmed.ends_with("-->")
}

/// Parses `<!-- folio:block <kind>[ dual] -->`, sanitizing `dual = false` for non-`Character`.
pub(super) fn parse_folio_block_line(trimmed: &str) -> Option<(ScriptElementKind, bool)> {
    let inner = trimmed
        .strip_prefix("<!-- folio:block ")?
        .strip_suffix("-->")?
        .trim();
    let mut parts = inner.split_whitespace();
    let kind = ScriptElementKind::from_str_name(parts.next()?)?;
    let dual = match parts.next() {
        None => false,
        Some(flag) if flag.eq_ignore_ascii_case("dual") => {
            kind == ScriptElementKind::Character
        }
        Some(_) => return None,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((kind, dual))
}

/// Parses the body lines immediately following a `<!-- folio:block ... -->` directive into a
/// `BlockData::Script` without letting CommonMark syntax (`# `, `- `, `---`, `> `) re-type it.
pub(super) fn parse_script_block_body(
    lines: &[&str],
    i: &mut usize,
    kind: ScriptElementKind,
    dual: bool,
) -> BlockData {
    let sanitized_dual = dual && kind == ScriptElementKind::Character;
    if *i >= lines.len()
        || lines[*i].is_empty()
        || is_folio_annotation_line(lines[*i].trim())
        || is_folio_block_line(lines[*i].trim())
    {
        return BlockData::Script {
            kind,
            text: BlockText::new(),
            dual: sanitized_dual,
        };
    }
    let start = *i;
    *i += 1;
    while *i < lines.len() {
        let line = lines[*i];
        let trimmed = line.trim();
        if line.is_empty() || is_folio_annotation_line(trimmed) || is_folio_block_line(trimmed) {
            break;
        }
        *i += 1;
    }
    let slice = &lines[start..*i];
    let text = if slice.len() == 1 {
        BlockText::from_str_slice(slice[0])
    } else {
        BlockText::from(slice.join(" "))
    };
    BlockData::Script {
        kind,
        text,
        dual: sanitized_dual,
    }
}

/// Formats optional [`TitlePageMeta`] as leading YAML frontmatter (`---\n...\n---`) tagged with
/// `<!-- folio:title_page -->` so it round-trips unambiguously alongside `DocumentMetadata`.
pub(super) fn write_title_page_frontmatter(meta: &TitlePageMeta, out: &mut String) {
    out.push_str("---\n");
    let fields = [
        ("title", &meta.title),
        ("subtitle", &meta.subtitle),
        ("author", &meta.author),
        ("credit", &meta.credit),
        ("draft", &meta.draft),
        ("date", &meta.date),
        ("contact", &meta.contact),
    ];
    for (key, value) in fields {
        if let Some(val) = value {
            out.push_str(key);
            out.push_str(": ");
            write_yaml_scalar(val, out);
            out.push('\n');
        }
    }
    out.push_str("---\n");
    out.push_str(TITLE_PAGE_MARKER);
}

/// Splits and parses a leading YAML frontmatter block belonging to [`TitlePageMeta`].
///
/// Matches when either:
/// - The closing `---` is immediately followed by `<!-- folio:title_page -->`, OR
/// - The YAML contains TitlePage-exclusive keys (`credit` / `contact`) with zero
///   `DocumentMetadata`-exclusive keys and no trailing block annotations.
pub(super) fn split_leading_title_page_frontmatter(md: &str) -> (Option<TitlePageMeta>, &str) {
    let Some((raw_yaml, rest)) = split_frontmatter_fence_body(md) else {
        return (None, md);
    };

    let (has_marker, after_marker) = strip_leading_title_page_marker(rest);
    if has_marker {
        let Some((meta, _, _)) = parse_title_page_yaml(raw_yaml) else {
            return (None, md);
        };
        return ((!meta.is_empty()).then_some(meta), after_marker);
    }

    if let Some(first_line) = rest.lines().next()
        && is_folio_annotation_line(first_line.trim())
    {
        return (None, md);
    }
    let Some((meta, has_tp_only, has_doc_meta_only)) = parse_title_page_yaml(raw_yaml) else {
        return (None, md);
    };
    if has_tp_only && !has_doc_meta_only && !meta.is_empty() {
        (Some(meta), rest)
    } else {
        (None, md)
    }
}

fn strip_leading_title_page_marker(rest: &str) -> (bool, &str) {
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let first = rest[..line_end].strip_suffix('\r').unwrap_or(&rest[..line_end]);
    if first.trim() == TITLE_PAGE_MARKER {
        let next = if line_end < rest.len() {
            line_end + 1
        } else {
            rest.len()
        };
        (true, &rest[next..])
    } else {
        (false, rest)
    }
}

fn parse_title_page_yaml(raw_yaml: &str) -> Option<(TitlePageMeta, bool, bool)> {
    let mut meta = TitlePageMeta::default();
    let mut saw_non_empty = false;
    let mut saw_mapping = false;
    let mut has_tp_only = false;
    let mut has_doc_meta_only = false;

    for raw_line in raw_yaml.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        saw_non_empty = true;
        let Some((key, val_rest)) = split_yaml_mapping_line(line) else {
            if !saw_mapping {
                return None;
            }
            continue;
        };
        saw_mapping = true;
        let value = parse_yaml_scalar(val_rest);
        match key.to_ascii_lowercase().as_str() {
            "title" => meta.title = Some(value),
            "subtitle" => meta.subtitle = Some(value),
            "author" => meta.author = Some(value),
            "credit" => {
                has_tp_only = true;
                meta.credit = Some(value);
            }
            "draft" => meta.draft = Some(value),
            "date" => meta.date = Some(value),
            "contact" => {
                has_tp_only = true;
                meta.contact = Some(value);
            }
            "affiliation" | "institute" | "email" | "orcid" | "website" | "url" | "abstract"
            | "keywords" => {
                has_doc_meta_only = true;
            }
            _ => {}
        }
    }

    if saw_non_empty && !saw_mapping {
        return None;
    }
    Some((meta, has_tp_only, has_doc_meta_only))
}
