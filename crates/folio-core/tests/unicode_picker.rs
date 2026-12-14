//! Level 2 stateless PBT and Level 1 BDD scenarios for Unicode and Emoji catalog search,
//! hex codepoint parsing, and 2D grid stepping.

use folio_core::{
    UNICODE_PICKER_GRID_COLS, UnicodeCategory, format_codepoint_label, parse_hex_codepoint,
    rank_unicode_entries, step_unicode_grid,
};
use proptest::prelude::*;

#[test]
fn unicode_picker_ranks_emoji_typography_math_and_hex_codepoints() {
    // Category labels stay distinct and non-empty.
    let labels: Vec<&str> = UnicodeCategory::ALL.iter().map(|c| c.label()).collect();
    assert_eq!(
        labels,
        vec!["Emoji", "Punct", "Arrows", "Math", "Greek", "Money", "Symbols"]
    );
    assert_eq!(format_codepoint_label("\u{2014}"), "U+2014");
    assert_eq!(format_codepoint_label("\u{1f525}"), "U+1F525");
    assert_eq!(format_codepoint_label(""), "");

    let fire = rank_unicode_entries("fire", None, 40);
    assert_eq!(fire.first().map(|m| m.glyph.as_str()), Some("\u{1f525}"));

    // Exact literal glyph search ranks that glyph first, and exact name ("Sun") outranks
    // earlier partial matches like "Sunrise" or "Sun with Face".
    let sun = rank_unicode_entries("Sun", None, 40);
    assert_eq!(sun.first().map(|m| m.name.as_str()), Some("Sun"));
    let arrow = rank_unicode_entries("\u{2192}", None, 40);
    assert_eq!(arrow.first().map(|m| m.glyph.as_str()), Some("\u{2192}"));
    // Searching a glyph whose name does not match the glyph string still boosts exact glyph match.
    let degree = rank_unicode_entries("\u{00b0}", None, 40);
    assert_eq!(degree.first().map(|m| m.glyph.as_str()), Some("\u{00b0}"));
    assert!(degree.len() == 1 || degree[0].score > degree[1].score);

    let em_dash = rank_unicode_entries("em dash", Some(UnicodeCategory::Typography), 40);
    assert_eq!(em_dash.first().map(|m| m.glyph.as_str()), Some("\u{2014}"));

    let integral = rank_unicode_entries("integral", Some(UnicodeCategory::Math), 40);
    assert!(integral.iter().any(|m| m.glyph == "\u{222b}"));

    // Empty query filtered by category returns only that category and honors `limit`.
    let math_only = rank_unicode_entries("", Some(UnicodeCategory::Math), 5);
    assert_eq!(math_only.len(), 5);
    assert!(math_only.iter().all(|m| m.category == UnicodeCategory::Math));
    assert!(rank_unicode_entries("", None, 0).is_empty());
}

#[test]
fn unicode_picker_parses_hex_codepoints_and_deduplicates_catalog_hits() {
    // Hex scalar parsing: prefixed, bare 4..=6 digits, and invalid rejections.
    assert_eq!(parse_hex_codepoint("U+2014"), Some('\u{2014}'));
    assert_eq!(parse_hex_codepoint("0x1f680"), Some('\u{1f680}'));
    assert_eq!(parse_hex_codepoint("2014"), Some('\u{2014}'));
    assert_eq!(parse_hex_codepoint("1f525"), Some('\u{1f525}'));
    assert_eq!(parse_hex_codepoint("20"), None);
    assert_eq!(parse_hex_codepoint("fire"), None);
    assert_eq!(parse_hex_codepoint("U+"), None);
    assert_eq!(parse_hex_codepoint("U++2014"), None);
    assert_eq!(parse_hex_codepoint("U+0002014"), None);
    assert_eq!(parse_hex_codepoint("U+1234567"), None);
    assert_eq!(parse_hex_codepoint("U+ZZZZ"), None);
    assert_eq!(parse_hex_codepoint("U+D800"), None);

    // Known codepoint lookup uses catalog name and avoids duplicating the glyph.
    let direct_dash = rank_unicode_entries("U+2014", None, 40);
    assert_eq!(direct_dash[0].glyph, "\u{2014}");
    assert_eq!(direct_dash[0].name, "Em Dash");
    assert_eq!(
        direct_dash.iter().filter(|m| m.glyph == "\u{2014}").count(),
        1,
        "exact hex match must not duplicate the matching catalog entry"
    );

    let direct_heart = rank_unicode_entries("U+2764", None, 40);
    assert_eq!(direct_heart.first().map(|m| m.glyph.as_str()), Some("\u{2764}"));
}

