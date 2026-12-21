//! Knuth-Plass optimal paragraph line breaking, Liang dictionary hyphenation,
//! and optical margin alignment (hanging punctuation).

use hyphenation::{Hyphenator, Language, Load, Standard};
use std::ops::Range;
use std::sync::OnceLock;

const INFINITY_PENALTY: f32 = 10_000.0;
pub(crate) const FORCED_BREAK_PENALTY: f32 = -10_000.0;
const FLAGGED_DEMERITS: f32 = 3_000.0;
const FITNESS_DEMERITS: f32 = 3_000.0;
const LINE_PENALTY: f32 = 10.0;
const MAX_FINITE_MEASURE: f32 = 1_000_000.0;

pub(crate) fn sanitize_line_width(w: f32) -> f32 {
    if w.is_finite() {
        w.clamp(40.0, MAX_FINITE_MEASURE)
    } else if w.is_infinite() && w.is_sign_positive() {
        MAX_FINITE_MEASURE
    } else {
        40.0
    }
}

pub(crate) fn sanitize_hanging_indent(h: f32, target_w: f32) -> f32 {
    if h.is_finite() {
        h.clamp(0.0, (target_w - 40.0).max(0.0))
    } else {
        0.0
    }
}

pub(crate) fn sanitize_dim(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, MAX_FINITE_MEASURE)
    } else {
        0.0
    }
}

fn sanitize_penalty(p: f32) -> f32 {
    if p.is_finite() {
        p.clamp(FORCED_BREAK_PENALTY, INFINITY_PENALTY)
    } else if p.is_infinite() && p.is_sign_positive() {
        INFINITY_PENALTY
    } else if p.is_infinite() && p.is_sign_negative() {
        FORCED_BREAK_PENALTY
    } else {
        0.0
    }
}

/// Reusable scratch buffers for Knuth-Plass DP so per-line layout allocates zero heap buffers
/// across steady-state calls.
#[derive(Default)]
pub(crate) struct KpScratch {
    sum_w: Vec<f64>,
    sum_y: Vec<f64>,
    sum_z: Vec<f64>,
    breakpoints: Vec<usize>,
    dp_best: Vec<Option<DpNode>>,
}

static EN_US_DICT: OnceLock<Standard> = OnceLock::new();

fn en_us_hyphenator() -> &'static Standard {
    EN_US_DICT.get_or_init(|| {
        Standard::from_embedded(Language::EnglishUS)
            .expect("embedded en-US Liang hyphenation dictionary must load")
    })
}

/// Paragraph horizontal alignment mode.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum AlignmentMode {
    #[default]
    Justified,
    RaggedRight,
    Centered,
}

/// Horizontal alignment mode for Markdown heading blocks (never justified).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize,
)]
pub enum HeadingAlignment {
    #[default]
    Left,
    Centered,
}

impl HeadingAlignment {
    pub const ALL: [Self; 2] = [Self::Left, Self::Centered];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Left => "Left aligned",
            Self::Centered => "Centered",
        }
    }

    pub const fn alignment_mode(self) -> AlignmentMode {
        match self {
            Self::Left => AlignmentMode::RaggedRight,
            Self::Centered => AlignmentMode::Centered,
        }
    }
}

/// One element in a Knuth-Plass paragraph item stream.
#[derive(Debug, Clone)]
pub enum KpItem<T> {
    /// Indivisible visible glyph run or inline object with fixed width in pixels.
    Box {
        width: f32,
        left_protrusion: f32,
        right_protrusion: f32,
        payload: T,
    },
    /// Stretchable/shrinkable inter-word space.
    Glue {
        width: f32,
        stretch: f32,
        shrink: f32,
    },
    /// Optional or forced line-break point (such as a Liang hyphenation point).
    Penalty {
        width: f32,
        penalty: f32,
        flagged: bool,
        right_protrusion: f32,
    },
}

/// One broken line emitted by the Knuth-Plass optimizer.
#[derive(Debug, Clone)]
pub struct BrokenLine {
    /// Inclusive..exclusive range into the input `KpItem` slice.
    pub item_range: Range<usize>,
    /// Line adjustment ratio `r` (0.0 = natural width, >0 = stretched, <0 = shrunk).
    pub adjustment_ratio: f32,
    /// True if this line broke at a flagged hyphenation penalty and needs a visible `-`.
    pub ends_with_hyphen: bool,
    /// Negative X shift applied to the line start for left hanging punctuation.
    pub left_hang_px: f32,
    /// Extra right protrusion allowance applied to the last box on this line.
    pub right_hang_px: f32,
    /// Demerits score for this line (lower is more even).
    pub demerits: f32,
}

