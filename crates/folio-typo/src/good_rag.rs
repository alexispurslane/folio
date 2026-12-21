//! Good Rag line breaking for ragged-right prose.
//!
//! The cost model follows Jean Chen's Good Rag (<https://goodrag.design/SKILL.md>, MIT): aim the
//! right edge close to a rectangle without justifying. All breaks of a paragraph are chosen
//! together, and each line may tighten or loosen its letter spacing and word spaces by one shared
//! factor `u` in `[-1, 1]` (at most 20/1000 em of tracking and 20% of word space, "near perfect").
//!
//! The cost of one line, in percent of the column width `W`:
//!
//! - `short` = how far the adjusted line ends before the target edge, squared;
//! - `8 * dent^2`, where `dent` = the part of `short` past 4% (a visible bite out of the edge);
//! - `16 * u^2` for using the spacing allowance;
//! - the break cost of the word that ends the line ("the", "a", ... want to stay with the next);
//! - on the last line, 9000 for a single word (a widow) and 60 for a stub under a quarter of `W`;
//! - between two non-last lines, `20 * (u_prev - u)^2`, so a tight line never sits beside a loose one.
//!
//! The target edge is tried from the full column to 8% inside it, at a cost of `1.5 * e^2` for an
//! edge `e` percent inside.

use crate::knuth_plass::{
    BrokenLine, FORCED_BREAK_PENALTY, KpItem, break_lines_greedy, end_penalty_info,
    first_box_left_protrusion, is_legal_break, last_box_right_protrusion, sanitize_dim,
    sanitize_hanging_indent, sanitize_line_width, skip_leading_discardables, valid_forced_prefix,
};

/// Most tracking a line may add or remove, as a fraction of the em (20/1000 em).
pub const RAG_TRACKING_LIMIT_EM: f32 = 0.020;
/// Most a line may widen or narrow its word spaces, as a fraction of their width (20%).
pub const RAG_WORD_SPACE_LIMIT: f32 = 0.20;

const MAX_EDGE_INSET_PERCENT: u8 = 8;
const DENT_THRESHOLD_PERCENT: f64 = 4.0;
const WIDOW_COST: f64 = 9000.0;
const STUB_COST: f64 = 60.0;
const HYPHEN_COST: f64 = 40.0;
const CONSECUTIVE_HYPHEN_COST: f64 = 4000.0;

/// Per-item inputs that only Good Rag needs, parallel to the item stream.
pub struct RagInputs<'a> {
    /// Extra cost of breaking at item `i` (the break cost of the word before it), or 0.
    pub break_cost: &'a [f32],
    /// How many tracking slots item `i` holds (characters of a box, 1 for a word space).
    pub track_units: &'a [f32],
    /// The em, in pixels, that tracking is measured in.
    pub em_px: f32,
}

/// One paragraph to break: items, column geometry and the Good Rag inputs.
pub struct RagParagraph<'a, T> {
    pub items: &'a [KpItem<T>],
    pub line_width: f32,
    pub hanging_indent_px: f32,
    pub inputs: RagInputs<'a>,
    /// Ascending breakpoint item indices that the first lines must end at (edit-stable reflow).
    pub forced: &'a [usize],
}

/// Breaks `para` into ragged lines with the Good Rag cost model. Each line's
/// `adjustment_ratio` is its spacing factor `u` in `[-1, 1]`.
pub fn break_lines_good_rag<T>(para: &RagParagraph<'_, T>) -> Vec<BrokenLine> {
    if para.items.is_empty() {
        return Vec::new();
    }
    let prep = Prepared::new(para);
    let mut best: Option<(f64, Vec<BrokenLine>)> = None;
    for inset in 0..=MAX_EDGE_INSET_PERCENT {
        if let Some((cost, lines)) = prep.solve(inset, false)
            && best.as_ref().is_none_or(|(b, _)| cost < *b)
        {
            best = Some((cost, lines));
        }
    }
    if let Some((_, lines)) = best {
        return lines;
    }
    if prep.frozen_bp > 0
        && let Some((_, lines)) = prep.solve(0, true)
    {
        return lines;
    }
    break_lines_greedy(para.items, para.line_width)
}

