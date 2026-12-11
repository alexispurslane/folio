//! Knuth-Plass optimal paragraph line breaking, Liang dictionary hyphenation,
//! and optical margin alignment (hanging punctuation).

use hyphenation::{Hyphenator, Language, Load, Standard};
use std::ops::Range;
use std::sync::OnceLock;

const INFINITY_PENALTY: f32 = 10_000.0;
const FORCED_BREAK_PENALTY: f32 = -10_000.0;
const FLAGGED_DEMERITS: f32 = 3_000.0;
const FITNESS_DEMERITS: f32 = 3_000.0;
const LINE_PENALTY: f32 = 10.0;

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
    if items.is_empty() {
        return Vec::new();
    }
    let target_w = line_width.max(40.0);
    let hang = hanging_indent_px.clamp(0.0, (target_w - 40.0).max(0.0));

    // Precompute prefix sums of natural width, stretch, and shrink over `items`.
    let n = items.len();
    let mut sum_w = vec![0.0_f64; n + 1];
    let mut sum_y = vec![0.0_f64; n + 1];
    let mut sum_z = vec![0.0_f64; n + 1];
    for i in 0..n {
        let (w, y, z) = match items[i] {
            KpItem::Box { width, .. } => (f64::from(width), 0.0, 0.0),
            KpItem::Glue {
                width,
                stretch,
                shrink,
            } => (f64::from(width), f64::from(stretch), f64::from(shrink)),
            KpItem::Penalty { .. } => (0.0, 0.0, 0.0),
        };
        sum_w[i + 1] = sum_w[i] + w;
        sum_y[i + 1] = sum_y[i] + y;
        sum_z[i + 1] = sum_z[i] + z;
    }

    // Collect legal break positions: glue preceded by a box, non-infinite penalties, and end `n`.
    let mut breakpoints = Vec::with_capacity(n / 2 + 2);
    breakpoints.push(0usize);
    for i in 0..n {
        let is_legal = match items[i] {
            KpItem::Glue { .. } => i > 0 && matches!(items[i - 1], KpItem::Box { .. }),
            KpItem::Penalty { penalty, .. } => penalty < INFINITY_PENALTY,
            KpItem::Box { .. } => false,
        };
        if is_legal {
            breakpoints.push(i);
        }
    }
    breakpoints.push(n);

    let problem = KpProblem {
        items,
        breakpoints: &breakpoints,
        sum_w: &sum_w,
        sum_y: &sum_y,
        sum_z: &sum_z,
        target_w,
        hanging_indent_px: hang,
        alignment,
    };

    // Try standard tolerance first, then relax smoothly (TeX emergency stretch) so
    // narrow columns or unbreakable tokens always yield a clean feasible solution.
    for &(max_ratio, emergency_stretch) in &[(2.5_f32, 0.0_f32), (6.0, 24.0), (50.0, 120.0)] {
        if let Some(lines) = solve_kp_dp(&problem, max_ratio, emergency_stretch) {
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

struct KpProblem<'a, T> {
    items: &'a [KpItem<T>],
    breakpoints: &'a [usize],
    sum_w: &'a [f64],
    sum_y: &'a [f64],
    sum_z: &'a [f64],
    target_w: f32,
    hanging_indent_px: f32,
    alignment: AlignmentMode,
}

fn end_penalty_info<T>(items: &[KpItem<T>], end_pos: usize, is_final_end: bool) -> (f32, f32, bool, f32) {
    if is_final_end {
        return (0.0, FORCED_BREAK_PENALTY, false, 0.0);
    }
    match items[end_pos] {
        KpItem::Penalty {
            width,
            penalty,
            flagged,
            right_protrusion,
        } => (width, penalty, flagged, right_protrusion),
        _ => (0.0, 0.0, false, 0.0),
    }
}

fn solve_kp_dp<T>(
    problem: &KpProblem<'_, T>,
    max_ratio: f32,
    emergency_stretch: f32,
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
    } = *problem;
    let m = breakpoints.len();
    let mut best: Vec<Option<DpNode>> = vec![None; m];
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

        for a_idx in (0..b_idx).rev() {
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

            // If this line is already overfull past shrink tolerance, earlier starts are even longer.
            if ratio < -1.0 {
                // Allow a single indivisible box wider than line_target_w so we never dead-end.
                let single_box = count_boxes(items, start_pos, end_pos) <= 1;
                if !single_box {
                    break;
                }
            }
            if ratio > max_ratio && !is_forced_last {
                continue;
            }

            let clamped_r = ratio.clamp(-1.0, max_ratio);
            let badness = if is_forced_last && raw_w <= line_target_w {
                0.0_f32
            } else if matches!(
                alignment,
                AlignmentMode::RaggedRight | AlignmentMode::Centered
            ) {
                // Minimize squared slack variance for balanced ragged or centered lines.
                let slack = (line_target_w - raw_w).max(0.0) / line_target_w;
                100.0 * slack * slack * 4.0
            } else {
                (100.0 * clamped_r.abs().powi(3)).min(10_000.0)
            };

            let mut line_d = if pen_val >= 0.0 {
                (LINE_PENALTY + badness + pen_val).powi(2)
            } else if pen_val > FORCED_BREAK_PENALTY {
                (LINE_PENALTY + badness).powi(2) - pen_val * pen_val
            } else {
                (LINE_PENALTY + badness).powi(2)
            };

            if pen_flagged && prev.flagged {
                line_d += FLAGGED_DEMERITS;
            }

            let fitness = fitness_class(clamped_r);
            if fitness.abs_diff(prev.fitness) > 1 {
                line_d += FITNESS_DEMERITS;
            }

            let total_d = prev.demerits + f64::from(line_d);
            let replace = match best_for_end {
                None => true,
                Some(cur) => total_d < cur.demerits,
            };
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

    let mut cur_idx = m - 1;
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
    let target_w = line_width.max(40.0);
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
                    width += w;
                    stretch += y;
                    shrink += z;
                }
                KpItem::Penalty {
                    width: pw,
                    penalty,
                    flagged,
                    ..
                } => {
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
            right_protrusion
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

fn skip_leading_discardables<T>(items: &[KpItem<T>], mut idx: usize, end: usize) -> usize {
    if idx > 0 && idx < end && matches!(items[idx], KpItem::Glue { .. } | KpItem::Penalty { .. }) {
        idx += 1;
    }
    while idx < end && matches!(items[idx], KpItem::Glue { .. } | KpItem::Penalty { .. }) {
        idx += 1;
    }
    idx
}

fn first_box_left_protrusion<T>(items: &[KpItem<T>], start: usize, end: usize) -> f32 {
    for item in &items[start..end] {
        if let KpItem::Box {
            left_protrusion, ..
        } = *item
        {
            return left_protrusion;
        }
    }
    0.0
}

fn last_box_right_protrusion<T>(items: &[KpItem<T>], start: usize, end: usize) -> f32 {
    for item in items[start..end].iter().rev() {
        if let KpItem::Box {
            right_protrusion, ..
        } = *item
        {
            return right_protrusion;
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
