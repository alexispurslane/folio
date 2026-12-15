//! Cursor-contextual WYSIWYG display projection for Markdown and screenplay blocks.
//!
//! # Invariants (`DisplayProjection::check_invariants`)
//!
//! - Every `StyledRun::display_range` lies within `0..display_text.len()` on UTF-8 char boundaries.
//! - Every `EntityTagSpan::display_range` lies within `0..display_text.len()` and `raw_range`
//!   within `0..raw_len`.
//! - `raw_to_display` and `display_to_raw` are monotonically non-decreasing and map within bounds.

use super::inlines::parse_inlines;
use super::{BlockKind, CitationToken, InlineKind, InlineSpan, ParsedBlock};
use crate::BlockData;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineObject {
    Math { tex: String },
    Image { alt: String, path: String },
}

/// Compact bitflag style attributes for one projected display run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct RunStyle {
    flags: u16,
    pub heading_level: u8,
}

impl RunStyle {
    const BOLD: u16 = 1 << 0;
    const ITALIC: u16 = 1 << 1;
    const CODE: u16 = 1 << 2;
    const STRIKETHROUGH: u16 = 1 << 3;
    const LINK: u16 = 1 << 4;
    const CITATION: u16 = 1 << 5;
    const FOOTNOTE_REF: u16 = 1 << 6;
    const SYNTAX_MARKER: u16 = 1 << 7;
    const UNDERLINE: u16 = 1 << 8;
    const ENTITY_TAG: u16 = 1 << 9;

    pub const fn is_bold(&self) -> bool {
        (self.flags & Self::BOLD) != 0
    }

    pub const fn is_italic(&self) -> bool {
        (self.flags & Self::ITALIC) != 0
    }

    pub const fn is_code(&self) -> bool {
        (self.flags & Self::CODE) != 0
    }

    pub const fn is_strikethrough(&self) -> bool {
        (self.flags & Self::STRIKETHROUGH) != 0
    }

    pub const fn is_underline(&self) -> bool {
        (self.flags & Self::UNDERLINE) != 0
    }

    pub const fn is_link(&self) -> bool {
        (self.flags & Self::LINK) != 0
    }

    pub const fn is_citation(&self) -> bool {
        (self.flags & Self::CITATION) != 0
    }

    pub const fn is_footnote_ref(&self) -> bool {
        (self.flags & Self::FOOTNOTE_REF) != 0
    }

    pub const fn is_syntax_marker(&self) -> bool {
        (self.flags & Self::SYNTAX_MARKER) != 0
    }

    pub const fn is_entity_tag(&self) -> bool {
        (self.flags & Self::ENTITY_TAG) != 0
    }

    const fn with_flag(self, mask: u16, enabled: bool) -> Self {
        let flags = if enabled {
            self.flags | mask
        } else {
            self.flags & !mask
        };
        Self {
            flags,
            heading_level: self.heading_level,
        }
    }

    pub const fn with_bold(self, enabled: bool) -> Self {
        self.with_flag(Self::BOLD, enabled)
    }

    pub const fn with_italic(self, enabled: bool) -> Self {
        self.with_flag(Self::ITALIC, enabled)
    }

    pub const fn with_code(self, enabled: bool) -> Self {
        self.with_flag(Self::CODE, enabled)
    }

    pub const fn with_strikethrough(self, enabled: bool) -> Self {
        self.with_flag(Self::STRIKETHROUGH, enabled)
    }

    pub const fn with_underline(self, enabled: bool) -> Self {
        self.with_flag(Self::UNDERLINE, enabled)
    }

    pub const fn with_link(self, enabled: bool) -> Self {
        self.with_flag(Self::LINK, enabled)
    }

    pub const fn with_citation(self, enabled: bool) -> Self {
        self.with_flag(Self::CITATION, enabled)
    }

    pub const fn with_footnote_ref(self, enabled: bool) -> Self {
        self.with_flag(Self::FOOTNOTE_REF, enabled)
    }

    pub const fn with_syntax_marker(self, enabled: bool) -> Self {
        self.with_flag(Self::SYNTAX_MARKER, enabled)
    }

    pub const fn with_entity_tag(self, enabled: bool) -> Self {
        self.with_flag(Self::ENTITY_TAG, enabled)
    }

    pub const fn with_heading_level(self, heading_level: u8) -> Self {
        Self {
            flags: self.flags,
            heading_level,
        }
    }