/// Prefix sums and legal breakpoints for one paragraph, shared by every edge inset.
struct Prepared<'a, T> {
    items: &'a [KpItem<T>],
    break_cost: &'a [f32],
    em_px: f64,
    target_w: f64,
    hang: f64,
    /// Prefix sums over items of natural width, word-space width, word-space count and
    /// tracking slots.
    sum_w: Vec<f64>,
    sum_glue_w: Vec<f64>,
    sum_gaps: Vec<u32>,
    sum_track: Vec<f64>,
    /// Prefix sums of legal breakpoints (and unflagged legal breakpoints) in `items`,
    /// independent of forced-prefix filtering.
    sum_legal_breaks: Vec<u32>,
    sum_unflagged_breaks: Vec<u32>,
    breakpoints: Vec<usize>,
    /// Index in `breakpoints` of the last forced break (0 when nothing is forced).
    frozen_bp: usize,
}

/// One line candidate from breakpoint `a` to breakpoint `b`.
struct LineEval {
    cost: f64,
    u: f64,
    is_last: bool,
    flagged: bool,
    left_hang: f32,
    right_hang: f32,
}

enum LineFit {
    Fits(LineEval),
    /// Too long even at the tightest spacing; every longer line is too long as well.
    TooLong,
    Empty,
}

/// One way to reach a breakpoint: the line that ends there and the best history before it.
#[derive(Clone, Copy)]
struct State {
    a_idx: usize,
    back: usize,
    cost: f64,
    u: Option<f64>,
    flagged: bool,
    left_hang: f32,
    right_hang: f32,
    line_cost: f64,
}

impl<'a, T> Prepared<'a, T> {
    fn new(para: &RagParagraph<'a, T>) -> Self {
        let items = para.items;
        let n = items.len();
        let mut sum_w = vec![0.0; n + 1];
        let mut sum_glue_w = vec![0.0; n + 1];
        let mut sum_gaps = vec![0u32; n + 1];
        let mut sum_track = vec![0.0; n + 1];
        let mut sum_legal_breaks = vec![0u32; n + 1];
        let mut sum_unflagged_breaks = vec![0u32; n + 1];
        for (i, item) in items.iter().enumerate() {
            let (w, glue_w, gap) = match *item {
                KpItem::Box { width, .. } => (f64::from(sanitize_dim(width)), 0.0, 0),
                KpItem::Glue { width, .. } => {
                    let w = f64::from(sanitize_dim(width));
                    (w, w, 1)
                }
                KpItem::Penalty { .. } => (0.0, 0.0, 0),
            };
            let track = para
                .inputs
                .track_units
                .get(i)
                .map_or(0.0, |&t| f64::from(sanitize_dim(t)));
            let legal = u32::from(is_legal_break(items, i));
            let unflagged = u32::from(
                legal != 0 && !matches!(*item, KpItem::Penalty { flagged: true, .. }),
            );
            sum_w[i + 1] = sum_w[i] + w;
            sum_glue_w[i + 1] = sum_glue_w[i] + glue_w;
            sum_gaps[i + 1] = sum_gaps[i] + gap;
            sum_track[i + 1] = sum_track[i] + track;
            sum_legal_breaks[i + 1] = sum_legal_breaks[i] + legal;
            sum_unflagged_breaks[i + 1] = sum_unflagged_breaks[i] + unflagged;
        }
        let forced = valid_forced_prefix(items, para.forced);
        let last_forced = forced.last().copied();
        let mut breakpoints = vec![0usize];
        for i in 0..n {
            let allowed = match last_forced {
                Some(last) if i <= last => forced.binary_search(&i).is_ok(),
                _ => is_legal_break(items, i),
            };
            if allowed {
                breakpoints.push(i);
            }
        }
        breakpoints.push(n);
        let target_w = sanitize_line_width(para.line_width);
        Self {
            items,
            break_cost: para.inputs.break_cost,
            em_px: f64::from(sanitize_dim(para.inputs.em_px)),
            target_w: f64::from(target_w),
            hang: f64::from(sanitize_hanging_indent(para.hanging_indent_px, target_w)),
            sum_w,
            sum_glue_w,
            sum_gaps,
            sum_track,
            sum_legal_breaks,
            sum_unflagged_breaks,
            breakpoints,
            frozen_bp: forced.len(),
        }
    }

