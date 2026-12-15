//! Lossless Markdown directive (`<!-- folio:block ... -->`) and display projection
//! helpers for composable screenplay blocks.

use super::block::BlockData;
use super::block_text::BlockText;
use super::flags::is_folio_annotation_line;
use super::md_escape::{unescape_directive_body, write_escaped_directive_body};
use super::script::ScriptElementKind;
use crate::markdown::{DisplayProjection, InlineKind, InlineSpan};
use std::ops::Range;

/// Parsed `<!-- folio:block ... -->` directive identifying a screenplay element, a derived
/// bibliography entry, or an empty/whitespace-only text spacer block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BlockDirective {
    Script { kind: ScriptElementKind, dual: bool },
    Bib(String),
    Text,
}

/// Emits a `<!-- folio:block bib[ <cite_key>] -->` directive followed by the formatted entry text
/// when non-empty.
pub(super) fn write_bib_block_markdown(cite_key: &str, text: &BlockText, out: &mut String) {
    out.push_str("<!-- folio:block bib");
    if !cite_key.is_empty() {
        out.push(' ');
        out.push_str(cite_key);
    }
    out.push_str(" -->");
    if text.len_bytes() > 0 {
        out.push('\n');
        let cow = text.as_cow();
        write_escaped_directive_body(&cow, out);
    }
}

/// Emits a `<!-- folio:block <kind>[ dual] -->` directive followed by the block's text when
/// non-empty, escaping any leading Folio directive line with `\` so it stays visibly outside
/// HTML comments.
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
        let cow = text.as_cow();
        write_escaped_directive_body(&cow, out);
    }
}

/// Emits a `<!-- folio:block text -->` directive for an empty spacer or whitespace-only `Text`
/// block (which holds zero visible characters).
pub(super) fn write_text_directive_markdown(text: &BlockText, out: &mut String) {
    out.push_str("<!-- folio:block text -->");
    if text.len_bytes() > 0 {
        out.push('\n');
        let cow = text.as_cow();
        write_escaped_directive_body(&cow, out);
    }
}

/// Returns `true` when `trimmed` is a `<!-- folio:block ... -->` directive line.
pub(super) fn is_folio_block_line(trimmed: &str) -> bool {
    trimmed.starts_with("<!-- folio:block ") && trimmed.ends_with("-->")
}

/// Parses `<!-- folio:block <kind>[ dual] -->`, `<!-- folio:block bib[ <cite_key>] -->`, or
/// `<!-- folio:block text -->`, sanitizing `dual = false` for non-`Character`.
pub(super) fn parse_folio_block_line(trimmed: &str) -> Option<BlockDirective> {
    let inner = trimmed
        .strip_prefix("<!-- folio:block ")?
        .strip_suffix("-->")?
        .trim();
    if inner.eq_ignore_ascii_case("text") {
        return Some(BlockDirective::Text);
    }
    if inner.eq_ignore_ascii_case("bib") {
        return Some(BlockDirective::Bib(String::new()));
    }
    if let Some(rest) = inner
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("bib "))
        .map(|_| inner[4..].trim())
    {
        return Some(BlockDirective::Bib(rest.to_owned()));
    }
    let mut parts = inner.split_whitespace();
    let first = parts.next()?;
    let kind = ScriptElementKind::from_str_name(first)?;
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
    Some(BlockDirective::Script { kind, dual })
}

fn parse_directive_body_text(lines: &[&str], i: &mut usize) -> BlockText {
    if *i >= lines.len()
        || lines[*i].is_empty()
        || is_folio_annotation_line(lines[*i].trim())
        || is_folio_block_line(lines[*i].trim())
    {
        return BlockText::new();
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
    if slice.len() == 1 {
        BlockText::from_str_slice(&unescape_directive_body(slice[0]))
    } else {
        let mut joined = unescape_directive_body(slice[0]).into_owned();
        for &line in &slice[1..] {
            joined.push(' ');
            joined.push_str(line);
        }
        BlockText::from(joined)
    }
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
    let text = parse_directive_body_text(lines, i);
    BlockData::Script {
        kind,
        text,
        dual: sanitized_dual,
    }
}

/// Parses the body lines immediately following a `<!-- folio:block bib[ <cite_key>] -->`
/// directive into a `BlockData::BibliographyEntry`.
pub(super) fn parse_bib_block_body(
    lines: &[&str],
    i: &mut usize,
    cite_key: String,
) -> BlockData {
    BlockData::BibliographyEntry {
        cite_key,
        text: parse_directive_body_text(lines, i),
    }
}

/// Parses the body lines immediately following a `<!-- folio:block text -->` directive into a
/// `BlockData::Text` (preserving empty spacers and whitespace-only blocks losslessly).
pub(super) fn parse_text_block_body(lines: &[&str], i: &mut usize) -> BlockData {
    BlockData::Text {
        text: parse_directive_body_text(lines, i),
    }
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
    for tag in &mut proj.entity_tags {
        tag.display_range =
            old_to_new[tag.display_range.start]..old_to_new[tag.display_range.end];
    }

    let old_segments = std::mem::take(&mut proj.segments);
    proj.segments = rebuild_uppercased_segments(raw, &old_display, &old_segments, &old_to_new);
    proj.segment_kinds.clear();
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