/// Computes Liang English (US) hyphenation byte break offsets inside a single word.
/// Words shorter than 5 bytes return an empty vector to avoid awkward 2-letter stubs.
pub fn hyphenate_word_en_us(word: &str) -> Vec<usize> {
    if word.len() < 5 || !word.chars().all(char::is_alphabetic) {
        return Vec::new();
    }
    let dict = en_us_hyphenator();
    let hyphenated = dict.hyphenate(word);
    hyphenated
        .breaks
        .into_iter()
        .filter(|&b| b >= 2 && word.len().saturating_sub(b) >= 2 && word.is_char_boundary(b))
        .collect()
}

/// Returns `(left_protrusion_factor, right_protrusion_factor)` as fractions of glyph advance
/// for optical margin alignment (hanging punctuation).
pub fn optical_protrusion_factors(ch: char) -> (f32, f32) {
    match ch {
        '“' | '‘' | '"' | '\'' | '«' => (0.65, 0.0),
        '(' | '[' => (0.35, 0.0),
        '.' | ',' => (0.0, 0.70),
        '-' | '\u{2010}' => (0.0, 0.65),
        '”' | '’' | '»' => (0.0, 0.65),
        ';' | ':' | '!' | '?' => (0.0, 0.35),
        ')' | ']' => (0.0, 0.35),
        _ => (0.0, 0.0),
    }
}

/// Breaks a Knuth-Plass item stream into globally optimal lines for `line_width`.
pub fn break_lines_knuth_plass<T>(
    items: &[KpItem<T>],
    line_width: f32,
    alignment: AlignmentMode,
) -> Vec<BrokenLine> {
    break_lines_knuth_plass_with_indent(items, line_width, 0.0, alignment)
}

/// Breaks a Knuth-Plass item stream into globally optimal lines where line 0 uses `line_width`
/// and continuation lines (`1..`) narrow to `line_width - hanging_indent_px`.
pub fn break_lines_knuth_plass_with_indent<T>(
    items: &[KpItem<T>],
    line_width: f32,
    hanging_indent_px: f32,
    alignment: AlignmentMode,
) -> Vec<BrokenLine> {
    let mut scratch = KpScratch::default();
    break_lines_knuth_plass_with_indent_scratch(
        items,
        KpColumn {
            line_width,
            hanging_indent_px,
            alignment,
        },
        &[],
        &mut scratch,
    )
}

/// Same as [`break_lines_knuth_plass_with_indent`], reusing caller-owned DP scratch buffers.
/// Column geometry for one paragraph: line 0 width, continuation-line indent and alignment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct KpColumn {
    pub(crate) line_width: f32,
    pub(crate) hanging_indent_px: f32,
    pub(crate) alignment: AlignmentMode,
}

