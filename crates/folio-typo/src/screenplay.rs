//! Per-block `Courier Prime` screenplay typography, Dual Dialogue pairing and column geometry,
//! uppercase display transformation preserving inline Markdown targets, and eighth-of-a-page
//! scene timing helpers.
//!
//! # Dual Dialogue `BlockSumTree` Height Attribution Invariant
//!
//! For any valid Dual Dialogue pair `(left_range, right_range)` where each block `i` has its
//! individual dual-column shaped height `col_h(i)` (computed with
//! [`dual_dialogue_column_typography`] and [`script_block_height`]):
//!
//! - Every block `i` in `left_range` stores its exact column height `col_h(i)` in `BlockSumTree`.
//! - Every non-final block `i` in `right_range` (`i + 1 < right_range.end`) stores `0.0`.
//! - The final block `right_range.end - 1` stores `(right_total - left_total).max(0.0)`, where
//!   `left_total = sum(col_h(left_range))` and `right_total = sum(col_h(right_range))`.
//!
//! Consequently, every block height is finite and non-negative, every left-column block sits at
//! its exact `y_offset_of(i)`, and `y_offset_of(right_range.end) - y_offset_of(left_range.start)`
//! equals `left_total.max(right_total)` identically across `HeightConvergenceWorker` and the
//! canvas `render_list`.

use crate::fonts::ArticleFont;
use crate::knuth_plass::AlignmentMode;
use crate::layout::{PositionedParagraph, TypographyConfig};
use folio_core::{Block, BlockData, DocumentSnapshot, InlineKind, ScriptElementKind, parse_inlines};
use std::borrow::Cow;
use std::ops::Range;
use std::sync::Arc;

/// Standard US Letter screenplay page body line count (55 lines of 12 pt Courier).
pub const SCREENPLAY_LINES_PER_PAGE: f32 = 55.0;

/// Line-height multiplier for screenplay `Courier Prime` blocks (`1.2x` font size).
pub const SCREENPLAY_LINE_HEIGHT_MULT: f32 = 1.2;

/// Minimum shaping column width in logical pixels for narrow viewports.
const MIN_SCRIPT_MEASURE_PX: f32 = 120.0;

/// Minimum inner column width in logical pixels inside Dual Dialogue columns.
const MIN_DUAL_INNER_MEASURE_PX: f32 = 80.0;

/// Derived horizontal and vertical geometry for a single-column screenplay block.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenplayBlockMetrics {
    /// Left indent as a fraction of `frame_typo.measure_px` (6.0 in US Letter body column).
    pub left_frac: f32,
    /// Right indent as a fraction of `frame_typo.measure_px`.
    pub right_frac: f32,
    /// Left indent in logical pixels (`frame_typo.measure_px * left_frac`).
    pub left_indent_px: f32,
    /// Right indent in logical pixels (`frame_typo.measure_px * right_frac`).
    pub right_indent_px: f32,
    /// Extra vertical spacing above this block in logical pixels.
    pub top_spacing_px: f32,
    /// Extra vertical spacing below this block in logical pixels.
    pub bottom_spacing_px: f32,
    /// Whether lines align flush to the right edge (`Transition`).
    pub right_align: bool,
    /// Whether this element renders in uppercase (`SceneHeading | Character | Transition | Shot`).
    pub uppercase_display: bool,
    /// Whether this element defaults to bold weight (`SceneHeading`).
    pub bold_default: bool,
}

/// Derived column geometry for one block inside a paired Dual Dialogue turn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DualColumnMetrics {
    /// Width of one Dual Dialogue column in logical pixels.
    pub column_width_px: f32,
    /// Horizontal gap between the left and right columns in logical pixels.
    pub column_gap_px: f32,
    /// X offset of the right column from the left column (`column_width_px + column_gap_px`).
    pub right_column_offset_px: f32,
    /// Horizontal inset inside the column for this element (`Character`: `0.22 * col_w`,
    /// `Parenthetical`: `0.12 * col_w`, `Dialogue`: `0.0`).
    pub inner_left_px: f32,
    /// Effective shaping width inside the column in logical pixels.
    pub inner_width_px: f32,
    /// Extra vertical spacing above this element in logical pixels.
    pub top_spacing_px: f32,
    /// Extra vertical spacing below this element in logical pixels.
    pub bottom_spacing_px: f32,
    /// Whether this element displays in uppercase (`Character`).
    pub uppercase_display: bool,
}

/// Contiguous left and right speaker turn ranges forming one paired Dual Dialogue unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DualDialogueRun {
    /// Left speaker turn (`Character { dual: false }` + 0 or more `Parenthetical`/`Dialogue`).
    pub left_range: Range<usize>,
    /// Right speaker turn (`Character { dual: true }` + 0 or more `Parenthetical`/`Dialogue`).
    /// Always satisfies `left_range.end == right_range.start`.
    pub right_range: Range<usize>,
}