    pub fn set_bold(&mut self, enabled: bool) {
        *self = self.with_bold(enabled);
    }

    pub fn set_italic(&mut self, enabled: bool) {
        *self = self.with_italic(enabled);
    }

    pub fn set_code(&mut self, enabled: bool) {
        *self = self.with_code(enabled);
    }

    pub fn set_strikethrough(&mut self, enabled: bool) {
        *self = self.with_strikethrough(enabled);
    }

    pub fn set_underline(&mut self, enabled: bool) {
        *self = self.with_underline(enabled);
    }

    pub fn set_link(&mut self, enabled: bool) {
        *self = self.with_link(enabled);
    }

    pub fn set_citation(&mut self, enabled: bool) {
        *self = self.with_citation(enabled);
    }

    pub fn set_footnote_ref(&mut self, enabled: bool) {
        *self = self.with_footnote_ref(enabled);
    }

    pub fn set_syntax_marker(&mut self, enabled: bool) {
        *self = self.with_syntax_marker(enabled);
    }

    pub fn set_entity_tag(&mut self, enabled: bool) {
        *self = self.with_entity_tag(enabled);
    }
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

/// One rendered unfocused inline link span inside `DisplayProjection::display_text`,
/// enabling pointer hover previews and direct click navigation without re-parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedLinkSpan {
    pub display_range: Range<usize>,
    pub raw_range: Range<usize>,
    pub target: String,
}

/// One rendered unfocused inline `[[Target]]` or `[[Target|Display]]` span inside
/// `DisplayProjection::display_text`, enabling dotted-underline rendering and direct
/// click-to-inspect navigation without re-parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityTagSpan {
    pub raw_range: Range<usize>,
    pub display_range: Range<usize>,
    pub target_name: String,
}

/// Whether a mapping segment copies raw bytes 1:1 into `display_text` or replaces a raw span
/// with synthesized/elided display text (citations, footnotes, inline math/images, hidden markers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SegmentKind {
    Verbatim,
    Replacement,
}

/// Cursor-contextual live-preview output for one Markdown block.
#[derive(Debug, Clone)]
pub struct DisplayProjection {
    pub display_text: String,
    pub runs: Vec<StyledRun>,
    pub citations: Vec<ProjectedCitationSpan>,
    pub links: Vec<ProjectedLinkSpan>,
    pub entity_tags: Vec<EntityTagSpan>,
    pub(crate) raw_len: usize,
    /// Monotonic mapping segments `(raw_range, display_range)`.
    pub(crate) segments: Vec<(Range<usize>, Range<usize>)>,
    /// Parallel tag distinguishing 1:1 verbatim segments from synthesized/elided replacements.
    pub(crate) segment_kinds: Vec<SegmentKind>,
}

impl DisplayProjection {
    /// Constructs a pre-styled [`DisplayProjection`] directly from plain display text and runs
    /// without re-parsing Markdown syntax (used by CPU table rasterization).
    #[must_use]
    pub fn from_styled_runs(display_text: String, runs: Vec<StyledRun>) -> Self {
        let len = display_text.len();
        let (segments, segment_kinds) = if len == 0 {
            (Vec::new(), Vec::new())
        } else {
            (vec![(0..len, 0..len)], vec![SegmentKind::Verbatim])
        };
        Self {
            display_text,
            runs,
            citations: Vec::new(),
            links: Vec::new(),
            entity_tags: Vec::new(),
            raw_len: len,
            segments,
            segment_kinds,
        }
    }

    fn segment_kind_at(&self, idx: usize, raw_r: &Range<usize>, disp_r: &Range<usize>) -> SegmentKind {
        self.segment_kinds.get(idx).copied().unwrap_or_else(|| {
            if !disp_r.is_empty() && raw_r.len() == disp_r.len() {
                SegmentKind::Verbatim
            } else {
                SegmentKind::Replacement
            }
        })
    }

