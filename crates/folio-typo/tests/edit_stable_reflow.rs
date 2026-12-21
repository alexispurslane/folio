//! Level 1 scenarios and Level 2 stateless PBT for edit-stable reflow of the block under the
//! caret: while one lineage (one block) is edited, every line that ends before the first changed
//! display byte keeps its break, so words above the edit never jump between lines.

use folio_core::{DisplayProjection, parse_block, project_block};
use folio_typo::{
    AlignmentMode, BrokenLine, FontLibrary, KpItem, ParagraphLayoutEngine, PositionedParagraph,
    TypographyConfig, break_lines_knuth_plass_frozen_prefix, break_lines_knuth_plass_with_indent,
};
use proptest::prelude::*;
use std::sync::{Arc, OnceLock};

fn fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn proj(text: &str) -> DisplayProjection {
    project_block(text, &parse_block(text), None, |_| None)
}

fn cfg() -> TypographyConfig {
    TypographyConfig {
        measure_px: 360.0,
        alignment: AlignmentMode::Justified,
        ..TypographyConfig::default()
    }
}

fn stable(
    engine: &mut ParagraphLayoutEngine,
    text: &str,
    lineage: (u64, u64),
) -> Arc<PositionedParagraph> {
    engine.layout_projection_edit_stable(&proj(text), &cfg(), lineage)
}

fn pure(text: &str) -> Arc<PositionedParagraph> {
    ParagraphLayoutEngine::new(fonts())
        .layout_projection_cached(&proj(text), &cfg())
}

fn line_ranges(p: &PositionedParagraph) -> Vec<std::ops::Range<usize>> {
    p.lines.iter().map(|l| l.display_byte_range.clone()).collect()
}

/// Lines of `before` that start at byte 1 or later and at or before `changed_at`, each paired
/// with the line that precedes it. These preceding lines lie wholly before the first change.
fn lines_wholly_before(
    before: &PositionedParagraph,
    changed_at: usize,
) -> Vec<std::ops::Range<usize>> {
    let ranges = line_ranges(before);
    (1..ranges.len())
        .take_while(|&i| ranges[i].start <= changed_at)
        .map(|i| ranges[i - 1].clone())
        .collect()
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count()
}

const PARAGRAPH: &str = "It was the best of times, it was the worst of times, it was the age of \
wisdom, it was the age of foolishness, it was the epoch of belief, it was the epoch of \
incredulity, it was the season of Light, it was the season of Darkness, it was the spring of \
hope, it was the winter of despair, we had everything before us, we had nothing before us.";

#[test]
fn typing_a_paragraph_at_its_end_never_moves_a_line_above_the_caret_line() {
    // Given an engine that lays out the block under the caret as one lineage
    let mut engine = ParagraphLayoutEngine::new(fonts());
    let mut prev: Option<(String, Arc<PositionedParagraph>)> = None;

    // When the paragraph is typed one character at a time
    for end in (1..=PARAGRAPH.len()).filter(|&i| PARAGRAPH.is_char_boundary(i)) {
        let text = &PARAGRAPH[..end];
        let laid = stable(&mut engine, text, (1, 7));
        // Then every line that ended before the edit keeps its exact byte range
        if let Some((prev_text, prev_laid)) = &prev {
            let changed_at = common_prefix_len(prev_text, text);
            let now = line_ranges(&laid);
            for kept in lines_wholly_before(prev_laid, changed_at) {
                assert!(
                    now.contains(&kept),
                    "line {kept:?} above the caret moved after typing to byte {end}: {now:?}"
                );
            }
        }
        prev = Some((text.to_owned(), laid));
    }
}

#[test]
fn leaving_the_block_settles_it_back_to_the_globally_optimal_breaks() {
    // Given a paragraph typed under edit-stable reflow
    let mut engine = ParagraphLayoutEngine::new(fonts());
    for end in (1..=PARAGRAPH.len()).filter(|&i| PARAGRAPH.is_char_boundary(i)) {
        let _ = stable(&mut engine, &PARAGRAPH[..end], (1, 1));
    }
    // When another block in the same document becomes the edited lineage and the paragraph is laid out again
    let _ = stable(&mut engine, "Another block.", (1, 2));
    let settled = stable(&mut engine, PARAGRAPH, (1, 1));
    // Then it matches a fresh, history-free layout
    assert_eq!(line_ranges(&settled), line_ranges(&pure(PARAGRAPH)));
}

