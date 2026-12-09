//! Incremental per-block Markdown parser, cursor-contextual live-preview projection,
//! citation trigger detector, heading outline extractor, and managed bibliography rewriter.
//!
//! # Invariants (`DisplayProjection::check_invariants`)
//!
//! - Every `StyledRun::display_range` lies within `0..display_text.len()` on UTF-8 char boundaries.
//! - `raw_to_display` and `display_to_raw` are monotonically non-decreasing and map within bounds.

use crate::{BlockData, DocPos, DocumentBuffer};
use std::ops::Range;

pub const BIBLIOGRAPHY_START: &str = "<!-- folio:bibliography:start -->";
pub const BIBLIOGRAPHY_END: &str = "<!-- folio:bibliography:end -->";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    Heading {
        level: u8,
        prefix_bytes: usize,
    },
    BlockQuote,
    ListItem {
        ordered: bool,
        marker: String,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    DisplayMath {
        tex: String,
    },
    Table {
        headers: Vec<String>,
        alignments: Vec<TableAlign>,
        rows: Vec<Vec<String>>,
    },
    Frontmatter {
        raw_yaml: String,
    },
    ThematicBreak,
    FootnoteDef {
        label: String,
    },
    ManagedBibliography,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationToken {
    pub key: String,
    pub locator: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineKind {
    Strong,
    Emphasis,
    StrongEmphasis,
    Code,
    Strikethrough,
    Link { url: String },
    Image { alt: String, path: String },
    InlineMath { tex: String },
    Citation { items: Vec<CitationToken> },
    FootnoteRef { label: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub raw_range: Range<usize>,
    pub content_range: Range<usize>,
    pub kind: InlineKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBlock {
    pub kind: BlockKind,
    pub inlines: Vec<InlineSpan>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineObject {
    Math { tex: String },
    Image { alt: String, path: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub code: bool,
    pub strikethrough: bool,
    pub link: bool,
    pub citation: bool,
    pub footnote_ref: bool,
    pub syntax_marker: bool,
    pub heading_level: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledRun {
    pub display_range: Range<usize>,
    pub style: RunStyle,
    pub object: Option<InlineObject>,
}

/// One rendered inline citation span inside `DisplayProjection::display_text`, enabling
/// Wikipedia-style hover cards without re-parsing the block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedCitationSpan {
    pub display_range: Range<usize>,
    pub keys: Vec<String>,
}

/// Cursor-contextual live-preview output for one Markdown block.
#[derive(Debug, Clone)]
pub struct DisplayProjection {
    pub display_text: String,
    pub runs: Vec<StyledRun>,
    pub citations: Vec<ProjectedCitationSpan>,
    raw_len: usize,
    /// Monotonic mapping segments `(raw_range, display_range)`.
    segments: Vec<(Range<usize>, Range<usize>)>,
}

impl DisplayProjection {
    /// Maps a byte offset inside the raw block to the corresponding byte offset in `display_text`.
    pub fn raw_to_display(&self, raw_byte: usize) -> usize {
        let clamped = raw_byte.min(self.raw_len);
        for (raw_r, disp_r) in &self.segments {
            if clamped < raw_r.start {
                return disp_r.start;
            }
            if clamped <= raw_r.end {
                let raw_span = raw_r.len();
                let disp_span = disp_r.len();
                if raw_span == disp_span {
                    return disp_r.start + (clamped - raw_r.start);
                }
                if clamped == raw_r.end {
                    return disp_r.end;
                }
                return disp_r.start;
            }
        }
        self.display_text.len()
    }

    /// Maps a byte offset inside `display_text` back to the corresponding byte offset in the raw block.
    pub fn display_to_raw(&self, display_byte: usize) -> usize {
        let clamped = display_byte.min(self.display_text.len());
        if clamped == self.display_text.len() {
            return self.raw_len;
        }
        for (raw_r, disp_r) in &self.segments {
            if disp_r.is_empty() {
                continue;
            }
            if clamped < disp_r.start {
                return raw_r.start;
            }
            if clamped < disp_r.end {
                let raw_span = raw_r.len();
                let disp_span = disp_r.len();
                if raw_span == disp_span {
                    return raw_r.start + (clamped - disp_r.start);
                }
                return raw_r.start;
            }
        }
        self.raw_len
    }

    /// Verifies run bounds, UTF-8 char boundaries, and monotonicity of coordinate mappings.
    pub fn check_invariants(&self) {
        let disp_len = self.display_text.len();
        for run in &self.runs {
            assert!(run.display_range.start <= run.display_range.end);
            assert!(run.display_range.end <= disp_len);
            assert!(self.display_text.is_char_boundary(run.display_range.start));
            assert!(self.display_text.is_char_boundary(run.display_range.end));
        }

        let mut prev_disp = 0usize;
        for raw in 0..=self.raw_len {
            let d = self.raw_to_display(raw);
            assert!(d <= disp_len, "raw_to_display({raw}) = {d} > {disp_len}");
            assert!(d >= prev_disp, "raw_to_display not monotonic at {raw}");
            prev_disp = d;
        }

        let mut prev_raw = 0usize;
        for d in 0..=disp_len {
            let r = self.display_to_raw(d);
            assert!(
                r <= self.raw_len,
                "display_to_raw({d}) = {r} > {}",
                self.raw_len
            );
            assert!(r >= prev_raw, "display_to_raw not monotonic at {d}");
            prev_raw = r;
        }
    }
}

/// One citation occurrence located inside a `DocumentBuffer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationOccurrence {
    pub block_idx: usize,
    pub byte_range: Range<usize>,
    pub pos_range: Range<DocPos>,
    pub items: Vec<CitationToken>,
}

/// Active `[@query` completion trigger right before the cursor (block-local byte range).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationTrigger {
    pub block_idx: usize,
    pub replace_range: Range<usize>,
    pub query: String,
}

/// Heading entry extracted for the outline drawer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingEntry {
    pub block_idx: usize,
    pub pos: DocPos,
    pub level: u8,
    pub title: String,
}

/// Parses one top-level block slice into its structural `BlockKind` and inline spans.
pub fn parse_block(block_text: &str) -> ParsedBlock {
    let trimmed = block_text.trim();
    if trimmed.is_empty() {
        return ParsedBlock {
            kind: BlockKind::Paragraph,
            inlines: Vec::new(),
        };
    }

    if trimmed.starts_with(BIBLIOGRAPHY_START) {
        return ParsedBlock {
            kind: BlockKind::ManagedBibliography,
            inlines: Vec::new(),
        };
    }

    // YAML frontmatter (`---` ... `---` or `...`).
    if let Some(raw_yaml) = try_parse_frontmatter(trimmed) {
        return ParsedBlock {
            kind: BlockKind::Frontmatter { raw_yaml },
            inlines: Vec::new(),
        };
    }

    // Fenced code block (` ``` ` or `~~~`).
    if let Some((lang, code)) = try_parse_fenced_code(trimmed) {
        return ParsedBlock {
            kind: BlockKind::CodeBlock { lang, code },
            inlines: Vec::new(),
        };
    }

    // Display LaTeX math (`$$` ... `$$`).
    if let Some(tex) = try_parse_display_math(trimmed) {
        return ParsedBlock {
            kind: BlockKind::DisplayMath { tex },
            inlines: Vec::new(),
        };
    }

    // Single-line thematic break (`---`, `***`, `___`).
    if is_thematic_break(trimmed) {
        return ParsedBlock {
            kind: BlockKind::ThematicBreak,
            inlines: Vec::new(),
        };
    }

    // ATX Heading (`# ` through `###### `).
    if let Some((level, prefix_bytes)) = try_parse_heading(block_text) {
        let inlines = parse_inlines(block_text, prefix_bytes);
        return ParsedBlock {
            kind: BlockKind::Heading {
                level,
                prefix_bytes,
            },
            inlines,
        };
    }

    // GFM Table.
    if let Some(table_kind) = try_parse_gfm_table(trimmed) {
        return ParsedBlock {
            kind: table_kind,
            inlines: Vec::new(),
        };
    }

    // Footnote definition (`[^label]: ...`).
    if let Some((label, body_start)) = try_parse_footnote_def(block_text) {
        let inlines = parse_inlines(block_text, body_start);
        return ParsedBlock {
            kind: BlockKind::FootnoteDef { label },
            inlines,
        };
    }

    // Blockquote (`> ...`).
    if block_text.trim_start().starts_with('>') {
        let inlines = parse_inlines(block_text, 0);
        return ParsedBlock {
            kind: BlockKind::BlockQuote,
            inlines,
        };
    }

    // List item (`- `, `* `, `+ `, or `1. `).
    if let Some((ordered, marker, body_start)) = try_parse_list_item(block_text) {
        let inlines = parse_inlines(block_text, body_start);
        return ParsedBlock {
            kind: BlockKind::ListItem { ordered, marker },
            inlines,
        };
    }

    ParsedBlock {
        kind: BlockKind::Paragraph,
        inlines: parse_inlines(block_text, 0),
    }
}

/// Projects a parsed block into cursor-contextual WYSIWYG display text, styled runs,
/// and bidirectional raw-to-display byte maps.
pub fn project_block<F>(
    block_text: &str,
    parsed: &ParsedBlock,
    cursor_in_block: Option<usize>,
    resolve_citation: F,
) -> DisplayProjection
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    let base_style = match parsed.kind {
        BlockKind::Heading { level, .. } => RunStyle {
            heading_level: level,
            bold: true,
            ..RunStyle::default()
        },
        _ => RunStyle::default(),
    };

    let mut display_text = String::with_capacity(block_text.len());
    let mut runs = Vec::new();
    let mut citations = Vec::new();
    let mut segments = Vec::new();

    // Optionally hide ATX heading `# ` prefix or unordered list `- ` prefix when cursor is outside it.
    let mut raw_pos = 0usize;
    if let BlockKind::Heading { prefix_bytes, .. } = parsed.kind {
        let cursor_on_prefix = cursor_in_block.is_some_and(|c| c <= prefix_bytes);
        if cursor_on_prefix {
            let d_start = display_text.len();
            display_text.push_str(&block_text[..prefix_bytes]);
            let d_end = display_text.len();
            segments.push((0..prefix_bytes, d_start..d_end));
            runs.push(StyledRun {
                display_range: d_start..d_end,
                style: RunStyle {
                    syntax_marker: true,
                    ..base_style
                },
                object: None,
            });
        } else {
            segments.push((0..prefix_bytes, 0..0));
        }
        raw_pos = prefix_bytes;
    } else if let BlockKind::ListItem { ordered: false, .. } = parsed.kind
        && let Some(prefix_bytes) = list_marker_prefix_len(block_text)
    {
        let cursor_on_prefix = cursor_in_block.is_some_and(|c| c <= prefix_bytes);
        if cursor_on_prefix {
            let d_start = display_text.len();
            display_text.push_str(&block_text[..prefix_bytes]);
            let d_end = display_text.len();
            segments.push((0..prefix_bytes, d_start..d_end));
            runs.push(StyledRun {
                display_range: d_start..d_end,
                style: RunStyle {
                    syntax_marker: true,
                    ..base_style
                },
                object: None,
            });
        } else {
            segments.push((0..prefix_bytes, 0..0));
        }
        raw_pos = prefix_bytes;
    }

    for span in &parsed.inlines {
        if span.raw_range.start < raw_pos || span.raw_range.end > block_text.len() {
            continue;
        }
        // Plain text gap before this inline span.
        if raw_pos < span.raw_range.start {
            let slice = &block_text[raw_pos..span.raw_range.start];
            let d_start = display_text.len();
            display_text.push_str(slice);
            let d_end = display_text.len();
            segments.push((raw_pos..span.raw_range.start, d_start..d_end));
            runs.push(StyledRun {
                display_range: d_start..d_end,
                style: base_style,
                object: None,
            });
        }

        let cursor_inside =
            cursor_in_block.is_some_and(|c| span.raw_range.start <= c && c <= span.raw_range.end);

        let semantic_style = style_for_inline(&span.kind, base_style);
        let marker_style = RunStyle {
            syntax_marker: true,
            ..base_style
        };

        if cursor_inside {
            // Reveal raw Markdown syntax markers around the active span.
            let d_span_start = display_text.len();
            let prefix_r = span.raw_range.start..span.content_range.start;
            let content_r = span.content_range.clone();
            let suffix_r = span.content_range.end..span.raw_range.end;

            push_verbatim(
                block_text,
                prefix_r,
                marker_style,
                &mut display_text,
                &mut runs,
                &mut segments,
            );
            push_verbatim(
                block_text,
                content_r,
                semantic_style,
                &mut display_text,
                &mut runs,
                &mut segments,
            );
            push_verbatim(
                block_text,
                suffix_r,
                marker_style,
                &mut display_text,
                &mut runs,
                &mut segments,
            );
            let d_span_end = display_text.len();
            if let InlineKind::Citation { items } = &span.kind {
                citations.push(ProjectedCitationSpan {
                    display_range: d_span_start..d_span_end,
                    keys: items.iter().map(|i| i.key.clone()).collect(),
                });
            }
        } else {
            match &span.kind {
                InlineKind::Strong
                | InlineKind::Emphasis
                | InlineKind::StrongEmphasis
                | InlineKind::Code
                | InlineKind::Strikethrough
                | InlineKind::Link { .. } => {
                    let cur_d = display_text.len();
                    if span.raw_range.start < span.content_range.start {
                        segments
                            .push((span.raw_range.start..span.content_range.start, cur_d..cur_d));
                    }
                    push_verbatim(
                        block_text,
                        span.content_range.clone(),
                        semantic_style,
                        &mut display_text,
                        &mut runs,
                        &mut segments,
                    );
                    let after_d = display_text.len();
                    if span.content_range.end < span.raw_range.end {
                        segments
                            .push((span.content_range.end..span.raw_range.end, after_d..after_d));
                    }
                }
                InlineKind::Citation { items } => {
                    let resolved = resolve_citation(items).unwrap_or_else(|| {
                        let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
                        format!("({})", keys.join("; "))
                    });
                    let d_start = display_text.len();
                    display_text.push_str(&resolved);
                    let d_end = display_text.len();
                    segments.push((span.raw_range.clone(), d_start..d_end));
                    runs.push(StyledRun {
                        display_range: d_start..d_end,
                        style: semantic_style,
                        object: None,
                    });
                    citations.push(ProjectedCitationSpan {
                        display_range: d_start..d_end,
                        keys: items.iter().map(|i| i.key.clone()).collect(),
                    });
                }
                InlineKind::InlineMath { tex } => {
                    let d_start = display_text.len();
                    display_text.push('\u{FFFC}');
                    let d_end = display_text.len();
                    segments.push((span.raw_range.clone(), d_start..d_end));
                    runs.push(StyledRun {
                        display_range: d_start..d_end,
                        style: base_style,
                        object: Some(InlineObject::Math { tex: tex.clone() }),
                    });
                }
                InlineKind::Image { alt, path } => {
                    let d_start = display_text.len();
                    display_text.push('\u{FFFC}');
                    let d_end = display_text.len();
                    segments.push((span.raw_range.clone(), d_start..d_end));
                    runs.push(StyledRun {
                        display_range: d_start..d_end,
                        style: base_style,
                        object: Some(InlineObject::Image {
                            alt: alt.clone(),
                            path: path.clone(),
                        }),
                    });
                }
                InlineKind::FootnoteRef { label } => {
                    let d_start = display_text.len();
                    display_text.push_str(label);
                    let d_end = display_text.len();
                    segments.push((span.raw_range.clone(), d_start..d_end));
                    runs.push(StyledRun {
                        display_range: d_start..d_end,
                        style: semantic_style,
                        object: None,
                    });
                }
            }
        }

        raw_pos = span.raw_range.end;
    }

    // Trailing plain text after last inline span.
    if raw_pos < block_text.len() {
        push_verbatim(
            block_text,
            raw_pos..block_text.len(),
            base_style,
            &mut display_text,
            &mut runs,
            &mut segments,
        );
    }

    DisplayProjection {
        display_text,
        runs,
        citations,
        raw_len: block_text.len(),
        segments,
    }
}

/// Projects one typed `BlockData` into cursor-contextual WYSIWYG inline display text,
/// styled runs, and bidirectional raw-to-display byte maps.
pub fn project_block_data<F>(
    data: &BlockData,
    cursor_in_block: Option<usize>,
    resolve_citation: F,
) -> DisplayProjection
where
    F: Fn(&[CitationToken]) -> Option<String>,
{
    match data {
        BlockData::Divider => DisplayProjection {
            display_text: String::new(),
            runs: Vec::new(),
            citations: Vec::new(),
            raw_len: 0,
            segments: Vec::new(),
        },
        BlockData::Code { .. }
        | BlockData::Latex { .. }
        | BlockData::Image { .. }
        | BlockData::Table { .. } => {
            let raw = data.editable_text();
            let style = RunStyle {
                code: true,
                ..RunStyle::default()
            };
            verbatim_projection(&raw, style)
        }
        BlockData::BibliographyEntry { .. } => {
            let text = data.editable_text();
            let inlines = parse_inlines(&text, 0);
            let parsed = ParsedBlock {
                kind: BlockKind::ManagedBibliography,
                inlines,
            };
            // Always project bibliography entries cleanly (hiding `*` italic markers) so
            // scholarly titles display in print italics even if clicked.
            project_block(&text, &parsed, None, resolve_citation)
        }
        BlockData::Text { .. } => {
            let text = data.editable_text();
            let parsed = ParsedBlock {
                kind: BlockKind::Paragraph,
                inlines: parse_inlines(&text, 0),
            };
            project_block(&text, &parsed, cursor_in_block, resolve_citation)
        }
        BlockData::Heading { level, .. } => {
            let text = data.editable_text();
            let parsed = ParsedBlock {
                kind: BlockKind::Heading {
                    level: (*level).clamp(1, 6),
                    prefix_bytes: 0,
                },
                inlines: parse_inlines(&text, 0),
            };
            project_block(&text, &parsed, cursor_in_block, resolve_citation)
        }
        BlockData::BulletItem { .. } | BlockData::NumberedItem { .. } | BlockData::Quote { .. } => {
            let text = data.editable_text();
            let parsed = ParsedBlock {
                kind: BlockKind::Paragraph,
                inlines: parse_inlines(&text, 0),
            };
            project_block(&text, &parsed, cursor_in_block, resolve_citation)
        }
    }
}

fn verbatim_projection(text: &str, style: RunStyle) -> DisplayProjection {
    let len = text.len();
    let runs = if len > 0 {
        vec![StyledRun {
            display_range: 0..len,
            style,
            object: None,
        }]
    } else {
        Vec::new()
    };
    let segments = if len > 0 {
        vec![(0..len, 0..len)]
    } else {
        Vec::new()
    };
    DisplayProjection {
        display_text: text.to_owned(),
        runs,
        citations: Vec::new(),
        raw_len: len,
        segments,
    }
}

/// Resolves a citation span's formatted inline display label from a precomputed key map,
/// checking the locator-qualified signature (`key@locator;...`) first and falling back to
/// bare citation keys (`key;...`).
pub fn resolve_citation_label(
    items: &[CitationToken],
    labels: &std::collections::HashMap<String, String>,
) -> Option<String> {
    let full_sig: String = items
        .iter()
        .map(|i| match &i.locator {
            Some(loc) => format!("{}@{loc}", i.key),
            None => i.key.clone(),
        })
        .collect::<Vec<_>>()
        .join(";");
    if let Some(label) = labels.get(&full_sig) {
        return Some(label.clone());
    }
    let key_sig: String = items
        .iter()
        .map(|i| i.key.as_str())
        .collect::<Vec<_>>()
        .join(";");
    labels.get(&key_sig).cloned()
}

/// Extracts all Pandoc citations inside a single block (with `block_idx == 0`; callers fill in
/// the live index during `BlockSumTree` traversal). Short-circuits in O(1) when the block does
/// not support inline Markdown or contains no `[@` sequence.
pub fn extract_block_citations(data: &BlockData) -> Vec<CitationOccurrence> {
    if !data.supports_inline_markdown() || !data.contains_citation_start() {
        return Vec::new();
    }
    let text = data.editable_text();
    let inlines = parse_inlines(&text, 0);
    let mut out = Vec::new();
    for span in inlines {
        if let InlineKind::Citation { items } = span.kind {
            let start = span.raw_range.start;
            let end = span.raw_range.end;
            out.push(CitationOccurrence {
                block_idx: 0,
                byte_range: start..end,
                pos_range: DocPos::new(0, start)..DocPos::new(0, end),
                items,
            });
        }
    }
    out
}

/// Replaces every inline Pandoc citation span inside `text` using `format_citation`, while
/// leaving all surrounding Markdown (`**bold**`, `*italic*`, `` `code` ``, `$math$`, links)
/// completely intact.
pub fn replace_inline_citations<F>(text: &str, mut format_citation: F) -> String
where
    F: FnMut(&[CitationToken]) -> String,
{
    if !text.contains("[@") {
        return text.to_owned();
    }
    let inlines = parse_inlines(text, 0);
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    for span in inlines {
        if let InlineKind::Citation { items } = span.kind
            && span.raw_range.start >= cursor
            && span.raw_range.end <= text.len()
        {
            out.push_str(&text[cursor..span.raw_range.start]);
            out.push_str(&format_citation(&items));
            cursor = span.raw_range.end;
        }
    }
    out.push_str(&text[cursor..]);
    out
}

/// Extracts all Pandoc citations in exact document order in O(C log B) time using
/// `BlockSumTree`'s cached per-block citations and subtree summary pruning.
pub fn extract_document_citations(doc: &DocumentBuffer) -> Vec<CitationOccurrence> {
    doc.collect_citations()
}

/// Extracts all typed `Heading` blocks in document order for the outline drawer.
pub fn extract_headings(doc: &DocumentBuffer) -> Vec<HeadingEntry> {
    let mut out = Vec::new();
    for (block_idx, block) in doc.iter_blocks(0..doc.block_count()).enumerate() {
        if let BlockData::Heading { level, .. } = block.data {
            let text = block.data.editable_text();
            out.push(HeadingEntry {
                block_idx,
                pos: DocPos::new(block_idx, 0),
                level,
                title: text.trim().to_owned(),
            });
        }
    }
    out
}

/// Detects an active `[@query` citation autocomplete trigger immediately preceding `cursor_in_block`.
pub fn detect_active_citation_trigger(
    block_text: &str,
    cursor_in_block: usize,
) -> Option<CitationTrigger> {
    let cursor = cursor_in_block.min(block_text.len());
    if !block_text.is_char_boundary(cursor) {
        return None;
    }
    let before = &block_text[..cursor];
    let open = before.rfind("[@")?;
    // Do not trigger citation autocomplete when `[@` sits inside an inline code span (odd backticks).
    let backticks_before = before[..open].bytes().filter(|&b| b == b'`').count();
    if backticks_before % 2 == 1 {
        return None;
    }
    let query = &before[open + 2..];
    // Closing `]`, backtick, or newline means this is not an active citation query.
    if query.contains(']') || query.contains('`') || query.contains('\n') {
        return None;
    }
    // Allow long pasted or typed URLs/DOIs (no whitespace, up to 2048 bytes) while capping
    // free-form prose queries at 80 bytes so an unclosed `[@` does not run away across a block.
    let max_len = if !query.chars().any(char::is_whitespace)
        && (query.contains("://")
            || query.contains('/')
            || query.starts_with("www.")
            || query.starts_with("doi:")
            || query.starts_with("DOI:")
            || query.starts_with("10."))
    {
        2048
    } else {
        80
    };
    if query.len() > max_len {
        return None;
    }
    let mut replace_end = cursor;
    if block_text[cursor..].starts_with(']') {
        replace_end += 1;
    }
    Some(CitationTrigger {
        block_idx: 0,
        replace_range: open..replace_end,
        query: query.to_owned(),
    })
}

/// Standard heading titles managed by `reconcile_bibliography`.
const MANAGED_BIB_HEADINGS: &[&str] = &["Works Cited", "Bibliography", "Notes", "References"];

/// Desired content for one derived `BlockData::BibliographyEntry` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BibliographyEntrySpec {
    pub cite_key: String,
    pub formatted_markdown: String,
}

/// Returns true when `idx` is the Level-2 bibliography heading immediately preceding the first
/// derived `BibliographyEntry` block in `doc`.
pub fn is_managed_bibliography_heading(doc: &DocumentBuffer, idx: usize) -> bool {
    let entries = doc.bibliography_entry_indices();
    let Some(&first_entry) = entries.first() else {
        return false;
    };
    first_entry == idx + 1 && is_standard_bib_heading_block(&doc.block(idx).data)
}

fn is_standard_bib_heading_block(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Heading { level: 2, text }
            if MANAGED_BIB_HEADINGS.iter().any(|h| *h == text.to_string().trim())
    )
}

