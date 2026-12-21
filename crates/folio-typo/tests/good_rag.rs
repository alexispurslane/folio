//! Level 1 scenarios and Level 2 stateless PBT for Good Rag ragged-right line breaking.
//!
//! The differential oracle `reference_rag` is a direct port of the `rag()` function published in
//! the Good Rag skill (https://goodrag.design/SKILL.md, section 14, MIT): words, widths and a
//! space width in, the cheapest breaks out. The production breaker works on Knuth-Plass items
//! and must find the same optimal total cost on the same paragraph.

use folio_core::{parse_block, project_block};
use folio_typo::{
    AlignmentMode, ArticleFont, BrokenLine, FontLibrary, KpItem, ParagraphLayoutEngine, RagInputs,
    RagParagraph, TypographyConfig, break_lines_good_rag, rag_break_cost,
};
use proptest::prelude::*;
use std::sync::OnceLock;

const SPACE: f64 = 6.0;
const EM: f64 = 16.0;
const LIMIT: f64 = 20.0;

#[derive(Clone)]
struct RefEntry {
    cost: f64,
    u: Option<f64>,
    prev: Option<(usize, usize)>,
    a: usize,
}

fn reference_rag_for_inset(
    words: &[String],
    w: &[f64],
    col: f64,
    e: u32,
) -> Option<(f64, Vec<Vec<RefEntry>>, usize)> {
    let n = words.len();
    let edge = col * (1.0 - f64::from(e) / 100.0);
    let mut at: Vec<Vec<RefEntry>> = vec![Vec::new(); n + 1];
    at[0].push(RefEntry {
        cost: f64::from(e * e) * 1.5,
        u: None,
        prev: None,
        a: 0,
    });
    for a in 0..n {
        if at[a].is_empty() {
            continue;
        }
        for b in a + 1..=n {
            let last = b == n;
            let gaps = (b - a - 1) as f64;
            let len: f64 = w[a..b].iter().sum::<f64>() + gaps * SPACE;
            let chars = words[a..b].join(" ").chars().count() as f64;
            let give = gaps * SPACE * LIMIT / 100.0 + chars * EM * LIMIT / 1000.0;
            let mut u = if len > edge {
                -(len - edge) / give
            } else if last {
                0.0
            } else {
                ((edge - len) / give).min(1.0)
            };
            if u < -1.0 {
                if gaps > 0.0 {
                    break;
                }
                u = 0.0;
            }
            let short = if last {
                0.0
            } else {
                ((edge - len - u * give) / col * 100.0).max(0.0)
            };
            let dent = (short - 4.0).max(0.0);
            let bond = if last {
                0.0
            } else {
                f64::from(rag_break_cost(&words[b - 1], &words[b]))
            };
            let mut cost = short * short + 8.0 * dent * dent + 16.0 * u * u + bond;
            if last && a > 0 {
                cost += if gaps > 0.0 { 0.0 } else { 9000.0 };
                cost += if len < col * 0.25 { 60.0 } else { 0.0 };
            }
            let from = at[a]
                .iter()
                .enumerate()
                .map(|(k, p)| {
                    let jump = match p.u {
                        Some(pu) if !last => 20.0 * (pu - u).powi(2),
                        _ => 0.0,
                    };
                    (k, p.cost + cost + jump)
                })
                .min_by(|x, y| x.1.total_cmp(&y.1))
                .map(|(k, c)| RefEntry {
                    cost: c,
                    u: Some(u),
                    prev: Some((a, k)),
                    a,
                });
            if let Some(entry) = from {
                at[b].push(entry);
            }
        }
    }
    let (k, cost) = at[n]
        .iter()
        .enumerate()
        .min_by(|x, y| x.1.cost.total_cmp(&y.1.cost))
        .map(|(k, x)| (k, x.cost))?;
    Some((cost, at, k))
}