#[test]
fn regression_hex_parser_never_hijacks_english_words_and_bare_hex_respects_category() {
    for word in ["face", "cafe", "fade", "feed", "bead", "deaf", "dead", "FACE"] {
        assert_eq!(
            parse_hex_codepoint(word),
            None,
            "all-letter English word '{word}' must not be parsed as a bare hex codepoint"
        );
    }
    // Explicit prefixes still accept all-letter hex scalars.
    assert_eq!(parse_hex_codepoint("U+FACE"), Some('\u{FACE}'));
    assert_eq!(parse_hex_codepoint("0xCAFE"), Some('\u{CAFE}'));
    // Bare hex with at least one ASCII digit still parses.
    assert_eq!(parse_hex_codepoint("2014"), Some('\u{2014}'));
    assert_eq!(parse_hex_codepoint("1f525"), Some('\u{1f525}'));

    let face_emoji = rank_unicode_entries("face", Some(UnicodeCategory::Emoji), 40);
    assert!(!face_emoji.is_empty());
    assert!(
        face_emoji
            .iter()
            .all(|m| m.glyph != "\u{FACE}" && m.category == UnicodeCategory::Emoji),
        "typing 'face' in Emoji tab must never return U+FACE or non-Emoji items: {:?}",
        face_emoji.first()
    );

    // Bare hex respects active category filter; explicit U+ prefix overrides it.
    let bare_dash_in_emoji = rank_unicode_entries("2014", Some(UnicodeCategory::Emoji), 40);
    assert!(
        bare_dash_in_emoji.iter().all(|m| m.glyph != "\u{2014}"),
        "bare hex '2014' (Typography) must not leak into Emoji category"
    );
    let explicit_dash_in_emoji = rank_unicode_entries("U+2014", Some(UnicodeCategory::Emoji), 40);
    assert_eq!(
        explicit_dash_in_emoji.first().map(|m| m.glyph.as_str()),
        Some("\u{2014}"),
        "explicit 'U+2014' prefix must still resolve across category tabs"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn prop_unicode_fuzzy_search_and_grid_step_never_panic_and_stay_in_bounds(
        query in "[\\PC]{0,20}",
        cat_slot in 0usize..8,
        dx in -4isize..=4,
        dy in -4isize..=4,
        start_sel in 0usize..200,
    ) {
        let cat = UnicodeCategory::ALL.get(cat_slot).copied();
        let results = rank_unicode_entries(&query, cat, 128);
        prop_assert!(results.len() <= 128);
        if results.is_empty() {
            prop_assert_eq!(step_unicode_grid(start_sel, 0, UNICODE_PICKER_GRID_COLS, dx, dy), 0);
        } else {
            let clamped_start = start_sel.min(results.len() - 1);
            let next = step_unicode_grid(
                start_sel,
                results.len(),
                UNICODE_PICKER_GRID_COLS,
                dx,
                dy,
            );
            let expected = (clamped_start as isize
                + dx
                + dy * (UNICODE_PICKER_GRID_COLS as isize))
                .clamp(0, (results.len() - 1) as isize) as usize;
            prop_assert_eq!(next, expected);
        }
    }

    #[test]
    fn prop_parse_hex_codepoint_accepts_every_valid_non_control_scalar(
        cp in 0x0020u32..=0x10FFFFu32,
        use_0x in any::<bool>(),
    ) {
        let query = if use_0x {
            format!("0x{cp:04x}")
        } else {
            format!("U+{cp:04X}")
        };
        let expected = char::from_u32(cp).filter(|c| !c.is_control());
        prop_assert_eq!(parse_hex_codepoint(&query), expected);
    }
}