/// Reconciles the derived bibliography section (one Level-2 `Heading` followed by one
/// `BibliographyEntry` block per cited source) against `entries` in O(E log B) time without
/// recording an undo entry.
///
/// - When `entries` is empty, removes all `BibliographyEntry` blocks and their preceding managed
///   heading.
/// - When `entries` matches the existing heading and entry blocks exactly, performs no mutation
///   and returns `false`.
pub fn reconcile_bibliography(
    doc: &mut DocumentBuffer,
    heading_title: &str,
    entries: &[BibliographyEntrySpec],
) -> bool {
    let existing = doc.bibliography_entry_indices();
    let heading_clean = heading_title.trim();

    if entries.is_empty() {
        if existing.is_empty() {
            return false;
        }
        let first = existing[0];
        let has_heading = first > 0 && is_standard_bib_heading_block(&doc.block(first - 1).data);
        let is_contiguous = existing.windows(2).all(|w| w[1] == w[0] + 1);
        if is_contiguous {
            let start = if has_heading { first - 1 } else { first };
            let count = existing.len() + usize::from(has_heading);
            doc.replace_blocks_without_undo(start, count, &[]);
        } else {
            for &idx in existing.iter().rev() {
                doc.replace_blocks_without_undo(idx, 1, &[]);
            }
            if has_heading
                && first - 1 < doc.block_count()
                && is_standard_bib_heading_block(&doc.block(first - 1).data)
            {
                doc.replace_blocks_without_undo(first - 1, 1, &[]);
            }
        }
        return true;
    }

    let first = existing.first().copied();
    let has_heading =
        first.is_some_and(|f| f > 0 && is_standard_bib_heading_block(&doc.block(f - 1).data));
    let is_contiguous = !existing.is_empty() && existing.windows(2).all(|w| w[1] == w[0] + 1);

    // Fast path: check whether existing heading + entry blocks already match 1:1.
    if is_contiguous && has_heading && existing.len() == entries.len() {
        let heading_idx = existing[0] - 1;
        let heading_matches = matches!(
            &doc.block(heading_idx).data,
            BlockData::Heading { level: 2, text } if text.to_string().trim() == heading_clean
        );
        if heading_matches {
            let all_entries_match = existing.iter().zip(entries.iter()).all(|(&idx, spec)| {
                matches!(
                    &doc.block(idx).data,
                    BlockData::BibliographyEntry { cite_key, text }
                        if cite_key == &spec.cite_key && *text == spec.formatted_markdown
                )
            });
            if all_entries_match {
                return false;
            }
        }
    }

    let mut desired = Vec::with_capacity(entries.len() + 1);
    desired.push(BlockData::heading(2, heading_clean));
    for spec in entries {
        desired.push(BlockData::BibliographyEntry {
            cite_key: spec.cite_key.clone(),
            text: ropey::Rope::from_str(&spec.formatted_markdown),
        });
    }

    if is_contiguous {
        let f = existing[0];
        let start = if has_heading { f - 1 } else { f };
        let remove_count = existing.len() + usize::from(has_heading);
        doc.replace_blocks_without_undo(start, remove_count, &desired);
    } else {
        if !existing.is_empty() {
            for &idx in existing.iter().rev() {
                doc.replace_blocks_without_undo(idx, 1, &[]);
            }
            if let Some(f) = first
                && has_heading
                && f - 1 < doc.block_count()
                && is_standard_bib_heading_block(&doc.block(f - 1).data)
            {
                doc.replace_blocks_without_undo(f - 1, 1, &[]);
            }
        }
        let end = doc.block_count();
        doc.replace_blocks_without_undo(end, 0, &desired);
    }
    true
}

