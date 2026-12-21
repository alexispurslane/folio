//! Level 2 properties for the `/query` slash-command trigger detector.
//!
//! Specification: a slash trigger exists only when the block text starts with `/` at byte 0 and
//! every byte between that slash and the caret is part of a valid query. A valid query holds only
//! ASCII letters, ASCII digits and single spaces, never starts with a space, never has two spaces
//! in a row, and is at most 32 bytes long. Text after the caret never changes the answer.

use folio_core::detect_active_slash_trigger;
use proptest::prelude::*;

/// Generates a valid query: zero or more words of 1..=6 alphanumerics joined by single spaces,
/// at most 32 bytes in total.
fn valid_query() -> impl Strategy<Value = String> {
    prop::collection::vec("[A-Za-z0-9]{1,6}", 0..6).prop_map(|words| {
        let mut joined = words.join(" ");
        joined.truncate(32);
        joined.trim_end().to_owned()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn text_not_starting_with_slash_never_triggers(
        text in "[^/].{0,40}",
        cursor in 0usize..60,
    ) {
        prop_assert_eq!(detect_active_slash_trigger(&text, cursor), None);
    }

    #[test]
    fn valid_query_before_caret_returns_exact_range_and_query(
        query in valid_query(),
        tail in any::<String>(),
    ) {
        let text = format!("/{query}{tail}");
        let caret = 1 + query.len();
        let found = detect_active_slash_trigger(&text, caret);
        prop_assert_eq!(found, Some((0..caret, query.as_str())));
    }

    #[test]
    fn forbidden_character_before_caret_never_triggers(
        head in valid_query(),
        bad in prop::sample::select(vec![
            '/', '\n', '\r', '\t', '-', '_', '.', ',', '[', ']', '`', '|', '#', '*', '\u{e9}', '\u{4e2d}',
        ]),
        rest in valid_query(),
    ) {
        let text = format!("/{head}{bad}{rest}");
        prop_assert_eq!(detect_active_slash_trigger(&text, text.len()), None);
    }

    #[test]
    fn leading_or_doubled_space_never_triggers(
        head in valid_query(),
        rest in valid_query(),
    ) {
        let leading = format!("/ {rest}");
        prop_assert_eq!(detect_active_slash_trigger(&leading, leading.len()), None);
        let doubled = format!("/{head}  {rest}");
        prop_assert_eq!(detect_active_slash_trigger(&doubled, doubled.len()), None);
    }

    #[test]
    fn query_longer_than_32_bytes_never_triggers(extra in 1usize..20) {
        let text = format!("/{}", "a".repeat(32 + extra));
        prop_assert_eq!(detect_active_slash_trigger(&text, text.len()), None);
    }
}

#[test]
fn caret_before_the_slash_or_past_a_broken_run_never_triggers() {
    assert_eq!(detect_active_slash_trigger("/head", 0), None);
    assert_eq!(detect_active_slash_trigger("and/or", 4), None);
    assert_eq!(detect_active_slash_trigger("//", 2), None);
    assert_eq!(detect_active_slash_trigger("/he!llo", 7), None);
    assert_eq!(
        detect_active_slash_trigger("/he!llo", 3),
        Some((0..3, "he"))
    );
}

#[test]
fn query_of_exactly_32_bytes_triggers() {
    let text = format!("/{}", "a".repeat(32));
    assert_eq!(
        detect_active_slash_trigger(&text, text.len()),
        Some((0..33, "a".repeat(32).as_str()))
    );
}