#[test]
fn rendering_another_document_in_split_view_does_not_clobber_frozen_lines() {
    // Given document 1 being typed under edit-stable reflow
    let mut engine = ParagraphLayoutEngine::new(fonts());
    let mut prev: Option<(String, Arc<PositionedParagraph>)> = None;

    // When document 2 (with the same block_id 1) is laid out between every keystroke
    for end in (1..=PARAGRAPH.len()).filter(|&i| PARAGRAPH.is_char_boundary(i)) {
        let text = &PARAGRAPH[..end];
        let laid = stable(&mut engine, text, (1, 1));
        let _ = stable(&mut engine, "Second pane paragraph with its own text.", (2, 1));
        // Then document 1 still keeps every line above the caret frozen
        if let Some((prev_text, prev_laid)) = &prev {
            let changed_at = common_prefix_len(prev_text, text);
            let now = line_ranges(&laid);
            for kept in lines_wholly_before(prev_laid, changed_at) {
                assert!(
                    now.contains(&kept),
                    "split-pane layout of another document broke frozen line {kept:?} at byte {end}"
                );
            }
        }
        prev = Some((text.to_owned(), laid));
    }
}

#[test]
fn laying_out_the_same_projection_twice_is_idempotent() {
    let mut engine = ParagraphLayoutEngine::new(fonts());
    let first = stable(&mut engine, &PARAGRAPH[..200], (1, 3));
    let again = stable(&mut engine, &PARAGRAPH[..200], (1, 3));
    assert_eq!(line_ranges(&first), line_ranges(&again));
    // A fresh lineage starts from the history-free layout.
    assert_eq!(line_ranges(&first), line_ranges(&pure(&PARAGRAPH[..200])));
}

#[test]
fn changing_measure_resets_frozen_breaks_to_history_free_layout() {
    // Given a paragraph typed under edit-stable reflow at 360 px
    let mut engine = ParagraphLayoutEngine::new(fonts());
    for end in (1..=PARAGRAPH.len()).filter(|&i| PARAGRAPH.is_char_boundary(i)) {
        let _ = stable(&mut engine, &PARAGRAPH[..end], (1, 5));
    }
    // When the column measure changes for the same block (for example a window resize)
    let wide = TypographyConfig {
        measure_px: 520.0,
        alignment: AlignmentMode::Justified,
        ..TypographyConfig::default()
    };
    let resized = engine.layout_projection_edit_stable(&proj(PARAGRAPH), &wide, (1, 5));
    let fresh = ParagraphLayoutEngine::new(fonts()).layout_projection_cached(&proj(PARAGRAPH), &wide);
    // Then the block reflows cleanly to the fresh layout at the new width
    assert_eq!(line_ranges(&resized), line_ranges(&fresh));
}

#[test]
fn changing_inline_style_keeps_lines_above_the_change_frozen_and_restyles_from_there() {
    // Given a paragraph with a plain word mid-paragraph
    let plain = PARAGRAPH;
    let bolded = PARAGRAPH.replacen("incredulity", "**incredulity**", 1);
    let p_plain = proj(plain);
    let p_bolded = proj(&bolded);
    assert_eq!(p_plain.display_text, p_bolded.display_text);

    let mut engine = ParagraphLayoutEngine::new(fonts());
    let laid_plain = engine.layout_projection_edit_stable(&p_plain, &cfg(), (1, 9));
    // When that word becomes bold (same display text, different styled runs)
    let laid_bold = engine.layout_projection_edit_stable(&p_bolded, &cfg(), (1, 9));

    // Then the bold glyph run is actually re-laid out (not served from an exact-text fast path)
    let bold_offset = p_plain.display_text.find("incredulity").expect("word");
    let has_bold_glyph = laid_bold
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .any(|g| g.style.is_bold());
    assert!(has_bold_glyph, "styled run change must re-shape the paragraph");
    // And every line wholly above the bolded word keeps its exact byte range
    let now = line_ranges(&laid_bold);
    for kept in lines_wholly_before(&laid_plain, bold_offset) {
        assert!(now.contains(&kept), "line {kept:?} above styled word moved: {now:?}");
    }
}

#[test]
fn typing_after_a_hard_line_break_keeps_lines_before_the_edit_frozen() {
    // Given a paragraph with two hard lines separated by '\n'
    let first_hard = &PARAGRAPH[..140];
    let second_hard = &PARAGRAPH[141..];
    let mut engine = ParagraphLayoutEngine::new(fonts());
    let mut prev: Option<(String, Arc<PositionedParagraph>)> = None;

    // When the user types the second hard line character by character
    for end in (1..=second_hard.len()).filter(|&i| second_hard.is_char_boundary(i)) {
        let text = format!("{first_hard}\n{}", &second_hard[..end]);
        let laid = stable(&mut engine, &text, (1, 13));
        if let Some((prev_text, prev_laid)) = &prev {
            let changed_at = common_prefix_len(prev_text, &text);
            let now = line_ranges(&laid);
            for kept in lines_wholly_before(prev_laid, changed_at) {
                assert!(now.contains(&kept), "line {kept:?} moved after hard newline: {now:?}");
            }
        }
        prev = Some((text, laid));
    }
}