fn push_verbatim(
    block_text: &str,
    raw_range: Range<usize>,
    style: RunStyle,
    display_text: &mut String,
    runs: &mut Vec<StyledRun>,
    segments: &mut Vec<(Range<usize>, Range<usize>)>,
) {
    if raw_range.is_empty() {
        return;
    }
    let d_start = display_text.len();
    display_text.push_str(&block_text[raw_range.clone()]);
    let d_end = display_text.len();
    segments.push((raw_range, d_start..d_end));
    runs.push(StyledRun {
        display_range: d_start..d_end,
        style,
        object: None,
    });
}

fn style_for_inline(kind: &InlineKind, base: RunStyle) -> RunStyle {
    match kind {
        InlineKind::Strong => RunStyle { bold: true, ..base },
        InlineKind::Emphasis => RunStyle {
            italic: true,
            ..base
        },
        InlineKind::StrongEmphasis => RunStyle {
            bold: true,
            italic: true,
            ..base
        },
        InlineKind::Code => RunStyle { code: true, ..base },
        InlineKind::Strikethrough => RunStyle {
            strikethrough: true,
            ..base
        },
        InlineKind::Link { .. } => RunStyle { link: true, ..base },
        InlineKind::Citation { .. } => RunStyle {
            citation: true,
            ..base
        },
        InlineKind::FootnoteRef { .. } => RunStyle {
            footnote_ref: true,
            ..base
        },
        InlineKind::InlineMath { .. } | InlineKind::Image { .. } => base,
    }
}