    /// Maps a byte offset inside the raw block to the corresponding byte offset in `display_text`.
    pub fn raw_to_display(&self, raw_byte: usize) -> usize {
        let clamped = raw_byte.min(self.raw_len);
        for (idx, (raw_r, disp_r)) in self.segments.iter().enumerate() {
            if clamped < raw_r.start {
                return disp_r.start;
            }
            if clamped <= raw_r.end {
                let kind = self.segment_kind_at(idx, raw_r, disp_r);
                if kind == SegmentKind::Verbatim && raw_r.len() == disp_r.len() {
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

    /// Maps a raw UTF-8 byte range to its corresponding display range in `display_text`.
    ///
    /// Any non-empty overlap with a [`SegmentKind::Replacement`] segment expands to cover that
    /// segment's full display range so search and spell highlights never shift inside or collapse
    /// across replaced citations, footnotes, or inline objects.
    pub fn raw_range_to_display_range(&self, raw: Range<usize>) -> Range<usize> {
        let r_start = raw.start.min(self.raw_len);
        let r_end = raw.end.min(self.raw_len);
        if r_start >= r_end {
            let d = self.raw_to_display(r_start);
            return d..d;
        }
        let mut out_start: Option<usize> = None;
        let mut out_end: usize = 0;
        for (idx, (raw_r, disp_r)) in self.segments.iter().enumerate() {
            if raw_r.end <= r_start {
                continue;
            }
            if raw_r.start >= r_end {
                break;
            }
            if disp_r.is_empty() {
                continue;
            }
            let kind = self.segment_kind_at(idx, raw_r, disp_r);
            let (seg_d_start, seg_d_end) =
                if kind == SegmentKind::Verbatim && raw_r.len() == disp_r.len() {
                    let lo = r_start.max(raw_r.start) - raw_r.start;
                    let hi = r_end.min(raw_r.end) - raw_r.start;
                    (disp_r.start + lo, disp_r.start + hi)
                } else {
                    (disp_r.start, disp_r.end)
                };
            if seg_d_start < seg_d_end {
                out_start = Some(out_start.map_or(seg_d_start, |prev| prev.min(seg_d_start)));
                out_end = out_end.max(seg_d_end);
            }
        }
        if let Some(s) = out_start {
            s..out_end
        } else {
            let d = self.raw_to_display(r_start);
            d..d
        }
    }

    /// Maps a byte offset inside `display_text` back to the corresponding byte offset in the raw block.
    pub fn display_to_raw(&self, display_byte: usize) -> usize {
        let clamped = display_byte.min(self.display_text.len());
        if clamped == self.display_text.len() {
            return self.raw_len;
        }
        for (idx, (raw_r, disp_r)) in self.segments.iter().enumerate() {
            if disp_r.is_empty() {
                continue;
            }
            if clamped < disp_r.start {
                return raw_r.start;
            }
            if clamped < disp_r.end {
                let kind = self.segment_kind_at(idx, raw_r, disp_r);
                if kind == SegmentKind::Verbatim && raw_r.len() == disp_r.len() {
                    return raw_r.start + (clamped - disp_r.start);
                }
                return raw_r.start;
            }
        }
        self.raw_len
    }

    fn check_segment_invariants(&self) {
        let disp_len = self.display_text.len();
        assert_eq!(
            self.segments.len(),
            self.segment_kinds.len(),
            "segment_kinds length must match segments length"
        );
        for (idx, (raw_r, disp_r)) in self.segments.iter().enumerate() {
            assert!(raw_r.start <= raw_r.end && raw_r.end <= self.raw_len);
            assert!(disp_r.start <= disp_r.end && disp_r.end <= disp_len);
            assert!(self.display_text.is_char_boundary(disp_r.start));
            assert!(self.display_text.is_char_boundary(disp_r.end));
            if self.segment_kinds[idx] == SegmentKind::Verbatim {
                assert_eq!(
                    raw_r.len(),
                    disp_r.len(),
                    "verbatim segment {idx} must have equal raw and display byte lengths"
                );
            }
        }
    }

    /// Verifies run bounds, entity-tag bounds, segment metadata, UTF-8 char boundaries, and
    /// monotonicity of coordinate mappings.
    pub fn check_invariants(&self) {
        let disp_len = self.display_text.len();
        self.check_segment_invariants();
        for run in &self.runs {
            assert!(run.display_range.start <= run.display_range.end);
            assert!(run.display_range.end <= disp_len);
            assert!(self.display_text.is_char_boundary(run.display_range.start));
            assert!(self.display_text.is_char_boundary(run.display_range.end));
        }
        for tag in &self.entity_tags {
            assert!(tag.raw_range.start <= tag.raw_range.end);
            assert!(tag.raw_range.end <= self.raw_len);
            assert!(tag.display_range.start <= tag.display_range.end);
            assert!(tag.display_range.end <= disp_len);
            assert!(self.display_text.is_char_boundary(tag.display_range.start));
            assert!(self.display_text.is_char_boundary(tag.display_range.end));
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
    project_block_with_offsets(block_text, parsed, cursor_in_block, |_byte_start, items| {
        resolve_citation(items)
    })
}

fn project_block_with_offsets<F>(
    block_text: &str,
    parsed: &ParsedBlock,
    cursor_in_block: Option<usize>,
    resolve_citation: F,
) -> DisplayProjection
where
    F: Fn(usize, &[CitationToken]) -> Option<String>,
{
    let base_style = match parsed.kind {
        BlockKind::Heading { level, .. } => RunStyle::default()
            .with_heading_level(level)
            .with_bold(true),
        _ => RunStyle::default(),
    };

    let mut proj = ProjectionBuilder::new(block_text);
    let mut raw_pos = proj.project_block_prefix(&parsed.kind, cursor_in_block, base_style);

    for span in &parsed.inlines {
        if span.raw_range.start < raw_pos || span.raw_range.end > block_text.len() {
            continue;
        }
        if raw_pos < span.raw_range.start {
            proj.push_verbatim(raw_pos..span.raw_range.start, base_style);
        }
        proj.project_inline_span(span, cursor_in_block, base_style, &resolve_citation);
        raw_pos = span.raw_range.end;
    }

    if raw_pos < block_text.len() {
        proj.push_verbatim(raw_pos..block_text.len(), base_style);
    }

    proj.finish()
}

/// Projects one typed `BlockData` into cursor-contextual WYSIWYG inline display text,
/// passing each citation span's raw byte start offset to `resolve_citation`.
pub fn project_block_data_with_offsets<F>(
    data: &BlockData,
    cursor_in_block: Option<usize>,
    resolve_citation: F,
) -> DisplayProjection
where
    F: Fn(usize, &[CitationToken]) -> Option<String>,
{
    match data {
        BlockData::Divider | BlockData::DocumentMetadata(_) | BlockData::Transclusion { .. } => {
            DisplayProjection {
                display_text: String::new(),
                runs: Vec::new(),
                citations: Vec::new(),
                links: Vec::new(),
                entity_tags: Vec::new(),
                raw_len: 0,
                segments: Vec::new(),
                segment_kinds: Vec::new(),
            }
        }
        BlockData::Code { .. }
        | BlockData::Latex { .. }
        | BlockData::Image { .. }
        | BlockData::Video { .. }
        | BlockData::Table { .. } => {
            let raw = data.editable_text();
            verbatim_projection(&raw, RunStyle::default().with_code(true))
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
            project_block_with_offsets(&text, &parsed, None, resolve_citation)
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
            project_block_with_offsets(&text, &parsed, cursor_in_block, resolve_citation)
        }
        BlockData::Text { .. }
        | BlockData::BulletItem { .. }
        | BlockData::NumberedItem { .. }
        | BlockData::Quote { .. }
        | BlockData::Callout { .. }
        | BlockData::Script { .. } => {
            let text = data.editable_text();
            let parsed = ParsedBlock {
                kind: BlockKind::Paragraph,
                inlines: parse_inlines(&text, 0),
            };
            let proj =
                project_block_with_offsets(&text, &parsed, cursor_in_block, resolve_citation);
            let replacement_raw_ranges: Vec<Range<usize>> = proj
                .segments
                .iter()
                .zip(proj.segment_kinds.iter())
                .filter_map(|((raw_r, _), kind)| {
                    (*kind == SegmentKind::Replacement && !raw_r.is_empty())
                        .then_some(raw_r.clone())
                })
                .collect();
            let mut proj = crate::document::script_md::apply_script_projection(
                data.script_kind(),
                &text,
                &parsed.inlines,
                proj,
            );
            reconcile_segment_kinds_after_script_projection(&mut proj, &replacement_raw_ranges);
            proj
        }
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
    project_block_data_with_offsets(data, cursor_in_block, |_byte_start, items| {
        resolve_citation(items)
    })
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
    let (segments, segment_kinds) = if len > 0 {
        (vec![(0..len, 0..len)], vec![SegmentKind::Verbatim])
    } else {
        (Vec::new(), Vec::new())
    };
    DisplayProjection {
        display_text: text.to_owned(),
        runs,
        citations: Vec::new(),
        links: Vec::new(),
        entity_tags: Vec::new(),
        raw_len: len,
        segments,
        segment_kinds,
    }
}

fn reconcile_segment_kinds_after_script_projection(
    proj: &mut DisplayProjection,
    replacement_raw_ranges: &[Range<usize>],
) {
    let already_consistent = proj.segment_kinds.len() == proj.segments.len()
        && proj
            .segments
            .iter()
            .zip(proj.segment_kinds.iter())
            .all(|((raw_r, disp_r), kind)| {
                *kind != SegmentKind::Verbatim || (!disp_r.is_empty() && raw_r.len() == disp_r.len())
            });
    if already_consistent {
        return;
    }
    proj.segment_kinds = proj
        .segments
        .iter()
        .map(|(raw_r, disp_r)| {
            let overlaps_replacement = replacement_raw_ranges
                .iter()
                .any(|rr| rr.start < raw_r.end && rr.end > raw_r.start);
            if !overlaps_replacement && !disp_r.is_empty() && raw_r.len() == disp_r.len() {
                SegmentKind::Verbatim
            } else {
                SegmentKind::Replacement
            }
        })
        .collect();
}

struct ProjectionBuilder<'a> {
    block_text: &'a str,
    display_text: String,
    runs: Vec<StyledRun>,
    citations: Vec<ProjectedCitationSpan>,
    links: Vec<ProjectedLinkSpan>,
    entity_tags: Vec<EntityTagSpan>,
    segments: Vec<(Range<usize>, Range<usize>)>,
    segment_kinds: Vec<SegmentKind>,
}

impl<'a> ProjectionBuilder<'a> {
    fn new(block_text: &'a str) -> Self {
        Self {
            block_text,
            display_text: String::with_capacity(block_text.len()),
            runs: Vec::new(),
            citations: Vec::new(),
            links: Vec::new(),
            entity_tags: Vec::new(),
            segments: Vec::new(),
            segment_kinds: Vec::new(),
        }
    }

    fn push_segment(&mut self, raw_range: Range<usize>, disp_range: Range<usize>, kind: SegmentKind) {
        self.segments.push((raw_range, disp_range));
        self.segment_kinds.push(kind);
    }

    fn push_verbatim(&mut self, raw_range: Range<usize>, style: RunStyle) {
        if raw_range.is_empty() {
            return;
        }
        let d_start = self.display_text.len();
        self.display_text
            .push_str(&self.block_text[raw_range.clone()]);
        let d_end = self.display_text.len();
        self.push_segment(raw_range, d_start..d_end, SegmentKind::Verbatim);
        self.runs.push(StyledRun {
            display_range: d_start..d_end,
            style,
            object: None,
        });
    }

    fn push_replacement(
        &mut self,
        raw_range: Range<usize>,
        replacement: &str,
        style: RunStyle,
        object: Option<InlineObject>,
    ) -> Range<usize> {
        let d_start = self.display_text.len();
        self.display_text.push_str(replacement);
        let d_end = self.display_text.len();
        self.push_segment(raw_range, d_start..d_end, SegmentKind::Replacement);
        self.runs.push(StyledRun {
            display_range: d_start..d_end,
            style,
            object,
        });
        d_start..d_end
    }

    fn project_block_prefix(
        &mut self,
        kind: &BlockKind,
        cursor_in_block: Option<usize>,
        base_style: RunStyle,
    ) -> usize {
        let prefix_bytes = match kind {
            BlockKind::Heading { prefix_bytes, .. } => *prefix_bytes,
            BlockKind::ListItem { ordered: false, .. } => {
                let Some(len) = list_marker_prefix_len(self.block_text) else {
                    return 0;
                };
                len
            }
            _ => return 0,
        };

        if cursor_in_block.is_some_and(|c| c <= prefix_bytes) {
            self.push_verbatim(0..prefix_bytes, base_style.with_syntax_marker(true));
        } else {
            self.push_segment(0..prefix_bytes, 0..0, SegmentKind::Replacement);
        }
        prefix_bytes
    }

    fn project_inline_span(
        &mut self,
        span: &InlineSpan,
        cursor_in_block: Option<usize>,
        base_style: RunStyle,
        resolve_citation: &dyn Fn(usize, &[CitationToken]) -> Option<String>,
    ) {
        let cursor_inside =
            cursor_in_block.is_some_and(|c| span.raw_range.start <= c && c <= span.raw_range.end);
        let semantic_style = style_for_inline(&span.kind, base_style);
        let marker_style = base_style.with_syntax_marker(true);

        if cursor_inside {
            let d_span_start = self.display_text.len();
            self.push_verbatim(span.raw_range.start..span.content_range.start, marker_style);
            self.push_verbatim(span.content_range.clone(), semantic_style);
            self.push_verbatim(span.content_range.end..span.raw_range.end, marker_style);
            let d_span_end = self.display_text.len();
            if let InlineKind::Citation { items } = &span.kind {
                self.citations.push(ProjectedCitationSpan {
                    display_range: d_span_start..d_span_end,
                    keys: items.iter().map(|i| i.key.clone()).collect(),
                });
            }
            return;
        }

        match &span.kind {
            InlineKind::Strong
            | InlineKind::Emphasis
            | InlineKind::StrongEmphasis
            | InlineKind::Code
            | InlineKind::Underline
            | InlineKind::Strikethrough
            | InlineKind::Link { .. }
            | InlineKind::EntityTag { .. } => {
                let cur_d = self.display_text.len();
                if span.raw_range.start < span.content_range.start {
                    self.push_segment(
                        span.raw_range.start..span.content_range.start,
                        cur_d..cur_d,
                        SegmentKind::Replacement,
                    );
                }
                self.push_verbatim(span.content_range.clone(), semantic_style);
                let after_d = self.display_text.len();
                if span.content_range.end < span.raw_range.end {
                    self.push_segment(
                        span.content_range.end..span.raw_range.end,
                        after_d..after_d,
                        SegmentKind::Replacement,
                    );
                }
                match &span.kind {
                    InlineKind::Link { url } if cur_d < after_d && !url.trim().is_empty() => {
                        self.links.push(ProjectedLinkSpan {
                            display_range: cur_d..after_d,
                            raw_range: span.raw_range.clone(),
                            target: url.clone(),
                        });
                    }
                    InlineKind::EntityTag { target_name } if cur_d < after_d => {
                        self.entity_tags.push(EntityTagSpan {
                            raw_range: span.raw_range.clone(),
                            display_range: cur_d..after_d,
                            target_name: target_name.clone(),
                        });
                    }
                    _ => {}
                }
            }
            InlineKind::Citation { items } => {
                let resolved = resolve_citation(span.raw_range.start, items).unwrap_or_else(|| {
                    let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
                    format!("({})", keys.join("; "))
                });
                let range =
                    self.push_replacement(span.raw_range.clone(), &resolved, semantic_style, None);
                self.citations.push(ProjectedCitationSpan {
                    display_range: range,
                    keys: items.iter().map(|i| i.key.clone()).collect(),
                });
            }
            InlineKind::InlineMath { tex } => {
                self.push_replacement(
                    span.raw_range.clone(),
                    "\u{FFFC}",
                    base_style,
                    Some(InlineObject::Math { tex: tex.clone() }),
                );
            }
            InlineKind::Image { alt, path } => {
                self.push_replacement(
                    span.raw_range.clone(),
                    "\u{FFFC}",
                    base_style,
                    Some(InlineObject::Image {
                        alt: alt.clone(),
                        path: path.clone(),
                    }),
                );
            }
            InlineKind::FootnoteRef { label } => {
                self.push_replacement(span.raw_range.clone(), label, semantic_style, None);
            }
        }
    }

    fn finish(self) -> DisplayProjection {
        DisplayProjection {
            display_text: self.display_text,
            runs: self.runs,
            citations: self.citations,
            links: self.links,
            entity_tags: self.entity_tags,
            raw_len: self.block_text.len(),
            segments: self.segments,
            segment_kinds: self.segment_kinds,
        }
    }
}

fn style_for_inline(kind: &InlineKind, base: RunStyle) -> RunStyle {
    match kind {
        InlineKind::Strong => base.with_bold(true),
        InlineKind::Emphasis => base.with_italic(true),
        InlineKind::StrongEmphasis => base.with_bold(true).with_italic(true),
        InlineKind::Code => base.with_code(true),
        InlineKind::Underline => base.with_underline(true),
        InlineKind::Strikethrough => base.with_strikethrough(true),
        InlineKind::Link { .. } => base.with_link(true),
        InlineKind::EntityTag { .. } => base.with_entity_tag(true),
        InlineKind::Citation { .. } => base.with_citation(true),
        InlineKind::FootnoteRef { .. } => base.with_footnote_ref(true),
        InlineKind::InlineMath { .. } | InlineKind::Image { .. } => base,
    }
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