const WORDS: &[&str] = &[
    "a", "of", "the", "and", "quiet", "river", "between", "mountains", "unexpectedly",
    "incomprehensibilities", "light", "it", "was", "season", "despair,", "hope.",
];

fn arb_words() -> impl Strategy<Value = Vec<&'static str>> {
    prop::collection::vec(prop::sample::select(WORDS), 12..70)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// Inserting or deleting one word keeps every line that ended before the edit.
    #[test]
    fn prop_one_word_edit_keeps_every_line_wholly_before_it(
        words in arb_words(),
        edit_at in 0usize..70,
        insert in prop::option::of(prop::sample::select(WORDS)),
    ) {
        let before = words.join(" ");
        let mut edited = words.clone();
        let k = edit_at % edited.len();
        match insert {
            Some(w) => edited.insert(k, w),
            None => {
                edited.remove(k);
            }
        }
        prop_assume!(!edited.is_empty());
        let after = edited.join(" ");

        let mut engine = ParagraphLayoutEngine::new(fonts());
        let laid_before = stable(&mut engine, &before, (1, 11));
        let laid_after = stable(&mut engine, &after, (1, 11));
        let now = line_ranges(&laid_after);
        for kept in lines_wholly_before(&laid_before, common_prefix_len(&before, &after)) {
            prop_assert!(now.contains(&kept), "line {:?} moved: {:?}", kept, now);
        }
        // Every byte of the new text still sits on exactly one line, in order.
        prop_assert_eq!(now.first().map(|r| r.start), Some(0));
        for pair in now.windows(2) {
            prop_assert!(pair[0].end <= pair[1].start);
        }
    }
}

fn arb_items() -> impl Strategy<Value = Vec<KpItem<()>>> {
    prop::collection::vec(8.0f32..90.0, 10..60).prop_map(|widths| {
        let mut items = Vec::new();
        for (i, w) in widths.iter().enumerate() {
            if i > 0 {
                items.push(KpItem::Glue {
                    width: 6.0,
                    stretch: 4.0,
                    shrink: 2.0,
                });
            }
            items.push(KpItem::Box {
                width: *w,
                left_protrusion: 0.0,
                right_protrusion: 0.0,
                payload: (),
            });
        }
        items
    })
}

fn ranges_of(lines: &[BrokenLine]) -> Vec<std::ops::Range<usize>> {
    lines.iter().map(|l| l.item_range.clone()).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Forcing a prefix of the optimal breaks reproduces the optimal solution (Bellman).
    #[test]
    fn prop_forcing_an_optimal_prefix_reproduces_the_optimum(
        items in arb_items(),
        keep in 0usize..8,
        ragged in any::<bool>(),
    ) {
        let align = if ragged { AlignmentMode::RaggedRight } else { AlignmentMode::Justified };
        let free = break_lines_knuth_plass_with_indent(&items, 300.0, 0.0, align);
        let forced: Vec<usize> = free
            .iter()
            .take(keep.min(free.len().saturating_sub(1)))
            .map(|l| l.item_range.end)
            .collect();
        let pinned = break_lines_knuth_plass_frozen_prefix(&items, 300.0, 0.0, align, &forced);
        prop_assert_eq!(ranges_of(&pinned), ranges_of(&free));
    }

    /// Arbitrary forced glue breaks are honored exactly, and the rest of the paragraph is still
    /// broken into ordered lines covering every box.
    #[test]
    fn prop_arbitrary_forced_breaks_are_honored(
        items in arb_items(),
        picks in prop::collection::vec(any::<bool>(), 60),
    ) {
        let glue: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| matches!(it, KpItem::Glue { .. }))
            .map(|(i, _)| i)
            .collect();
        let forced: Vec<usize> = glue
            .iter()
            .zip(picks.iter())
            .filter(|(_, p)| **p)
            .map(|(g, _)| *g)
            .collect();
        let lines =
            break_lines_knuth_plass_frozen_prefix(&items, 300.0, 0.0, AlignmentMode::Justified, &forced);
        for (line, end) in lines.iter().zip(forced.iter()) {
            prop_assert_eq!(line.item_range.end, *end);
        }
        prop_assert!(lines.len() > forced.len());
        let boxes_covered: usize = lines
            .iter()
            .map(|l| items[l.item_range.clone()].iter().filter(|i| matches!(i, KpItem::Box { .. })).count())
            .sum();
        let boxes = items.iter().filter(|i| matches!(i, KpItem::Box { .. })).count();
        prop_assert_eq!(boxes_covered, boxes);
    }
}