fn try_parse_frontmatter(trimmed: &str) -> Option<String> {
    let mut lines = trimmed.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let rest: Vec<&str> = lines.collect();
    if rest.is_empty() {
        return None;
    }
    let last = rest.last()?.trim();
    if last != "---" && last != "..." {
        return None;
    }
    Some(rest[..rest.len() - 1].join("\n"))
}

fn try_parse_fenced_code(trimmed: &str) -> Option<(String, String)> {
    let mut lines = trimmed.lines();
    let first = lines.next()?.trim();
    let bytes = first.as_bytes();
    let fence_ch = *bytes.first()?;
    if fence_ch != b'`' && fence_ch != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
    if count < 3 {
        return None;
    }
    let lang = first[count..].trim().to_owned();
    let mut body: Vec<&str> = lines.collect();
    if let Some(last) = body.last() {
        let lt = last.trim().as_bytes();
        if lt.len() >= count && lt.iter().all(|&b| b == fence_ch) {
            body.pop();
        }
    }
    Some((lang, body.join("\n")))
}

fn try_parse_display_math(trimmed: &str) -> Option<String> {
    // Support both single-line `$$...$$` and multi-line `$$\n...\n$$` display blocks.
    if !trimmed.contains('\n') {
        let inner = trimmed.strip_prefix("$$")?.strip_suffix("$$")?.trim();
        if !inner.is_empty() {
            return Some(inner.to_owned());
        }
        return None;
    }
    let mut lines = trimmed.lines();
    if lines.next()?.trim() != "$$" {
        return None;
    }
    let mut body: Vec<&str> = lines.collect();
    if body.last().is_some_and(|l| l.trim() == "$$") {
        body.pop();
    }
    Some(body.join("\n"))
}