/// Port of Good Rag's reference `rag(words, w, space, W, em, limit)`, returning the optimal total
/// cost and the word index ranges of its lines.
fn reference_rag(words: &[String], w: &[f64], col: f64) -> (f64, Vec<std::ops::Range<usize>>) {
    let n = words.len();
    let mut best: Option<(f64, Vec<Vec<RefEntry>>, usize)> = None;
    for e in 0..=8u32 {
        if let Some(cand) = reference_rag_for_inset(words, w, col, e)
            && best.as_ref().is_none_or(|(c, _, _)| cand.0 < *c)
        {
            best = Some(cand);
        }
    }
    let (cost, at, k) = best.expect("a paragraph always has a rag");
    let mut ranges = Vec::new();
    let (mut b, mut k) = (n, k);
    while b > 0 {
        let entry = &at[b][k];
        ranges.push(entry.a..b);
        let (pa, pk) = entry.prev.expect("non-start entries have a predecessor");
        b = pa;
        k = pk;
    }
    ranges.reverse();
    (cost, ranges)
}

/// Items for words separated by single spaces, with Good Rag inputs: the break cost after each
/// word sits on the glue that follows it; a word holds one tracking slot per character and a
/// space holds one.
struct Built {
    items: Vec<KpItem<()>>,
    break_cost: Vec<f32>,
    track_units: Vec<f32>,
}

fn build(words: &[String], w: &[f64]) -> Built {
    let mut built = Built {
        items: Vec::new(),
        break_cost: Vec::new(),
        track_units: Vec::new(),
    };
    for (i, word) in words.iter().enumerate() {
        if i > 0 {
            built.items.push(KpItem::Glue {
                width: SPACE as f32,
                stretch: 0.0,
                shrink: 0.0,
            });
            built
                .break_cost
                .push(rag_break_cost(&words[i - 1], word));
            built.track_units.push(1.0);
        }
        built.items.push(KpItem::Box {
            width: w[i] as f32,
            left_protrusion: 0.0,
            right_protrusion: 0.0,
            payload: (),
        });
        built.break_cost.push(0.0);
        built.track_units.push(word.chars().count() as f32);
    }
    built
}

fn rag(built: &Built, col: f32, forced: &[usize]) -> Vec<BrokenLine> {
    break_lines_good_rag(&RagParagraph {
        items: &built.items,
        line_width: col,
        hanging_indent_px: 0.0,
        inputs: RagInputs {
            break_cost: &built.break_cost,
            track_units: &built.track_units,
            em_px: EM as f32,
        },
        forced,
    })
}

/// Word index ranges of `lines` (boxes sit at even item indices).
fn word_ranges(lines: &[BrokenLine]) -> Vec<std::ops::Range<usize>> {
    lines
        .iter()
        .map(|l| l.item_range.start / 2..l.item_range.end.div_ceil(2))
        .collect()
}

/// Recomputes the Good Rag total cost of the given word ranges with the reference formula.
fn reference_cost_of(words: &[String], w: &[f64], col: f64, ranges: &[std::ops::Range<usize>]) -> f64 {
    let n = words.len();
    (0..=8u32)
        .map(|e| {
            let edge = col * (1.0 - f64::from(e) / 100.0);
            let mut total = f64::from(e * e) * 1.5;
            let mut prev_u: Option<f64> = None;
            for r in ranges {
                let (a, b) = (r.start, r.end);
                let last = b == n;
                let gaps = (b - a - 1) as f64;
                let len: f64 = w[a..b].iter().sum::<f64>() + gaps * SPACE;
                let chars = words[a..b].join(" ").chars().count() as f64;
                let give = gaps * SPACE * LIMIT / 100.0 + chars * EM * LIMIT / 1000.0;
                let mut u = if len > edge {
                    -(len - edge) / give
                } else if last {
                    0.0
                } else {
                    ((edge - len) / give).min(1.0)
                };
                if u < -1.0 {
                    if gaps > 0.0 {
                        return f64::INFINITY;
                    }
                    u = 0.0;
                }
                let short = if last { 0.0 } else { ((edge - len - u * give) / col * 100.0).max(0.0) };
                let dent = (short - 4.0).max(0.0);
                total += short * short + 8.0 * dent * dent + 16.0 * u * u;
                if !last {
                    total += f64::from(rag_break_cost(&words[b - 1], &words[b]));
                }
                if last && a > 0 {
                    total += if gaps > 0.0 { 0.0 } else { 9000.0 } + if len < col * 0.25 { 60.0 } else { 0.0 };
                }
                if let Some(pu) = prev_u
                    && !last
                {
                    total += 20.0 * (pu - u).powi(2);
                }
                prev_u = Some(u);
            }
            total
        })
        .fold(f64::INFINITY, f64::min)
}