/// Alias for [`DualDialogueRun`] returned by [`dual_dialogue_pair_at`].
pub type DualDialoguePair = DualDialogueRun;

impl DualDialogueRun {
    /// Combined contiguous block range `left_range.start..right_range.end`.
    #[inline]
    pub fn full_range(&self) -> Range<usize> {
        self.left_range.start..self.right_range.end
    }

    /// Returns `true` when `idx` belongs to the left speaker turn.
    #[inline]
    pub fn is_left(&self, idx: usize) -> bool {
        self.left_range.contains(&idx)
    }

    /// Returns `true` when `idx` belongs to the right speaker turn.
    #[inline]
    pub fn is_right(&self, idx: usize) -> bool {
        self.right_range.contains(&idx)
    }

    /// Returns `true` when `idx` belongs to either turn of this Dual Dialogue pair.
    #[inline]
    pub fn contains(&self, idx: usize) -> bool {
        self.left_range.start <= idx && idx < self.right_range.end
    }
}

/// Returns `(top_lines, bottom_lines)` vertical spacing multiples for one screenplay element.
#[inline]
pub const fn script_vertical_spacing_lines(kind: ScriptElementKind) -> (f32, f32) {
    match kind {
        ScriptElementKind::SceneHeading => (2.0, 1.0),
        ScriptElementKind::Action
        | ScriptElementKind::Shot
        | ScriptElementKind::Character
        | ScriptElementKind::Transition => (1.0, 0.0),
        ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue => (0.0, 0.0),
    }
}

fn base_screenplay_typography(frame_typo: &TypographyConfig, measure_px: f32) -> TypographyConfig {
    let mut typo = frame_typo.clone();
    typo.article_font = ArticleFont::CourierPrime;
    typo.line_height_mult = SCREENPLAY_LINE_HEIGHT_MULT;
    typo.measure_px = measure_px;
    typo.alignment = AlignmentMode::RaggedRight;
    typo.enable_hyphenation = false;
    typo.enable_ligatures = false;
    typo.enable_hanging_punctuation = false;
    typo.hanging_indent_px = 0.0;
    typo.display_scale = 1.0;
    typo
}

/// Derives per-block `Courier Prime` typography and standard screenplay column metrics from
/// `frame_typo` without mutating prose typography for neighboring blocks.
pub fn script_block_typography(
    frame_typo: &TypographyConfig,
    kind: ScriptElementKind,
) -> (TypographyConfig, ScreenplayBlockMetrics) {
    let (left_frac, right_frac, right_align) = match kind {
        ScriptElementKind::SceneHeading
        | ScriptElementKind::Action
        | ScriptElementKind::Shot => (0.00_f32, 0.00_f32, false),
        ScriptElementKind::Character => (0.367, 0.00, false),
        ScriptElementKind::Parenthetical => (0.267, 0.317, false),
        ScriptElementKind::Dialogue => (0.167, 0.250, false),
        ScriptElementKind::Transition => (0.00, 0.00, true),
    };

    let measure_px =
        (frame_typo.measure_px * (1.0 - left_frac - right_frac)).max(MIN_SCRIPT_MEASURE_PX);
    let line_h = (frame_typo.font_size_px * SCREENPLAY_LINE_HEIGHT_MULT).max(12.0);
    let (top_lines, bottom_lines) = script_vertical_spacing_lines(kind);

    let typo = base_screenplay_typography(frame_typo, measure_px);
    let metrics = ScreenplayBlockMetrics {
        left_frac,
        right_frac,
        left_indent_px: frame_typo.measure_px * left_frac,
        right_indent_px: frame_typo.measure_px * right_frac,
        top_spacing_px: top_lines * line_h,
        bottom_spacing_px: bottom_lines * line_h,
        right_align,
        uppercase_display: kind.is_uppercase(),
        bold_default: matches!(kind, ScriptElementKind::SceneHeading),
    };
    (typo, metrics)
}