fn is_thematic_break(trimmed: &str) -> bool {
    if trimmed.contains('\n') {
        return false;
    }
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.chars().next().unwrap_or(' ');
    matches!(first, '-' | '*' | '_') && compact.chars().all(|c| c == first)
}

fn try_parse_heading(block_text: &str) -> Option<(u8, usize)> {
    let bytes = block_text.as_bytes();
    let hashes = bytes.iter().take_while(|&&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    if bytes.get(hashes) == Some(&b' ') {
        Some((hashes as u8, hashes + 1))
    } else {
        None
    }
}

fn try_parse_gfm_table(trimmed: &str) -> Option<BlockKind> {
    let lines: Vec<&str> = trimmed.lines().collect();
    if lines.len() < 2 {
        return None;
    }
    if !lines[0].contains('|') || !lines[1].contains('|') {
        return None;
    }
    let sep_cells = split_table_row(lines[1]);
    if sep_cells.is_empty() {
        return None;
    }
    let mut alignments = Vec::with_capacity(sep_cells.len());
    for cell in &sep_cells {
        let c = cell.trim();
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let core = c.trim_start_matches(':').trim_end_matches(':');
        if core.is_empty() || !core.bytes().all(|b| b == b'-') {
            return None;
        }
        alignments.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (true, false) => TableAlign::Left,
            (false, true) => TableAlign::Right,
            (false, false) => TableAlign::None,
        });
    }
    let headers = split_table_row(lines[0]);
    let mut rows = Vec::new();
    for line in &lines[2..] {
        if line.contains('|') {
            rows.push(split_table_row(line));
        }
    }
    Some(BlockKind::Table {
        headers,
        alignments,
        rows,
    })
}