    /// Cost and spacing factor of the line from breakpoint `a_idx` to `b_idx` against an edge
    /// `inset` percent inside the column. Overfull forced lines are accepted only when
    /// `allow_overfull_forced` is set (last-resort pass).
    fn eval_line(&self, a_idx: usize, b_idx: usize, inset: u8, allow_overfull_forced: bool) -> LineFit {
        let n = self.items.len();
        let end = self.breakpoints[b_idx];
        let start = skip_leading_discardables(self.items, self.breakpoints[a_idx], end);
        let is_final = end == n;
        if start >= end && !is_final {
            return LineFit::Empty;
        }
        let (pen_w, pen_val, flagged, pen_right) = end_penalty_info(self.items, end, is_final);
        let left_hang = first_box_left_protrusion(self.items, start, end);
        let right_hang = if flagged && pen_w > 0.0 {
            pen_right
        } else {
            last_box_right_protrusion(self.items, start, end)
        };
        let natural = self.sum_w[end] - self.sum_w[start] + f64::from(pen_w)
            - f64::from(left_hang)
            - f64::from(right_hang);
        let col_w = if a_idx == 0 {
            self.target_w
        } else {
            (self.target_w - self.hang).max(40.0)
        };
        let edge = col_w * (1.0 - f64::from(inset) / 100.0);
        let gaps = self.sum_gaps[end] - self.sum_gaps[start];
        let give = (self.sum_glue_w[end] - self.sum_glue_w[start]) * f64::from(RAG_WORD_SPACE_LIMIT)
            + (self.sum_track[end] - self.sum_track[start])
                * self.em_px
                * f64::from(RAG_TRACKING_LIMIT_EM);
        let is_last = is_final || pen_val <= FORCED_BREAK_PENALTY;

        let mut u = if natural > edge {
            if give > 1e-9 { -(natural - edge) / give } else { f64::NEG_INFINITY }
        } else if is_last {
            0.0
        } else if give > 1e-9 {
            ((edge - natural) / give).min(1.0)
        } else {
            0.0
        };
        let can_split = self.sum_legal_breaks[end] > self.sum_legal_breaks[start];
        if u < -1.0 {
            if allow_overfull_forced {
                u = -1.0;
            } else if can_split {
                return LineFit::TooLong;
            } else {
                u = 0.0;
            }
        }
        let short = if is_last {
            0.0
        } else {
            ((edge - natural - u * give) / col_w * 100.0).max(0.0)
        };
        let dent = (short - DENT_THRESHOLD_PERCENT).max(0.0);
        let mut cost = short * short + 8.0 * dent * dent + 16.0 * u * u;
        if !is_last {
            cost += self
                .break_cost
                .get(end)
                .map_or(0.0, |&c| f64::from(sanitize_dim(c)));
        }
        if is_last && a_idx > 0 {
            let has_unflagged_inner_break =
                self.sum_unflagged_breaks[end] > self.sum_unflagged_breaks[start];
            if gaps == 0 && !has_unflagged_inner_break {
                cost += WIDOW_COST;
            }
            if natural < col_w * 0.25 {
                cost += STUB_COST;
            }
        }
        if flagged {
            cost += HYPHEN_COST;
        }
        LineFit::Fits(LineEval {
            cost,
            u,
            is_last,
            flagged,
            left_hang,
            right_hang,
        })
    }

    /// Best breaks for one edge inset, with the total cost including the inset's own cost.
    fn solve(&self, inset: u8, allow_overfull_forced: bool) -> Option<(f64, Vec<BrokenLine>)> {
        let m = self.breakpoints.len();
        let mut states: Vec<Vec<State>> = vec![Vec::new(); m];
        states[0].push(State {
            a_idx: 0,
            back: 0,
            cost: 1.5 * f64::from(inset) * f64::from(inset),
            u: None,
            flagged: false,
            left_hang: 0.0,
            right_hang: 0.0,
            line_cost: 0.0,
        });
        for b_idx in 1..m {
            let forced = b_idx <= self.frozen_bp;
            let min_a = if forced { b_idx - 1 } else { self.frozen_bp };
            let mut a_idx = b_idx;
            while a_idx > min_a {
                a_idx -= 1;
                if states[a_idx].is_empty() {
                    continue;
                }
                let line = match self.eval_line(a_idx, b_idx, inset, forced && allow_overfull_forced) {
                    LineFit::Fits(line) => line,
                    LineFit::TooLong => break,
                    LineFit::Empty => continue,
                };
                if let Some(state) = best_transition(&states[a_idx], a_idx, &line) {
                    states[b_idx].push(state);
                }
            }
        }
        let (end_back, end_state) = states[m - 1]
            .iter()
            .enumerate()
            .min_by(|x, y| x.1.cost.total_cmp(&y.1.cost))?;
        let total = end_state.cost;
        let mut lines = Vec::new();
        let (mut b_idx, mut back) = (m - 1, end_back);
        while b_idx > 0 {
            let st = states[b_idx][back];
            let end = self.breakpoints[b_idx];
            let start = skip_leading_discardables(self.items, self.breakpoints[st.a_idx], end);
            lines.push(BrokenLine {
                item_range: start..end,
                adjustment_ratio: st.u.unwrap_or(0.0) as f32,
                ends_with_hyphen: st.flagged,
                left_hang_px: st.left_hang,
                right_hang_px: st.right_hang,
                demerits: st.line_cost as f32,
            });
            back = st.back;
            b_idx = st.a_idx;
        }
        lines.reverse();
        Some((total, lines))
    }
}