pub(crate) fn break_lines_knuth_plass_with_indent_scratch<T>(
    items: &[KpItem<T>],
    column: KpColumn,
    forced: &[usize],
    scratch: &mut KpScratch,
) -> Vec<BrokenLine> {
    let KpColumn {
        line_width,
        hanging_indent_px,
        alignment,
    } = column;
    if items.is_empty() {
        return Vec::new();
    }
    let target_w = sanitize_line_width(line_width);
    let hang = sanitize_hanging_indent(hanging_indent_px, target_w);

    // Precompute prefix sums of natural width, stretch, and shrink over `items`.
    let n = items.len();
    scratch.sum_w.clear();
    scratch.sum_w.resize(n + 1, 0.0_f64);
    scratch.sum_y.clear();
    scratch.sum_y.resize(n + 1, 0.0_f64);
    scratch.sum_z.clear();
    scratch.sum_z.resize(n + 1, 0.0_f64);
    for (i, item) in items.iter().enumerate() {
        let (w, y, z) = match *item {
            KpItem::Box { width, .. } => (f64::from(sanitize_dim(width)), 0.0, 0.0),
            KpItem::Glue {
                width,
                stretch,
                shrink,
            } => (
                f64::from(sanitize_dim(width)),
                f64::from(sanitize_dim(stretch)),
                f64::from(sanitize_dim(shrink)),
            ),
            KpItem::Penalty { .. } => (0.0, 0.0, 0.0),
        };
        scratch.sum_w[i + 1] = scratch.sum_w[i] + w;
        scratch.sum_y[i + 1] = scratch.sum_y[i] + y;
        scratch.sum_z[i + 1] = scratch.sum_z[i] + z;
    }

    // Collect legal break positions: glue preceded by a box, non-infinite penalties, and end `n`.
    // Before the last forced break only the forced breaks themselves stay legal.
    let forced = valid_forced_prefix(items, forced);
    let last_forced = forced.last().copied();
    scratch.breakpoints.clear();
    scratch.breakpoints.push(0usize);
    for i in 0..n {
        let allowed = match last_forced {
            Some(last) if i <= last => forced.binary_search(&i).is_ok(),
            _ => is_legal_break(items, i),
        };
        if allowed {
            scratch.breakpoints.push(i);
        }
    }
    scratch.breakpoints.push(n);

    let problem = KpProblem {
        items,
        breakpoints: &scratch.breakpoints,
        sum_w: &scratch.sum_w,
        sum_y: &scratch.sum_y,
        sum_z: &scratch.sum_z,
        target_w,
        hanging_indent_px: hang,
        alignment,
        frozen_bp: forced.len(),
        forced_always_feasible: false,
    };

    // Try standard tolerance first, then relax smoothly (TeX emergency stretch) so
    // narrow columns or unbreakable tokens always yield a clean feasible solution.
    for &(max_ratio, emergency_stretch) in &[(2.5_f32, 0.0_f32), (6.0, 24.0), (50.0, 120.0)] {
        if let Some(lines) = solve_kp_dp(
            &problem,
            max_ratio,
            emergency_stretch,
            &mut scratch.dp_best,
        ) {
            return lines;
        }
    }

    // Forced breaks that no tolerance pass can honor (they did not come from an earlier layout
    // of this text) are still honored before giving up on them.
    if !forced.is_empty() {
        let lenient = KpProblem {
            forced_always_feasible: true,
            ..problem
        };
        if let Some(lines) = solve_kp_dp(&lenient, 50.0, 120.0, &mut scratch.dp_best) {
            return lines;
        }
    }

    // Fallback (only if a single unbreakable box exceeds target_w + emergency shrink).
    break_lines_greedy(items, (target_w - hang).max(40.0))
}

#[derive(Clone, Copy)]
struct DpNode {
    demerits: f64,
    prev_bp_idx: usize,
    ratio: f32,
    fitness: u8,
    flagged: bool,
    left_hang: f32,
    right_hang: f32,
    line_demerits: f32,
}

#[derive(Clone, Copy)]
struct KpProblem<'a, T> {
    items: &'a [KpItem<T>],
    breakpoints: &'a [usize],
    sum_w: &'a [f64],
    sum_y: &'a [f64],
    sum_z: &'a [f64],
    target_w: f32,
    hanging_indent_px: f32,
    alignment: AlignmentMode,
    /// Index in `breakpoints` of the last forced break (0 when nothing is forced). Breakpoints
    /// `1..=frozen_bp` are the forced breaks, each reachable only from the one before it.
    frozen_bp: usize,
    /// Accept forced lines however tight or loose they are (last-resort pass).
    forced_always_feasible: bool,
}

pub(crate) fn is_legal_break<T>(items: &[KpItem<T>], i: usize) -> bool {
    match items[i] {
        KpItem::Glue { .. } => i > 0 && matches!(items[i - 1], KpItem::Box { .. }),
        KpItem::Penalty { penalty, .. } => sanitize_penalty(penalty) < INFINITY_PENALTY,
        KpItem::Box { .. } => false,
    }
}

/// The longest prefix of `forced` that is strictly ascending and made of legal breakpoints.
pub(crate) fn valid_forced_prefix<'f, T>(items: &[KpItem<T>], forced: &'f [usize]) -> &'f [usize] {
    let mut prev = None;
    let len = forced
        .iter()
        .take_while(|&&f| {
            let ok = f < items.len() && prev.is_none_or(|p| f > p) && is_legal_break(items, f);
            prev = Some(f);
            ok
        })
        .count();
    &forced[..len]
}

pub(crate) fn end_penalty_info<T>(
    items: &[KpItem<T>],
    end_pos: usize,
    is_final_end: bool,
) -> (f32, f32, bool, f32) {
    if is_final_end {
        return (0.0, FORCED_BREAK_PENALTY, false, 0.0);
    }
    match items[end_pos] {
        KpItem::Penalty {
            width,
            penalty,
            flagged,
            right_protrusion,
        } => (
            sanitize_dim(width),
            sanitize_penalty(penalty),
            flagged,
            sanitize_dim(right_protrusion),
        ),
        _ => (0.0, 0.0, false, 0.0),
    }
}