fn split_table_row(line: &str) -> Vec<String> {
    let trimmed = line.trim();
    let inner = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed.strip_prefix('|').unwrap_or(trimmed));
    inner.split('|').map(|c| c.trim().to_owned()).collect()
}

fn try_parse_footnote_def(block_text: &str) -> Option<(String, usize)> {
    let rest = block_text.strip_prefix("[^")?;
    let close = rest.find("]:")?;
    let label = &rest[..close];
    if label.is_empty() || label.contains(char::is_whitespace) {
        return None;
    }
    let mut body_start = 2 + close + 2;
    if block_text.as_bytes().get(body_start) == Some(&b' ') {
        body_start += 1;
    }
    Some((label.to_owned(), body_start))
}

fn list_marker_prefix_len(block_text: &str) -> Option<usize> {
    let leading = block_text.len() - block_text.trim_start_matches(' ').len();
    let rest = &block_text[leading..];
    if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        Some(leading + 2)
    } else {
        None
    }
}

fn try_parse_list_item(block_text: &str) -> Option<(bool, String, usize)> {
    let leading = block_text.len() - block_text.trim_start_matches(' ').len();
    let rest = &block_text[leading..];
    if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        return Some((false, rest[..1].to_owned(), leading + 2));
    }
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && let Some(after) = rest.as_bytes().get(digits)
        && (*after == b'.' || *after == b')')
        && rest.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return Some((true, rest[..=digits].to_owned(), leading + digits + 2));
    }
    None
}