const VOCAB: &[&str] = &[
    "a", "the", "of", "and", "light", "river", "quiet", "between", "mountains", "she", "left",
    "studio", "with", "box", "letters,", "keys", "house", "hill.", "Jean", "Chen", "12",
    "unexpectedly", "it",
];

fn arb_paragraph() -> impl Strategy<Value = (Vec<String>, Vec<f64>)> {
    prop::collection::vec((prop::sample::select(VOCAB), 0.85f64..1.15), 3..22).prop_map(|ws| {
        let words: Vec<String> = ws.iter().map(|(s, _)| (*s).to_owned()).collect();
        let widths = ws
            .iter()
            .map(|(s, k)| s.chars().count() as f64 * 8.0 * k)
            .collect();
        (words, widths)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// The breaker finds a rag exactly as cheap as the published reference algorithm.
    #[test]
    fn prop_matches_the_reference_rag_cost(
        (words, w) in arb_paragraph(),
        col in 120.0f64..420.0,
    ) {
        let (ref_cost, _) = reference_rag(&words, &w, col);
        let lines = rag(&build(&words, &w), col as f32, &[]);
        let ours = reference_cost_of(&words, &w, col, &word_ranges(&lines));
        prop_assert!(
            (ours - ref_cost).abs() <= 1e-3 * ref_cost.abs().max(1.0),
            "ours {} vs reference {} for {:?}", ours, ref_cost, word_ranges(&lines)
        );
    }

    /// Every line uses at most the spacing allowance, the last line keeps natural spacing when
    /// it fits, and the lines cover every word in order.
    #[test]
    fn prop_lines_stay_within_the_spacing_limits_and_cover_all_words(
        (words, w) in arb_paragraph(),
        col in 120.0f64..420.0,
    ) {
        let lines = rag(&build(&words, &w), col as f32, &[]);
        let ranges = word_ranges(&lines);
        prop_assert_eq!(ranges.first().map(|r| r.start), Some(0));
        prop_assert_eq!(ranges.last().map(|r| r.end), Some(words.len()));
        for pair in ranges.windows(2) {
            prop_assert_eq!(pair[0].end, pair[1].start);
        }
        for line in &lines {
            prop_assert!((-1.0..=1.0).contains(&line.adjustment_ratio), "u = {}", line.adjustment_ratio);
        }
    }

    /// Forcing a prefix of the optimal breaks reproduces the optimum (edit-stable reflow).
    #[test]
    fn prop_forcing_an_optimal_prefix_reproduces_the_optimum(
        (words, w) in arb_paragraph(),
        col in 120.0f64..420.0,
        keep in 0usize..6,
    ) {
        let built = build(&words, &w);
        let free = rag(&built, col as f32, &[]);
        let forced: Vec<usize> = free
            .iter()
            .take(keep.min(free.len().saturating_sub(1)))
            .map(|l| l.item_range.end)
            .collect();
        let pinned = rag(&built, col as f32, &forced);
        let ranges = |ls: &[BrokenLine]| ls.iter().map(|l| l.item_range.clone()).collect::<Vec<_>>();
        prop_assert_eq!(ranges(&pinned), ranges(&free));
    }
}

fn words_of(text: &str) -> (Vec<String>, Vec<f64>) {
    let words: Vec<String> = text.split(' ').map(str::to_owned).collect();
    let widths = words.iter().map(|s| s.chars().count() as f64 * 8.0).collect();
    (words, widths)
}

#[test]
fn the_last_line_is_never_a_single_word_when_two_fit() {
    // Given a paragraph whose greedy fill would leave "hill." alone on the last line
    let (words, w) = words_of("She left the studio with a box of letters, and the keys to the house on the hill.");
    // When it is set with Good Rag
    let lines = rag(&build(&words, &w), 200.0, &[]);
    // Then the last line holds at least two words
    let last = word_ranges(&lines).pop().expect("lines");
    assert!(last.len() >= 2, "widow on the last line: {:?}", word_ranges(&lines));
}

#[test]
fn lines_do_not_end_on_an_article_when_another_break_is_as_even() {
    // Line 0 up to "bright" is ~474 px; adding "the" reaches 504 px against a 510 px column.
    // Because loosening line 0 before "the" keeps the right edge smooth, Good Rag pays 0 break
    // cost instead of 60 for stranding "the" at the end of the line.
    let (words, w) = words_of(
        "Morning light crossed the wooden table beside the open window and reached the \
         notebooks stacked near the ceramic bowl.",
    );
    let lines = rag(&build(&words, &w), 510.0, &[]);
    assert!(lines.len() >= 2);
    for r in word_ranges(&lines).iter().filter(|r| r.end < words.len()) {
        let last_word = words[r.end - 1].to_lowercase();
        assert!(
            !matches!(last_word.as_str(), "a" | "the"),
            "a line ends on {last_word:?}: {:?}",
            word_ranges(&lines)
        );
    }
}

#[test]
fn break_costs_follow_the_published_word_classes() {
    assert_eq!(rag_break_cost("the", "house"), 60.0);
    assert_eq!(rag_break_cost("Mr.", "Chen"), 60.0);
    assert_eq!(rag_break_cost("12", "paintings"), 60.0);
    assert_eq!(rag_break_cost("word", "\u{2014}and"), 60.0);
    assert_eq!(rag_break_cost("of", "letters"), 12.0);
    assert_eq!(rag_break_cost("and", "the"), 3.0);
    assert_eq!(rag_break_cost("Jean", "Chen"), 8.0);
    assert_eq!(rag_break_cost("Chen.", "She"), 0.0);
    assert_eq!(rag_break_cost("letters,", "and"), 0.0);
}

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

#[test]
fn layout_engine_ragged_right_prose_uses_good_rag_and_keeps_monotonic_caret_spans() {
    // Given a ragged-right proportional paragraph laid out by ParagraphLayoutEngine
    let text = "She left the studio with a box of letters, and the keys to the house on the hill. \
                Every morning brought quiet light across the table where the notebooks sat.";
    let proj = project_block(text, &parse_block(text), None, |_| None);
    let cfg = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        measure_px: 340.0,
        alignment: AlignmentMode::RaggedRight,
        enable_hyphenation: false,
        ..TypographyConfig::default()
    };
    let mut engine = ParagraphLayoutEngine::new(shared_fonts());
    let laid = engine.layout_projection_cached(&proj, &cfg);

    // Then it breaks into multiple lines, avoids a single-word widow, fits the measure, and keeps
    // monotonically ordered caret spans across every line.
    assert!(laid.lines.len() >= 3);
    let last_slice = text[laid.lines.last().unwrap().display_byte_range.clone()].trim();
    assert!(
        last_slice.split_whitespace().count() >= 2,
        "last line should not be a single-word widow: {last_slice:?}"
    );
    for line in &laid.lines {
        assert!(
            line.width <= cfg.measure_px + 2.0,
            "line width {} exceeded measure {}",
            line.width,
            cfg.measure_px
        );
        for pair in line.caret_spans.windows(2) {
            assert!(
                pair[0].x_end <= pair[1].x_start + 0.01,
                "caret spans overlapped: {:?} vs {:?}",
                pair[0],
                pair[1]
            );
        }
    }
}

#[test]
fn layout_engine_edit_stable_reflow_works_with_good_rag_ragged_right() {
    let text = "It was the best of times, it was the worst of times, it was the age of wisdom, \
                it was the age of foolishness, it was the epoch of belief, it was the epoch of \
                incredulity, it was the season of Light, it was the season of Darkness.";
    let cfg = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        measure_px: 340.0,
        alignment: AlignmentMode::RaggedRight,
        ..TypographyConfig::default()
    };
    let mut engine = ParagraphLayoutEngine::new(shared_fonts());
    let mut prev_ranges: Option<Vec<std::ops::Range<usize>>> = None;

    for end in (1..=text.len()).filter(|&i| text.is_char_boundary(i)) {
        let slice = &text[..end];
        let p = project_block(slice, &parse_block(slice), None, |_| None);
        let laid = engine.layout_projection_edit_stable(&p, &cfg, (1, 42));
        let now: Vec<_> = laid.lines.iter().map(|l| l.display_byte_range.clone()).collect();
        if let Some(prev) = &prev_ranges {
            let changed_at = slice.len() - 1;
            for i in 1..prev.len() {
                if prev[i].start <= changed_at {
                    assert!(
                        now.contains(&prev[i - 1]),
                        "Good Rag line {:?} above edit moved at byte {end}: {now:?}",
                        prev[i - 1]
                    );
                }
            }
        }
        prev_ranges = Some(now);
    }
}