/// The cheapest way to append `line` (which starts at breakpoint `a_idx`) to one of the states
/// that end at `a_idx`.
fn best_transition(prev_states: &[State], a_idx: usize, line: &LineEval) -> Option<State> {
    prev_states
        .iter()
        .enumerate()
        .map(|(back, prev)| {
            let jump = match prev.u {
                Some(prev_u) if !line.is_last => 20.0 * (prev_u - line.u).powi(2),
                _ => 0.0,
            };
            let hyphens = if line.flagged && prev.flagged {
                CONSECUTIVE_HYPHEN_COST
            } else {
                0.0
            };
            (back, prev.cost + line.cost + jump + hyphens)
        })
        .filter(|(_, c)| c.is_finite())
        .min_by(|x, y| x.1.total_cmp(&y.1))
        .map(|(back, cost)| State {
            a_idx,
            back,
            cost,
            u: Some(line.u),
            flagged: line.flagged,
            left_hang: line.left_hang,
            right_hang: line.right_hang,
            line_cost: line.cost,
        })
}

/// Good Rag's break cost for ending a line on `word` when `next` starts the following line:
/// articles, determiners and abbreviations bind hardest, then prepositions, then conjunctions and
/// pronouns; a number binds to what it counts, a dash never starts a line, and two capitalized
/// words (a name) stay together.
pub fn rag_break_cost(word: &str, next: &str) -> f32 {
    const NEVER: &[&str] = &[
        "a", "an", "the", "this", "these", "those", "every", "each", "no", "mr", "mr.", "mrs",
        "mrs.", "ms", "ms.", "dr", "dr.", "st", "st.", "p.", "pp.", "fig.",
    ];
    const RARE: &[&str] = &[
        "of", "to", "in", "on", "at", "by", "for", "with", "from", "into", "onto", "upon",
        "about", "over", "under", "than", "via", "per", "like", "my", "your", "his", "her",
        "its", "our", "their",
    ];
    const AVOID: &[&str] = &[
        "and", "or", "but", "nor", "as", "if", "so", "i", "we", "you", "he", "she", "it",
        "they", "is", "am", "are", "was", "were", "be", "been", "not", "very", "more", "most",
        "such",
    ];
    let clean = word
        .trim_start_matches(|c: char| !(c.is_alphanumeric() || c == '_'))
        .to_lowercase();
    let starts_with_dash = next.starts_with(['-', '\u{2013}', '\u{2014}']);
    if starts_with_dash || NEVER.contains(&clean.as_str()) || is_number_word(&clean) {
        return 60.0;
    }
    if RARE.contains(&clean.as_str()) {
        return 12.0;
    }
    if AVOID.contains(&clean.as_str()) {
        return 3.0;
    }
    let capital = |s: &str| s.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    let ends_clause = word.ends_with(['.', '!', '?', ',', ';', ':']);
    if capital(word) && capital(next) && !ends_clause {
        8.0
    } else {
        0.0
    }
}

/// `[$£€]?` digit then digits, dots and commas only (a count or an amount).
fn is_number_word(clean: &str) -> bool {
    let digits = clean.strip_prefix(['$', '\u{a3}', '\u{20ac}']).unwrap_or(clean);
    let mut chars = digits.chars();
    chars.next().is_some_and(|c| c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_digit() || c == '.' || c == ',')
}