/// Single-pass linear inline Markdown scanner supporting code spans, inline LaTeX math,
/// images, Pandoc citations, footnote references, links, bold, italic, and strikethrough.
pub fn parse_inlines(text: &str, start_offset: usize) -> Vec<InlineSpan> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = start_offset.min(len);
    let mut spans = Vec::new();

    while i < len {
        match bytes[i] {
            b'\\' => {
                // Skip escaped character.
                i += 1;
                if i < len {
                    i += text[i..].chars().next().map_or(1, char::len_utf8);
                }
            }
            b'`' => {
                let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
                let content_start = i + tick_count;
                if let Some(close_rel) = find_closing_ticks(bytes, content_start, tick_count) {
                    let content_end = content_start + close_rel;
                    let raw_end = content_end + tick_count;
                    spans.push(InlineSpan {
                        raw_range: i..raw_end,
                        content_range: content_start..content_end,
                        kind: InlineKind::Code,
                    });
                    i = raw_end;
                    continue;
                }
                i += tick_count;
            }
            b'$' if bytes.get(i + 1) != Some(&b'$') => {
                let content_start = i + 1;
                if content_start < len
                    && !bytes[content_start].is_ascii_whitespace()
                    && let Some(rel) = find_closing_dollar(bytes, content_start)
                    && rel > 0
                {
                    let content_end = content_start + rel;
                    let tex = text[content_start..content_end].to_owned();
                    let raw_end = content_end + 1;
                    spans.push(InlineSpan {
                        raw_range: i..raw_end,
                        content_range: content_start..content_end,
                        kind: InlineKind::InlineMath { tex },
                    });
                    i = raw_end;
                    continue;
                }
                i += 1;
            }
            b'!' if bytes.get(i + 1) == Some(&b'[') => {
                if let Some((alt_range, url_range, raw_end)) = parse_bracket_paren(text, i + 1) {
                    let alt = text[alt_range.clone()].to_owned();
                    let path = text[url_range].to_owned();
                    spans.push(InlineSpan {
                        raw_range: i..raw_end,
                        content_range: alt_range,
                        kind: InlineKind::Image { alt, path },
                    });
                    i = raw_end;
                    continue;
                }
                i += 1;
            }
            b'[' => {
                // Pandoc citation: `[@key]` / `[@key, p. 42; @b]`
                if bytes.get(i + 1) == Some(&b'@')
                    && let Some(close_rel) = text[i + 1..].find(']')
                {
                    let content_start = i + 1;
                    let content_end = content_start + close_rel;
                    let raw_end = content_end + 1;
                    if let Some(items) = parse_citation_items(&text[content_start..content_end]) {
                        spans.push(InlineSpan {
                            raw_range: i..raw_end,
                            content_range: content_start..content_end,
                            kind: InlineKind::Citation { items },
                        });
                        i = raw_end;
                        continue;
                    }
                }
                // Footnote reference: `[^label]` (not followed by `:`)
                if bytes.get(i + 1) == Some(&b'^')
                    && let Some(close_rel) = text[i + 2..].find(']')
                {
                    let content_start = i + 2;
                    let content_end = content_start + close_rel;
                    let raw_end = content_end + 1;
                    if bytes.get(raw_end) != Some(&b':')
                        && content_start < content_end
                        && !text[content_start..content_end].contains(char::is_whitespace)
                    {
                        spans.push(InlineSpan {
                            raw_range: i..raw_end,
                            content_range: content_start..content_end,
                            kind: InlineKind::FootnoteRef {
                                label: text[content_start..content_end].to_owned(),
                            },
                        });
                        i = raw_end;
                        continue;
                    }
                }
                // Standard Markdown link: `[label](url)`
                if let Some((label_range, url_range, raw_end)) = parse_bracket_paren(text, i) {
                    spans.push(InlineSpan {
                        raw_range: i..raw_end,
                        content_range: label_range,
                        kind: InlineKind::Link {
                            url: text[url_range].to_owned(),
                        },
                    });
                    i = raw_end;
                    continue;
                }
                i += 1;
            }
            b'~' if bytes.get(i + 1) == Some(&b'~') => {
                if let Some(rel) = text[i + 2..].find("~~")
                    && rel > 0
                {
                    let content_start = i + 2;
                    let content_end = content_start + rel;
                    spans.push(InlineSpan {
                        raw_range: i..(content_end + 2),
                        content_range: content_start..content_end,
                        kind: InlineKind::Strikethrough,
                    });
                    i = content_end + 2;
                    continue;
                }
                i += 2;
            }
            b'*' | b'_' => {
                let delim = bytes[i];
                let run_len = bytes[i..]
                    .iter()
                    .take_while(|&&b| b == delim)
                    .count()
                    .min(3);
                let marker = std::str::from_utf8(&bytes[i..i + run_len]).unwrap_or("");
                let content_start = i + run_len;
                if content_start < len
                    && !bytes[content_start].is_ascii_whitespace()
                    && let Some(rel) = text[content_start..].find(marker)
                    && rel > 0
                    && !bytes[content_start + rel - 1].is_ascii_whitespace()
                {
                    let content_end = content_start + rel;
                    let raw_end = content_end + run_len;
                    let kind = match run_len {
                        3 => InlineKind::StrongEmphasis,
                        2 => InlineKind::Strong,
                        _ => InlineKind::Emphasis,
                    };
                    spans.push(InlineSpan {
                        raw_range: i..raw_end,
                        content_range: content_start..content_end,
                        kind,
                    });
                    i = raw_end;
                    continue;
                }
                i += run_len;
            }
            _ => {
                i += text[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
    }

    spans
}

fn find_closing_ticks(bytes: &[u8], start: usize, count: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'`' {
            let run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
            if run == count {
                return Some(j - start);
            }
            j += run;
        } else {
            j += 1;
        }
    }
    None
}

fn find_closing_dollar(bytes: &[u8], start: usize) -> Option<usize> {
    let mut j = start;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
            continue;
        }
        if bytes[j] == b'\n' {
            return None;
        }
        if bytes[j] == b'$' && !bytes[j - 1].is_ascii_whitespace() {
            return Some(j - start);
        }
        j += 1;
    }
    None
}