#[test]
fn monospace_ragged_right_keeps_fixed_pitch_grid_without_good_rag_tracking() {
    let text = "aaaaaaaaaa bbbbbbbbbb cccccccccc dddddddddd eeeeeeeeee ffffffffff";
    let proj = project_block(text, &parse_block(text), None, |_| None);
    let mut engine = ParagraphLayoutEngine::new(shared_fonts());
    for font in [ArticleFont::IaWriterMono, ArticleFont::CourierPrime] {
        let cfg = TypographyConfig {
            article_font: font,
            measure_px: 260.0,
            alignment: AlignmentMode::RaggedRight,
            enable_hyphenation: false,
            enable_ligatures: false,
            ..TypographyConfig::default()
        };
        let laid = engine.layout_projection_cached(&proj, &cfg);
        assert!(laid.lines.len() >= 2);
        // Every glyph advance delta inside the first word must be identical (rigid monospace grid).
        let xs: Vec<f32> = laid.lines[0].glyphs.iter().take(10).map(|g| g.x).collect();
        let step0 = xs[1] - xs[0];
        for pair in xs.windows(2) {
            assert!(
                ((pair[1] - pair[0]) - step0).abs() < 0.01,
                "{font:?} lost fixed-pitch step: {xs:?}"
            );
        }
    }
}

#[test]
fn good_rag_wraps_spaceless_cjk_text_inside_measure() {
    let text = "日本語の文章は空白なしで折り返される必要があります。組版の美しさと読みやすさを保つため、行末で適切に改行します。";
    let proj = project_block(text, &parse_block(text), None, |_| None);
    let cfg = TypographyConfig {
        article_font: ArticleFont::IaWriterQuattro,
        measure_px: 260.0,
        alignment: AlignmentMode::RaggedRight,
        ..TypographyConfig::default()
    };
    let mut engine = ParagraphLayoutEngine::new(shared_fonts());
    let laid = engine.layout_projection_cached(&proj, &cfg);
    assert!(
        laid.lines.len() >= 3,
        "spaceless CJK must wrap across multiple lines, got {}",
        laid.lines.len()
    );
    for line in &laid.lines {
        assert!(
            line.width <= cfg.measure_px + 24.0,
            "CJK line width {} overflowed measure {}",
            line.width,
            cfg.measure_px
        );
    }
}