fn solve_kp_dp<T>(
    problem: &KpProblem<'_, T>,
    max_ratio: f32,
    emergency_stretch: f32,
    best: &mut Vec<Option<DpNode>>,
) -> Option<Vec<BrokenLine>> {
    let KpProblem {
        items,
        breakpoints,
        sum_w,
        sum_y,
        sum_z,
        target_w,
        hanging_indent_px,
        alignment,
        frozen_bp,
        forced_always_feasible,
    } = *problem;
    let m = breakpoints.len();
    best.clear();
    best.resize(m, None);
    best[0] = Some(DpNode {
        demerits: 0.0,
        prev_bp_idx: 0,
        ratio: 0.0,
        fitness: 1,
        flagged: false,
        left_hang: 0.0,
        right_hang: 0.0,
        line_demerits: 0.0,
    });

    let n = items.len();
    for b_idx in 1..m {
        let end_pos = breakpoints[b_idx];
        let is_final_end = end_pos == n;

        let (pen_w, pen_val, pen_flagged, pen_right_protrusion) =
            end_penalty_info(items, end_pos, is_final_end);

        let mut best_for_end: Option<DpNode> = None;

        // A forced line runs from the previous forced break; a free line starts at or after the
        // last forced break.
        let forced_line = b_idx <= frozen_bp;
        let min_a = if forced_line { b_idx - 1 } else { frozen_bp };
        let lenient = forced_line && forced_always_feasible;
        let mut a_idx = b_idx;
        while a_idx > min_a {
            a_idx -= 1;
            let Some(prev) = best[a_idx] else {
                continue;
            };
            let start_pos = skip_leading_discardables(items, breakpoints[a_idx], end_pos);
            if start_pos >= end_pos && !is_final_end {
                continue;
            }

            let left_hang = first_box_left_protrusion(items, start_pos, end_pos);
            let right_hang = if pen_flagged && pen_w > 0.0 {
                pen_right_protrusion
            } else {
                last_box_right_protrusion(items, start_pos, end_pos)
            };

            let raw_w = (sum_w[end_pos] - sum_w[start_pos]) as f32 + pen_w - left_hang - right_hang;
            let stretch = (sum_y[end_pos] - sum_y[start_pos]) as f32 + emergency_stretch;
            let shrink = (sum_z[end_pos] - sum_z[start_pos]) as f32;
            let line_target_w = if a_idx == 0 {
                target_w
            } else {
                (target_w - hanging_indent_px).max(40.0)
            };

            let is_forced_last = is_final_end || pen_val <= FORCED_BREAK_PENALTY;
            let ratio = compute_ratio(
                LineMeasure {
                    raw_w,
                    target_w: line_target_w,
                    stretch,
                    shrink,
                },
                alignment,
                is_forced_last,
            );

            // If this line is already overfull past shrink tolerance, earlier continuation starts
            // are even longer; when `hanging_indent_px > 0`, still test `a_idx == 0` because line 0
            // has the wider unindented `target_w`.
            if !lenient && ratio < -1.0 && count_boxes(items, start_pos, end_pos) > 1 {
                if a_idx > 0 && hanging_indent_px > 0.0 && min_a == 0 {
                    a_idx = 1;
                    continue;
                }
                break;
            }
            if !lenient && ratio > max_ratio && !is_forced_last {
                continue;
            }

            let clamped_r = ratio.clamp(-1.0, max_ratio);
            let badness = compute_line_badness(
                alignment,
                is_forced_last,
                raw_w,
                line_target_w,
                clamped_r,
            );

            let mut line_d = compute_line_demerits(badness, pen_val);
            if pen_flagged && prev.flagged {
                line_d += FLAGGED_DEMERITS;
            }
            let fitness = fitness_class(clamped_r);
            if fitness.abs_diff(prev.fitness) > 1 {
                line_d += FITNESS_DEMERITS;
            }

            let total_d = prev.demerits + f64::from(line_d);
            if !line_d.is_finite() || !total_d.is_finite() {
                continue;
            }
            let replace = best_for_end.is_none_or(|cur| total_d < cur.demerits);
            if replace {
                best_for_end = Some(DpNode {
                    demerits: total_d,
                    prev_bp_idx: a_idx,
                    ratio: if is_forced_last && raw_w <= line_target_w {
                        0.0
                    } else {
                        clamped_r
                    },
                    fitness,
                    flagged: pen_flagged,
                    left_hang,
                    right_hang,
                    line_demerits: line_d,
                });
            }
        }

        best[b_idx] = best_for_end;
    }

    reconstruct_broken_lines(items, breakpoints, best)
}