fn parse_bracket_paren(
    text: &str,
    open_bracket: usize,
) -> Option<(Range<usize>, Range<usize>, usize)> {
    let close_bracket = open_bracket + 1 + text[open_bracket + 1..].find(']')?;
    if text.as_bytes().get(close_bracket + 1) != Some(&b'(') {
        return None;
    }
    let url_start = close_bracket + 2;
    let url_end = url_start + text[url_start..].find(')')?;
    Some((
        (open_bracket + 1)..close_bracket,
        url_start..url_end,
        url_end + 1,
    ))
}

fn parse_citation_items(inner: &str) -> Option<Vec<CitationToken>> {
    let mut items = Vec::new();
    for part in inner.split(';') {
        let p = part.trim();
        let after_at = p.strip_prefix('@')?;
        let (key_part, locator) = match after_at.split_once(',') {
            Some((k, loc)) => {
                let loc = loc.trim();
                (k.trim(), (!loc.is_empty()).then(|| loc.to_owned()))
            }
            None => (after_at.trim(), None),
        };
        if key_part.is_empty() || key_part.contains(char::is_whitespace) {
            return None;
        }
        items.push(CitationToken {
            key: key_part.to_owned(),
            locator,
        });
    }
    if items.is_empty() { None } else { Some(items) }
}
