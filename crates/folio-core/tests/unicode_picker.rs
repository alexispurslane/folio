//! Level 2 stateless PBT and Level 1 BDD scenarios for Unicode and Emoji catalog search,
//! hex codepoint parsing, and 2D grid stepping.

use folio_core::{
    UNICODE_PICKER_GRID_COLS, UnicodeCategory, parse_hex_codepoint, rank_unicode_entries,
    step_unicode_grid,
};
use proptest::prelude::*;

#[test]
fn unicode_picker_ranks_emoji_typography_math_and_hex_codepoints() {
    let fire = rank_unicode_entries("fire", None, 40);
    assert!(fire.iter().any(|m| m.glyph == "\u{1f525}"));

    let em_dash = rank_unicode_entries("em dash", Some(UnicodeCategory::Typography), 40);
    assert!(em_dash.iter().any(|m| m.glyph == "\u{2014}"));

    let integral = rank_unicode_entries("integral", Some(UnicodeCategory::Math), 40);
    assert!(integral.iter().any(|m| m.glyph == "\u{222b}"));

    assert_eq!(parse_hex_codepoint("U+2014"), Some('\u{2014}'));
    assert_eq!(parse_hex_codepoint("0x1f680"), Some('\u{1f680}'));
    assert_eq!(parse_hex_codepoint("U+D800"), None);
    let direct = rank_unicode_entries("U+2764", None, 40);
    assert_eq!(direct.first().map(|m| m.glyph.as_str()), Some("\u{2764}"));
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
            let next = step_unicode_grid(
                start_sel.min(results.len() - 1),
                results.len(),
                UNICODE_PICKER_GRID_COLS,
                dx,
                dy,
            );
            prop_assert!(next < results.len());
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
