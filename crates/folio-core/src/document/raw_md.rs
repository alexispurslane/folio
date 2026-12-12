//! Lossless single-line HTML comment fallback (`<!-- folio:raw {...} -->`) for Markdown blocks
//! whose exact content or type cannot be represented unambiguously in plain CommonMark syntax.
//!
//! Normal paragraphs, headings, lists, quotes, callouts, code blocks, LaTeX, tables, images,
//! videos, dividers, and screenplay blocks continue to serialize as clean, portable Markdown with
//! zero raw directives.

use super::block::{BlockData, parse_image_markdown};
use super::flags::is_folio_annotation_line;
use super::markdown_blocks::{
    is_fence_close, is_thematic_break, parse_fence_open, parse_gfm_callout_marker,
    strip_bullet_prefix, strip_heading_prefix, strip_numbered_prefix,
};
use super::script_md::is_folio_block_line;
use super::video_md::{format_video_markdown, parse_video_markdown};

const RAW_PREFIX: &str = "<!-- folio:raw ";
const RAW_SUFFIX: &str = "-->";

/// Returns `true` when `trimmed` is a single-line `<!-- folio:raw ... -->` directive.
pub(super) fn is_folio_raw_line(trimmed: &str) -> bool {
    trimmed.starts_with(RAW_PREFIX) && trimmed.ends_with(RAW_SUFFIX)
}

/// Parses a `<!-- folio:raw ... -->` directive line back into its exact [`BlockData`].
pub(super) fn parse_folio_raw_line(trimmed: &str) -> Option<BlockData> {
    let inner = trimmed
        .strip_prefix(RAW_PREFIX)?
        .strip_suffix(RAW_SUFFIX)?
        .trim();
    let mut data: BlockData = serde_json::from_str(inner).ok()?;
    data.sanitize_script_dual();
    Some(data)
}

/// Serializes `data` as a single-line `<!-- folio:raw <json> -->` comment, escaping `--` to
/// standard JSON `\u002d\u002d` so the comment can never break out of `<!-- ... -->`.
pub(super) fn write_raw_block_markdown(data: &BlockData, out: &mut String) {
    let json = serde_json::to_string(data).expect("BlockData JSON serialization");
    out.push_str(RAW_PREFIX);
    if json.contains("--") {
        out.push_str(&json.replace("--", r"\u002d\u002d"));
    } else {
        out.push_str(&json);
    }
    out.push_str(" -->");
}

/// Returns `true` when writing `data` in plain Markdown syntax would lose information or re-type
/// the block on re-import, requiring a `<!-- folio:raw ... -->` fallback directive instead.
pub(super) fn block_needs_raw_markdown(
    data: &BlockData,
    is_sole_unannotated_empty_text: bool,
) -> bool {
    match data {
        BlockData::Text { text } => {
            if is_sole_unannotated_empty_text {
                return false;
            }
            let cow = text.as_cow();
            text_needs_raw_markdown(&cow)
        }
        BlockData::Heading { level, text } => {
            let cow = text.as_cow();
            !(1..=6).contains(level) || has_line_break(&cow)
        }
        BlockData::BulletItem { text } => {
            let cow = text.as_cow();
            has_line_break(&cow) || bullet_looks_like_thematic_break(&cow)
        }
        BlockData::NumberedItem { text } => has_line_break(&text.as_cow()),
        BlockData::Quote { text } => {
            let cow = text.as_cow();
            has_line_break(&cow) || parse_gfm_callout_marker(&cow).is_some()
        }
        BlockData::Callout { text, .. } => has_line_break(&text.as_cow()),
        BlockData::Code { language, code } => {
            let cow = code.as_cow();
            code_needs_raw_markdown(language, &cow)
        }
        BlockData::Latex { tex } => {
            let cow = tex.as_cow();
            cow.trim() != cow.as_ref() || cow.contains('\r') || cow.contains("$$")
        }
        BlockData::Image { alt, path, .. } => {
            let md = format!("![{alt}]({path})");
            parse_image_markdown(&md).as_ref() != Some(&(alt.clone(), path.clone()))
        }
        BlockData::Video { caption, path, .. } => {
            let md = format_video_markdown(caption, path);
            parse_video_markdown(&md).as_ref() != Some(&(caption.clone(), path.clone()))
        }
        BlockData::Table { headers, rows, .. } => table_needs_raw_markdown(headers, rows),
        BlockData::Script { text, .. } => {
            let cow = text.as_cow();
            script_text_needs_raw_markdown(&cow)
        }
        BlockData::Divider
        | BlockData::DocumentMetadata(_)
        | BlockData::BibliographyEntry { .. } => false,
    }
}

fn has_line_break(s: &str) -> bool {
    s.contains('\n') || s.contains('\r')
}

fn bullet_looks_like_thematic_break(body: &str) -> bool {
    let mut dashes = 0usize;
    for b in body.bytes() {
        if b == b'-' {
            dashes += 1;
        } else if !b.is_ascii_whitespace() {
            return false;
        }
    }
    dashes >= 2
}

fn text_needs_raw_markdown(raw: &str) -> bool {
    let lead_trimmed = raw.trim_start();
    let trimmed = lead_trimmed.trim_end();
    if trimmed.is_empty() || has_line_break(raw) {
        return true;
    }
    trimmed.starts_with('>')
        || trimmed == "$$"
        || (trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() >= 4)
        || parse_fence_open(trimmed).is_some()
        || is_thematic_break(trimmed)
        || strip_heading_prefix(lead_trimmed).is_some()
        || strip_bullet_prefix(lead_trimmed).is_some()
        || strip_numbered_prefix(lead_trimmed).is_some()
        || parse_video_markdown(trimmed).is_some()
        || parse_image_markdown(trimmed).is_some()
        || is_folio_annotation_line(trimmed)
        || is_folio_block_line(trimmed)
        || is_folio_raw_line(trimmed)
        || trimmed.starts_with(crate::markdown::BIBLIOGRAPHY_START)
}

fn code_needs_raw_markdown(language: &str, code: &str) -> bool {
    language.trim() != language
        || has_line_break(language)
        || language.contains('`')
        || code.contains('\r')
        || code.ends_with('\n')
        || code.lines().any(|line| is_fence_close(line.trim(), b'`', 3))
}

fn table_needs_raw_markdown(headers: &[String], rows: &[Vec<String>]) -> bool {
    if headers.is_empty() {
        return true;
    }
    let cols = headers.len();
    let cell_unsafe =
        |c: &String| c.trim() != c.as_str() || c.contains('|') || has_line_break(c);
    if headers.iter().any(cell_unsafe) {
        return true;
    }
    rows.iter()
        .any(|row| row.len() != cols || row.iter().any(cell_unsafe))
}

fn script_text_needs_raw_markdown(raw: &str) -> bool {
    if has_line_break(raw) {
        return true;
    }
    let trimmed = raw.trim();
    is_folio_annotation_line(trimmed) || is_folio_block_line(trimmed) || is_folio_raw_line(trimmed)
}