fn compute_line_badness(
    alignment: AlignmentMode,
    is_forced_last: bool,
    raw_w: f32,
    line_target_w: f32,
    clamped_r: f32,
) -> f32 {
    if is_forced_last && raw_w <= line_target_w {
        0.0_f32
    } else if matches!(
        alignment,
        AlignmentMode::RaggedRight | AlignmentMode::Centered
    ) {
        let slack = (line_target_w - raw_w).max(0.0) / line_target_w;
        100.0 * slack * slack * 4.0
    } else {
        (100.0 * clamped_r.abs().powi(3)).min(10_000.0)
    }
}

fn compute_line_demerits(badness: f32, pen_val: f32) -> f32 {
    if pen_val >= 0.0 {
        (LINE_PENALTY + badness + pen_val).powi(2)
    } else if pen_val > FORCED_BREAK_PENALTY {
        (LINE_PENALTY + badness).powi(2) - pen_val * pen_val
    } else {
        (LINE_PENALTY + badness).powi(2)
    }
}

fn reconstruct_broken_lines<T>(
    items: &[KpItem<T>],
    breakpoints: &[usize],
    best: &[Option<DpNode>],
) -> Option<Vec<BrokenLine>> {
    let mut cur_idx = breakpoints.len() - 1;
    best[cur_idx]?;

    let mut lines = Vec::new();
    while cur_idx > 0 {
        let node = best[cur_idx]?;
        let prev_idx = node.prev_bp_idx;
        let end_pos = breakpoints[cur_idx];
        let start_pos = skip_leading_discardables(items, breakpoints[prev_idx], end_pos);
        lines.push(BrokenLine {
            item_range: start_pos..end_pos,
            adjustment_ratio: node.ratio,
            ends_with_hyphen: node.flagged,
            left_hang_px: node.left_hang,
            right_hang_px: node.right_hang,
            demerits: node.line_demerits,
        });
        cur_idx = prev_idx;
    }
    lines.reverse();
    Some(lines)
}

/// Greedy first-fit baseline breaker kept for comparison and overlong-token fallback.
pub fn break_lines_greedy<T>(items: &[KpItem<T>], line_width: f32) -> Vec<BrokenLine> {
    if items.is_empty() {
        return Vec::new();
    }
    let target_w = sanitize_line_width(line_width);
    let n = items.len();
    let mut lines = Vec::new();
    let mut line_start = 0usize;

    while line_start < n {
        let start = skip_leading_discardables(items, line_start, n);
        if start >= n {
            break;
        }
        let mut width = 0.0_f32;
        let mut stretch = 0.0_f32;
        let mut shrink = 0.0_f32;
        let mut last_legal_break: Option<(usize, f32, f32, f32, bool)> = None;
        let mut i = start;

        while i < n {
            match items[i] {
                KpItem::Box { width: w, .. } => {
                    let w = sanitize_dim(w);
                    if width + w > target_w && last_legal_break.is_some() {
                        break;
                    }
                    width += w;
                }
                KpItem::Glue {
                    width: w,
                    stretch: y,
                    shrink: z,
                } => {
                    if i > start && matches!(items[i - 1], KpItem::Box { .. }) {
                        last_legal_break = Some((i, width, stretch, shrink, false));
                    }
                    width += sanitize_dim(w);
                    stretch += sanitize_dim(y);
                    shrink += sanitize_dim(z);
                }
                KpItem::Penalty {
                    width: pw,
                    penalty,
                    flagged,
                    ..
                } => {
                    let pw = sanitize_dim(pw);
                    let penalty = sanitize_penalty(penalty);
                    if penalty <= FORCED_BREAK_PENALTY {
                        last_legal_break = Some((i, width + pw, stretch, shrink, flagged));
                        i += 1;
                        break;
                    }
                    if penalty < INFINITY_PENALTY && width + pw <= target_w {
                        last_legal_break = Some((i, width + pw, stretch, shrink, flagged));
                    }
                }
            }
            i += 1;
        }

        let (end, used_w, used_y, used_z, hyphen) = if i >= n {
            (n, width, stretch, shrink, false)
        } else if let Some(brk) = last_legal_break {
            brk
        } else {
            (i.max(start + 1), width, stretch, shrink, false)
        };

        let is_last = end >= n;
        let ratio = compute_ratio(
            LineMeasure {
                raw_w: used_w,
                target_w,
                stretch: used_y,
                shrink: used_z,
            },
            AlignmentMode::Justified,
            is_last,
        )
        .clamp(-1.0, 20.0);
        let badness = if is_last && used_w <= target_w {
            0.0
        } else {
            (100.0 * ratio.abs().powi(3)).min(10_000.0)
        };
        let demerits = (LINE_PENALTY + badness).powi(2);

        let right_hang_px = if hyphen
            && end < n
            && let KpItem::Penalty {
                right_protrusion, ..
            } = items[end]
        {
            sanitize_dim(right_protrusion)
        } else {
            last_box_right_protrusion(items, start, end)
        };

        lines.push(BrokenLine {
            item_range: start..end,
            adjustment_ratio: if is_last && used_w <= target_w {
                0.0
            } else {
                ratio
            },
            ends_with_hyphen: hyphen,
            left_hang_px: first_box_left_protrusion(items, start, end),
            right_hang_px,
            demerits,
        });

        line_start = if end < n { end + 1 } else { n };
    }

    lines
}