/// Derives half-measure `Courier Prime` typography and scaled inner offsets for one block
/// inside a paired Dual Dialogue turn.
pub fn dual_dialogue_column_typography(
    frame_typo: &TypographyConfig,
    kind: ScriptElementKind,
) -> (TypographyConfig, DualColumnMetrics) {
    let column_gap_px = (frame_typo.measure_px * 0.04).clamp(14.0, 28.0);
    let column_width_px = ((frame_typo.measure_px - column_gap_px) * 0.5).max(MIN_SCRIPT_MEASURE_PX);
    let (inner_left_px, raw_inner_w) = match kind {
        ScriptElementKind::Character => (column_width_px * 0.22, column_width_px * 0.78),
        ScriptElementKind::Parenthetical => (column_width_px * 0.12, column_width_px * 0.76),
        _ => (0.0, column_width_px),
    };
    let inner_width_px = raw_inner_w.max(MIN_DUAL_INNER_MEASURE_PX);
    let line_h = (frame_typo.font_size_px * SCREENPLAY_LINE_HEIGHT_MULT).max(12.0);
    let (top_lines, bottom_lines) = script_vertical_spacing_lines(kind);

    let typo = base_screenplay_typography(frame_typo, inner_width_px);
    let metrics = DualColumnMetrics {
        column_width_px,
        column_gap_px,
        right_column_offset_px: column_width_px + column_gap_px,
        inner_left_px,
        inner_width_px,
        top_spacing_px: top_lines * line_h,
        bottom_spacing_px: bottom_lines * line_h,
        uppercase_display: kind.is_uppercase(),
    };
    (typo, metrics)
}

/// Converts a shaped screenplay [`PositionedParagraph`] into total logical pixel height using
/// screenplay element vertical spacing rather than prose paragraph gaps.
pub fn script_block_height(
    kind: ScriptElementKind,
    laid: &PositionedParagraph,
    font_size_px: f32,
) -> f32 {
    let line_h = (font_size_px * SCREENPLAY_LINE_HEIGHT_MULT).max(12.0);
    let (top_lines, bottom_lines) = script_vertical_spacing_lines(kind);
    let content_h = (laid.total_height - laid.paragraph_gap_px).max(line_h);
    top_lines * line_h + content_h + bottom_lines * line_h
}

/// Deterministic `BlockSumTree` height attribution for one block inside a [`DualDialogueRun`].
///
/// Left-turn blocks store their exact column heights; right-turn blocks store `0.0` except
/// the final block, which absorbs `(right_total - left_total).max(0.0)`.
pub fn dual_dialogue_block_tree_height(
    pair: &DualDialogueRun,
    block_idx: usize,
    left_heights: &[f32],
    right_heights: &[f32],
) -> f32 {
    if pair.is_left(block_idx) {
        return left_heights
            .get(block_idx - pair.left_range.start)
            .copied()
            .unwrap_or(0.0)
            .max(0.0);
    }
    if pair.is_right(block_idx) && block_idx + 1 == pair.right_range.end {
        let left_total: f32 = left_heights.iter().copied().sum();
        let right_total: f32 = right_heights.iter().copied().sum();
        return (right_total - left_total).max(0.0);
    }
    0.0
}

fn is_dialogue_body(data: &BlockData) -> bool {
    matches!(
        data,
        BlockData::Script {
            kind: ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue,
            ..
        }
    )
}

fn character_dual_flag(data: &BlockData) -> Option<bool> {
    match data {
        BlockData::Script {
            kind: ScriptElementKind::Character,
            dual,
            ..
        } => Some(*dual),
        _ => None,
    }
}

fn find_turn_start<'a>(len: usize, get: &impl Fn(usize) -> &'a Block, idx: usize) -> Option<(usize, bool)> {
    if idx >= len {
        return None;
    }
    let data = &get(idx).data;
    if let Some(dual) = character_dual_flag(data) {
        return Some((idx, dual));
    }
    if !is_dialogue_body(data) {
        return None;
    }
    let mut cur = idx;
    while cur > 0 {
        cur -= 1;
        let prev = &get(cur).data;
        if let Some(dual) = character_dual_flag(prev) {
            return Some((cur, dual));
        }
        if !is_dialogue_body(prev) {
            return None;
        }
    }
    None
}

fn scan_turn_end<'a>(len: usize, get: &impl Fn(usize) -> &'a Block, char_idx: usize) -> usize {
    let mut end = char_idx + 1;
    while end < len && is_dialogue_body(&get(end).data) {
        end += 1;
    }
    end
}

fn detect_dual_dialogue_with<'a>(
    len: usize,
    get: impl Fn(usize) -> &'a Block,
    idx: usize,
) -> Option<DualDialogueRun> {
    let (turn_start, is_dual) = find_turn_start(len, &get, idx)?;
    let turn_end = scan_turn_end(len, &get, turn_start);

    if is_dual {
        if turn_start == 0 {
            return None;
        }
        let (left_start, left_is_dual) = find_turn_start(len, &get, turn_start - 1)?;
        if left_is_dual {
            return None;
        }
        Some(DualDialogueRun {
            left_range: left_start..turn_start,
            right_range: turn_start..turn_end,
        })
    } else {
        if turn_end >= len || character_dual_flag(&get(turn_end).data) != Some(true) {
            return None;
        }
        let right_end = scan_turn_end(len, &get, turn_end);
        Some(DualDialogueRun {
            left_range: turn_start..turn_end,
            right_range: turn_end..right_end,
        })
    }
}

