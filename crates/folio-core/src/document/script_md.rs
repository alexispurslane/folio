//! Lossless Markdown directive (`<!-- folio:block ... -->`) and YAML frontmatter
//! (`TitlePageMeta`) helpers for screenplay and title-page round-trip.

use super::block::BlockData;
use super::block_text::BlockText;
use super::flags::is_folio_annotation_line;
use super::metadata::{
    parse_yaml_scalar, split_frontmatter_fence_body, split_yaml_mapping_line, write_yaml_scalar,
};
use super::script::{ScriptElementKind, TitlePageMeta};
use crate::markdown::{DisplayProjection, InlineKind, InlineSpan};
use std::ops::Range;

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

/// Applies screenplay-specific display rules to an already-projected inline Markdown block:
///
/// - `SceneHeading` sets bold weight on all non-syntax runs.
/// - Uppercase elements (`SceneHeading | Character | Transition | Shot`) uppercase display text
///   while preserving citations (`[@cite]`), footnote references, inline math, autolinks, and
///   link URLs verbatim, rebuilding all byte ranges and monotonic coordinate segments so
///   `raw_to_display` and `display_to_raw` stay exact even when Unicode uppercasing changes byte
///   length (for example `ﬁ` -> `FI`, `İ` -> `I\u{0307}`, `ß` -> `SS`).
pub(crate) fn apply_script_projection(
    kind: Option<ScriptElementKind>,
    raw: &str,
    inlines: &[InlineSpan],
    mut proj: DisplayProjection,
) -> DisplayProjection {
    let Some(kind) = kind else {
        return proj;
    };

    if kind == ScriptElementKind::SceneHeading {
        for run in &mut proj.runs {
            if !run.style.is_syntax_marker() {
                run.style.set_bold(true);
            }
        }
    }

    if !kind.is_uppercase() || !proj.display_text.chars().any(char::is_lowercase) {
        return proj;
    }

    let preserved = collect_preserved_display_ranges(raw, inlines, &proj);
    let old_display = std::mem::take(&mut proj.display_text);
    let (new_display, old_to_new) = uppercase_display_with_offset_map(&old_display, &preserved);

    for run in &mut proj.runs {
        run.display_range = old_to_new[run.display_range.start]..old_to_new[run.display_range.end];
    }
    for cit in &mut proj.citations {
        cit.display_range = old_to_new[cit.display_range.start]..old_to_new[cit.display_range.end];
    }
    for link in &mut proj.links {
        link.display_range =
            old_to_new[link.display_range.start]..old_to_new[link.display_range.end];
    }

    let old_segments = std::mem::take(&mut proj.segments);
    proj.segments = rebuild_uppercased_segments(raw, &old_display, &old_segments, &old_to_new);
    proj.display_text = new_display;
    proj
}

fn collect_preserved_display_ranges(
    raw: &str,
    inlines: &[InlineSpan],
    proj: &DisplayProjection,
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for run in &proj.runs {
        if run.style.is_citation() || run.style.is_footnote_ref() || run.object.is_some() {
            ranges.push(run.display_range.clone());
        }
    }
    for span in inlines {
        let raw_preserve = match &span.kind {
            InlineKind::Citation { .. }
            | InlineKind::FootnoteRef { .. }
            | InlineKind::InlineMath { .. }
            | InlineKind::Image { .. } => Some(span.raw_range.clone()),
            InlineKind::Link { .. } => {
                if raw.as_bytes().get(span.raw_range.start) == Some(&b'[') {
                    Some(span.content_range.end..span.raw_range.end)
                } else {
                    Some(span.raw_range.clone())
                }
            }
            _ => None,
        };
        if let Some(rr) = raw_preserve {
            let ds = proj.raw_to_display(rr.start);
            let de = proj.raw_to_display(rr.end);
            if ds < de {
                ranges.push(ds..de);
            }
        }
    }
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for r in ranges {
        if let Some(last) = merged.last_mut()
            && r.start <= last.end
        {
            last.end = last.end.max(r.end);
        } else {
            merged.push(r);
        }
    }
    merged
}

fn uppercase_display_with_offset_map(
    old_display: &str,
    preserved: &[Range<usize>],
) -> (String, Vec<usize>) {
    let mut new_display = String::with_capacity(old_display.len());
    let mut old_to_new = vec![0usize; old_display.len() + 1];
    let mut p_idx = 0usize;

    for (idx, ch) in old_display.char_indices() {
        while p_idx < preserved.len() && preserved[p_idx].end <= idx {
            p_idx += 1;
        }
        let is_preserved = p_idx < preserved.len()
            && preserved[p_idx].start <= idx
            && idx < preserved[p_idx].end;
        let new_start = new_display.len();
        old_to_new[idx] = new_start;
        if is_preserved {
            new_display.push(ch);
        } else {
            for up in ch.to_uppercase() {
                new_display.push(up);
            }
        }
        for slot in &mut old_to_new[(idx + 1)..(idx + ch.len_utf8())] {
            *slot = new_start;
        }
    }
    old_to_new[old_display.len()] = new_display.len();
    (new_display, old_to_new)
}

fn rebuild_uppercased_segments(
    raw: &str,
    old_display: &str,
    old_segments: &[(Range<usize>, Range<usize>)],
    old_to_new: &[usize],
) -> Vec<(Range<usize>, Range<usize>)> {
    let mut out: Vec<(Range<usize>, Range<usize>)> = Vec::with_capacity(old_segments.len());

    for (raw_r, old_disp_r) in old_segments {
        let new_start = old_to_new[old_disp_r.start];
        let new_end = old_to_new[old_disp_r.end];
        let is_verbatim = !old_disp_r.is_empty()
            && raw_r.len() == old_disp_r.len()
            && raw.get(raw_r.clone()) == old_display.get(old_disp_r.clone());

        if is_verbatim {
            push_verbatim_uppercased_segments(raw, raw_r, old_disp_r.start, old_to_new, &mut out);
        } else {
            out.push((raw_r.clone(), new_start..new_end));
        }
    }

    out
}

fn push_verbatim_uppercased_segments(
    raw: &str,
    raw_r: &Range<usize>,
    old_disp_start: usize,
    old_to_new: &[usize],
    out: &mut Vec<(Range<usize>, Range<usize>)>,
) {
    let mut pending: Option<(Range<usize>, Range<usize>)> = None;
    for (rel, ch) in raw[raw_r.clone()].char_indices() {
        let ch_len = ch.len_utf8();
        let ch_raw = (raw_r.start + rel)..(raw_r.start + rel + ch_len);
        let ch_new = old_to_new[old_disp_start + rel]..old_to_new[old_disp_start + rel + ch_len];
        let can_merge = ch_raw.len() == ch_new.len()
            && pending
                .as_ref()
                .is_some_and(|(pr, pd)| pr.end == ch_raw.start && pd.end == ch_new.start);

        if can_merge {
            if let Some((ref mut pr, ref mut pd)) = pending {
                pr.end = ch_raw.end;
                pd.end = ch_new.end;
            }
            continue;
        }
        if let Some(prev) = pending.take() {
            out.push(prev);
        }
        if ch_raw.len() == ch_new.len() {
            pending = Some((ch_raw, ch_new));
        } else {
            out.push((ch_raw, ch_new));
        }
    }
    if let Some(prev) = pending {
        out.push(prev);
    }
}