pub(crate) fn skip_leading_discardables<T>(items: &[KpItem<T>], mut idx: usize, end: usize) -> usize {
    if idx > 0 && idx < end && matches!(items[idx], KpItem::Glue { .. } | KpItem::Penalty { .. }) {
        idx += 1;
    }
    while idx < end && matches!(items[idx], KpItem::Glue { .. } | KpItem::Penalty { .. }) {
        idx += 1;
    }
    idx
}

pub(crate) fn first_box_left_protrusion<T>(items: &[KpItem<T>], start: usize, end: usize) -> f32 {
    for item in &items[start..end] {
        if let KpItem::Box {
            left_protrusion, ..
        } = *item
        {
            return sanitize_dim(left_protrusion);
        }
    }
    0.0
}

pub(crate) fn last_box_right_protrusion<T>(items: &[KpItem<T>], start: usize, end: usize) -> f32 {
    for item in items[start..end].iter().rev() {
        if let KpItem::Box {
            right_protrusion, ..
        } = *item
        {
            return sanitize_dim(right_protrusion);
        }
    }
    0.0
}

fn count_boxes<T>(items: &[KpItem<T>], start: usize, end: usize) -> usize {
    items[start..end]
        .iter()
        .filter(|it| matches!(it, KpItem::Box { .. }))
        .count()
}

struct LineMeasure {
    raw_w: f32,
    target_w: f32,
    stretch: f32,
    shrink: f32,
}

fn compute_ratio(measure: LineMeasure, alignment: AlignmentMode, is_forced_last: bool) -> f32 {
    if !measure.raw_w.is_finite() || !measure.target_w.is_finite() || measure.target_w <= 0.0 {
        return 0.0;
    }
    if measure.raw_w < measure.target_w {
        if is_forced_last
            || matches!(
                alignment,
                AlignmentMode::RaggedRight | AlignmentMode::Centered
            )
        {
            0.0
        } else if measure.stretch > 1e-4 {
            (measure.target_w - measure.raw_w) / measure.stretch
        } else {
            INFINITY_PENALTY
        }
    } else if measure.raw_w > measure.target_w {
        if measure.shrink > 1e-4 {
            (measure.target_w - measure.raw_w) / measure.shrink
        } else {
            -INFINITY_PENALTY
        }
    } else {
        0.0
    }
}

fn fitness_class(ratio: f32) -> u8 {
    if ratio < -0.5 {
        0
    } else if ratio <= 0.5 {
        1
    } else if ratio <= 1.0 {
        2
    } else {
        3
    }
}

/// Breaks like [`break_lines_knuth_plass_with_indent`], but the first lines end exactly at the
/// item indices in `forced` (ascending legal breakpoints); only the rest is optimized.
pub fn break_lines_knuth_plass_frozen_prefix<T>(
    items: &[KpItem<T>],
    line_width: f32,
    hanging_indent_px: f32,
    alignment: AlignmentMode,
    forced: &[usize],
) -> Vec<BrokenLine> {
    let mut scratch = KpScratch::default();
    break_lines_knuth_plass_with_indent_scratch(
        items,
        KpColumn {
            line_width,
            hanging_indent_px,
            alignment,
        },
        forced,
        &mut scratch,
    )
}