/// Detects whether `blocks[idx]` belongs to a valid Dual Dialogue pair, returning both the
/// left (`Character { dual: false }` + body) and right (`Character { dual: true }` + body)
/// ranges. Returns `None` for unpaired `Character { dual: true }` blocks.
pub fn detect_dual_dialogue_pair(blocks: &[Arc<Block>], idx: usize) -> Option<DualDialogueRun> {
    detect_dual_dialogue_with(blocks.len(), |i| blocks[i].as_ref(), idx)
}

/// Local neighbor Dual Dialogue pair lookup over a [`DocumentSnapshot`].
/// Returns `None` for unpaired `Character { dual: true }` blocks.
pub fn dual_dialogue_pair_at(doc: &DocumentSnapshot, block_idx: usize) -> Option<DualDialoguePair> {
    detect_dual_dialogue_with(doc.block_count(), |i| doc.block(i), block_idx)
}

/// Uppercases display text for screenplay elements where `kind.is_uppercase()` while
/// preserving inline Markdown markers (`**`, `*`, `_`, `~~`, `<u>`), link URLs, citation
/// keys (`[@cite]`), footnote references, and inline math verbatim.
pub fn script_display_text(kind: ScriptElementKind, raw: &str) -> Cow<'_, str> {
    if !kind.is_uppercase() || !raw.chars().any(char::is_lowercase) {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(uppercase_preserving_inlines(raw))
}

fn uppercase_preserving_inlines(raw: &str) -> String {
    let spans = parse_inlines(raw, 0);
    if spans.is_empty() {
        return raw.to_uppercase();
    }

    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0usize;

    for span in &spans {
        if span.raw_range.start < cursor || span.raw_range.end > raw.len() {
            continue;
        }
        if cursor < span.raw_range.start {
            out.push_str(&raw[cursor..span.raw_range.start].to_uppercase());
        }
        append_uppercased_span(raw, span, &mut out);
        cursor = span.raw_range.end;
    }

    if cursor < raw.len() {
        out.push_str(&raw[cursor..].to_uppercase());
    }
    out
}

fn append_uppercased_span(raw: &str, span: &folio_core::InlineSpan, out: &mut String) {
    match &span.kind {
        InlineKind::Citation { .. }
        | InlineKind::FootnoteRef { .. }
        | InlineKind::InlineMath { .. } => {
            out.push_str(&raw[span.raw_range.clone()]);
        }
        InlineKind::Link { .. } => {
            // Standard `[label](url)` uppercases label only; autolinks preserve URL verbatim.
            if raw.as_bytes().get(span.raw_range.start) == Some(&b'[') {
                out.push_str(&raw[span.raw_range.start..span.content_range.start]);
                out.push_str(&uppercase_preserving_inlines(&raw[span.content_range.clone()]));
                out.push_str(&raw[span.content_range.end..span.raw_range.end]);
            } else {
                out.push_str(&raw[span.raw_range.clone()]);
            }
        }
        InlineKind::Image { .. }
        | InlineKind::EntityTag { .. }
        | InlineKind::Underline
        | InlineKind::Strong
        | InlineKind::Emphasis
        | InlineKind::StrongEmphasis
        | InlineKind::Strikethrough
        | InlineKind::Code => {
            out.push_str(&raw[span.raw_range.start..span.content_range.start]);
            out.push_str(&uppercase_preserving_inlines(&raw[span.content_range.clone()]));
            out.push_str(&raw[span.content_range.end..span.raw_range.end]);
        }
    }
}

/// Height in logical pixels of one standard 55-line screenplay page body for `frame_typo`.
#[inline]
pub fn screenplay_page_body_height_px(frame_typo: &TypographyConfig) -> f32 {
    frame_typo.font_size_px * SCREENPLAY_LINE_HEIGHT_MULT * SCREENPLAY_LINES_PER_PAGE
}

/// Formats a scene's logical height in standard screenplay eighths of a page
/// (for example `"3/8 pg"`, `"1 2/8 pg"`, `"2 pg"`, minimum `"1/8 pg"` for non-empty scenes).
pub fn format_eighths_of_page(height_px: f64, page_body_height_px: f64) -> String {
    if !height_px.is_finite()
        || !page_body_height_px.is_finite()
        || height_px <= 0.0
        || page_body_height_px <= 0.0
    {
        return String::from("0/8 pg");
    }
    let eighths = (((height_px / page_body_height_px) * 8.0).round() as u64).max(1);
    let whole = eighths / 8;
    let rem = eighths % 8;
    match (whole, rem) {
        (0, r) => format!("{r}/8 pg"),
        (w, 0) => format!("{w} pg"),
        (w, r) => format!("{w} {r}/8 pg"),
    }
}
