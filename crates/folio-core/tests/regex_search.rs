use folio_core::{
    BlockData, BlockKindMask, CalloutKind, CompiledSearchPattern, DocPos, DocumentBuffer,
    ScriptElementKind, SearchIgnoreSet, SearchQuery, adapt_replacement_case,
    find_document_matches, regex_pattern_has_uppercase_literal, replace_all_search_matches,
    replace_search_match,
};

#[test]
fn smart_case_treats_lowercase_patterns_and_regex_escapes_as_case_insensitive() {
    let lower = SearchQuery {
        pattern: "heidegger".into(),
        replacement: String::new(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    assert!(lower.is_case_insensitive());

    // Shorthand regex escapes, anchors, Unicode properties, and `(?P<name>...)` must NOT trip
    // smart-case into case-sensitive mode.
    for pat in [
        r"\b\w+\b",
        r"\D+",
        r"\S+",
        r"\W+",
        r"\Afoo\Z",
        r"\Bbar\B",
        r"(?P<word>[a-z]+)",
        r"\p{Letter}+",
        r"\P{ASCII}+",
        r"\x0Afoo",
        r"\u0041foo",
        r"\u{004A}foo",
    ] {
        assert!(
            !regex_pattern_has_uppercase_literal(pat),
            "pattern `{pat}` must stay case-insensitive under smart case"
        );
    }

    // Deliberate uppercase literals, uppercase character ranges, and quoted `\Q...\E` blocks trip
    // smart-case into case-sensitive mode.
    for pat in ["Heidegger", "[A-Z]+", r"\QFoo\E", r"foo\s+Bar", "Übung"] {
        assert!(
            regex_pattern_has_uppercase_literal(pat),
            "pattern `{pat}` must trigger case-sensitive smart case"
        );
    }

    // Explicit `exact_case: true` forces case-sensitive matching even for all-lowercase patterns.
    let exact = SearchQuery {
        pattern: "heidegger".into(),
        replacement: String::new(),
        regex_mode: true,
        exact_case: true,
        block_kind_mask: BlockKindMask::ALL,
    };
    assert!(!exact.is_case_insensitive());

    // Literal mode checks plain uppercase characters directly (so `\D` HAS an uppercase `D`).
    let lit_upper = SearchQuery {
        pattern: r"\D".into(),
        replacement: String::new(),
        regex_mode: false,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    assert!(!lit_upper.is_case_insensitive());
}

#[test]
fn case_preserving_replacement_adapts_lower_capitalized_title_and_all_caps_like_emacs() {
    assert_eq!(adapt_replacement_case("cat", "dog", "dog", true), "dog");
    assert_eq!(adapt_replacement_case("Cat", "dog", "dog", true), "Dog");
    assert_eq!(adapt_replacement_case("CAT", "dog", "dog", true), "DOG");
    // Single-letter uppercase ("A") behaves as capitalized ("The"), not ALL CAPS ("THE").
    assert_eq!(adapt_replacement_case("A", "the", "the", true), "The");
    // Multi-word Title Case adapts every word; sentence-case adapts only the first word.
    assert_eq!(
        adapt_replacement_case("Hello World", "foo bar", "foo bar", true),
        "Foo Bar"
    );
    assert_eq!(
        adapt_replacement_case("Hello world", "foo bar", "foo bar", true),
        "Foo bar"
    );
    assert_eq!(
        adapt_replacement_case("HELLO WORLD", "foo bar", "foo bar", true),
        "FOO BAR"
    );
    // Explicit uppercase in replacement template preserves user's exact casing.
    assert_eq!(adapt_replacement_case("cat", "Dog", "Dog", true), "Dog");
    assert_eq!(
        adapt_replacement_case("CAT", "iPhone", "iPhone", true),
        "iPhone"
    );
    // Case-sensitive search never alters replacement casing.
    assert_eq!(adapt_replacement_case("CAT", "dog", "dog", false), "dog");
    // Capture-group template with lowercase literal adapts cleanly on ALL CAPS match.
    assert_eq!(
        adapt_replacement_case("FOO-123", "bar-$1", "bar-123", true),
        "BAR-123"
    );
    // Uppercase inside `${NAME}` placeholder name does not count as explicit literal uppercase.
    assert_eq!(
        adapt_replacement_case("CAT", "${KIND}-pet", "cat-pet", true),
        "CAT-PET"
    );
}

#[test]
fn regex_search_finds_matches_with_capture_groups_smart_case_and_literal_mode() {
    let doc = DocumentBuffer::from_markdown(
        "# Being and Time\n\n\
         Cat sat by the cat. CAT watched closely.\n\n\
         See section 12-alpha and 34-BETA.",
    );
    let ignores = SearchIgnoreSet::default();

    // Smart-case lowercase query matches Cat, cat, and CAT, adapting replacement case per match.
    let q_smart = SearchQuery {
        pattern: r"\bcat\b".into(),
        replacement: "hound".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let matches = find_document_matches(&doc, &q_smart, &ignores).expect("valid regex");
    assert_eq!(matches.len(), 3);
    assert_eq!(matches[0].matched_text, "Cat");
    assert_eq!(matches[0].expanded_replacement, "Hound");
    assert_eq!(matches[1].matched_text, "cat");
    assert_eq!(matches[1].expanded_replacement, "hound");
    assert_eq!(matches[2].matched_text, "CAT");
    assert_eq!(matches[2].expanded_replacement, "HOUND");

    // Adding an uppercase letter flips smart-case to case-sensitive ("Cat" only).
    let q_upper = SearchQuery {
        pattern: r"\bCat\b".into(),
        replacement: "hound".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let upper_matches = find_document_matches(&doc, &q_upper, &ignores).expect("valid regex");
    assert_eq!(upper_matches.len(), 1);
    assert_eq!(upper_matches[0].matched_text, "Cat");
    assert_eq!(upper_matches[0].expanded_replacement, "hound");

    // Capture groups (numbered and named) expand cleanly into `expanded_replacement`.
    let q_cap = SearchQuery {
        pattern: r"(?P<num>\d+)-([a-z]+)".into(),
        replacement: "$2(#${num})".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let cap_matches = find_document_matches(&doc, &q_cap, &ignores).expect("valid regex");
    assert_eq!(cap_matches.len(), 2);
    assert_eq!(cap_matches[0].matched_text, "12-alpha");
    assert_eq!(cap_matches[0].expanded_replacement, "alpha(#12)");
    assert_eq!(cap_matches[1].matched_text, "34-BETA");
    assert_eq!(cap_matches[1].expanded_replacement, "BETA(#34)");

    // Literal mode treats regex metacharacters (`$1`, `.`, `(`) as literal characters.
    let lit_doc = DocumentBuffer::from_markdown("Cost is a.b and $1.");
    let q_lit = SearchQuery {
        pattern: "a.b".into(),
        replacement: "$1-ok".into(),
        regex_mode: false,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let lit_matches = find_document_matches(&lit_doc, &q_lit, &ignores).expect("literal search");
    assert_eq!(lit_matches.len(), 1);
    assert_eq!(lit_matches[0].matched_text, "a.b");
    assert_eq!(lit_matches[0].expanded_replacement, "$1-ok");

    // Invalid regex returns a readable Err instead of panicking.
    let q_bad = SearchQuery {
        pattern: "[unclosed".into(),
        replacement: String::new(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    assert!(find_document_matches(&doc, &q_bad, &ignores).is_err());
}

#[test]
fn ignore_excludes_match_across_replacements_and_re_searches_until_cleared() {
    let mut doc = DocumentBuffer::from_markdown("cat and cat and cat\n\nAnother cat here.");
    let mut ignores = SearchIgnoreSet::default();
    let q = SearchQuery {
        pattern: "cat".into(),
        replacement: "elephant".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };

    let initial = find_document_matches(&doc, &q, &ignores).expect("initial search");
    assert_eq!(initial.len(), 4);

    // Ignore the 2nd "cat" in block 0 (`8..11`).
    let second = &initial[1];
    ignores.ignore(
        q.key(),
        second.block_id,
        second.raw_range.clone(),
        second.matched_text.clone(),
    );
    assert_eq!(ignores.count_for(&q.key()), 1);

    // Switching to another query and coming back still ignores that exact instance.
    let other_q = SearchQuery {
        pattern: "another".into(),
        replacement: String::new(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    assert_eq!(
        find_document_matches(&doc, &other_q, &ignores)
            .expect("other search")
            .len(),
        1
    );
    let after_ignore = find_document_matches(&doc, &q, &ignores).expect("re-search");
    assert_eq!(after_ignore.len(), 3);

    // Replace the 1st "cat" (bytes 0..3) with a longer custom override ("hippopotamus").
    // The ignored 2nd "cat" must shift right and STAY ignored!
    replace_search_match(
        &mut doc,
        &after_ignore[0],
        "hippopotamus",
        &mut ignores,
        DocPos::ZERO,
    )
    .expect("replace succeeds");
    assert_eq!(
        doc.block(0).data.editable_text(),
        "hippopotamus and cat and cat"
    );

    let after_first_replace = find_document_matches(&doc, &q, &ignores).expect("after edit");
    assert_eq!(after_first_replace.len(), 2);
    // Remaining matches in block 0 is only the 3rd "cat" (at the end), plus block 1's "cat".
    assert_eq!(after_first_replace[0].block_idx, 0);
    assert_eq!(after_first_replace[0].raw_range, 25..28);
    assert_eq!(after_first_replace[1].block_idx, 1);

    // Replace All replaces ONLY the 2 non-ignored matches, in ONE atomic undoable step!
    let (count, outcome) =
        replace_all_search_matches(&mut doc, &after_first_replace, &mut ignores, DocPos::ZERO);
    assert_eq!(count, 2);
    assert!(outcome.is_some());
    assert_eq!(
        doc.block(0).data.editable_text(),
        "hippopotamus and cat and elephant"
    );
    assert_eq!(doc.block(1).data.editable_text(), "Another elephant here.");
    doc.check_invariants();

    // Single undo restores BOTH matches from Replace All at once!
    doc.undo().expect("single undo restores Replace All");
    assert_eq!(
        doc.block(0).data.editable_text(),
        "hippopotamus and cat and cat"
    );
    assert_eq!(doc.block(1).data.editable_text(), "Another cat here.");
    doc.check_invariants();

    // Clearing ignores for this query restores the ignored 2nd "cat" as a match again.
    ignores.clear_for(&q.key());
    assert_eq!(ignores.count_for(&q.key()), 0);
    let after_clear = find_document_matches(&doc, &q, &ignores).expect("after clear");
    assert_eq!(after_clear.len(), 3);
}

#[test]
fn search_escapes_and_case_adaptation_cover_named_groups_quotes_and_escaped_dollars() {
    for pat in [
        r"(?<WORD>[a-z]+)",
        r"(?P<WORD>[a-z]+)",
        r"\x{0A}foo",
        r"\U00000041foo",
        r"\U{004A}foo",
        r"\Qlower\E\D+",
        r"(?:abc)",
    ] {
        assert!(
            !regex_pattern_has_uppercase_literal(pat),
            "pattern `{pat}` must remain case-insensitive"
        );
    }
    assert!(
        regex_pattern_has_uppercase_literal(r"\Q\D\E"),
        "\\D inside \\Q...\\E is a literal uppercase D, not an escape class"
    );
    assert_eq!(adapt_replacement_case("CAT", "$$Foo", "$Foo", true), "$Foo");
    assert_eq!(
        adapt_replacement_case("CAT", "$$bar", "$bar", true),
        "$BAR",
        "escaped $$ followed by lowercase literal still adapts case"
    );
    assert_eq!(
        adapt_replacement_case("CAT", "$_FOO-bar", "baz-bar", true),
        "BAZ-BAR",
        "capture group name starting with underscore is not an uppercase literal"
    );
    assert_eq!(
        adapt_replacement_case("CAT", "$foo_BAR-baz", "x-baz", true),
        "X-BAZ"
    );
    assert_eq!(
        adapt_replacement_case("123", "abc", "abc", true),
        "abc",
        "uncased matched text keeps replacement untouched"
    );
    assert_eq!(
        adapt_replacement_case("Cat", "123 dog", "123 dog", true),
        "123 Dog"
    );
    assert_eq!(
        adapt_replacement_case("hELLO", "dog", "dog", true),
        "dog",
        "mixed-case match starting lowercase leaves replacement unchanged"
    );
}

#[test]
fn search_handles_non_prose_blocks_duplicate_ignores_multiline_and_stale_matches() {
    // Empty query produces zero matches without error.
    let mut doc = DocumentBuffer::from_markdown("Alpha beta\n\n---\n\nGamma delta");
    let mut ignores = SearchIgnoreSet::default();
    let empty_q = SearchQuery {
        pattern: String::new(),
        replacement: "x".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    assert!(
        find_document_matches(&doc, &empty_q, &ignores)
            .expect("empty query ok")
            .is_empty()
    );

    // Ignoring two distinct occurrences of the SAME word in the SAME block keeps both entries,
    // while re-ignoring an identical span deduplicates.
    let same_word_doc = DocumentBuffer::from_markdown("cat cat");
    let cat_q = SearchQuery {
        pattern: "cat".into(),
        replacement: "dog".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let cat_hits = find_document_matches(&same_word_doc, &cat_q, &ignores).expect("cat hits");
    assert_eq!(cat_hits.len(), 2);
    ignores.ignore(
        cat_q.key(),
        cat_hits[0].block_id,
        cat_hits[0].raw_range.clone(),
        cat_hits[0].matched_text.clone(),
    );
    ignores.ignore(
        cat_q.key(),
        cat_hits[1].block_id,
        cat_hits[1].raw_range.clone(),
        cat_hits[1].matched_text.clone(),
    );
    assert_eq!(
        ignores.count_for(&cat_q.key()),
        2,
        "two different ranges of the same word in one block must both be recorded"
    );
    ignores.clear_all();

    // Duplicate ignore calls do not double-count; overlapping edits drop ignored spans while
    // keeping spans strictly before the edit and leaving spans in other blocks untouched.
    let q = SearchQuery {
        pattern: "alpha|beta|gamma".into(),
        replacement: "one\ntwo".into(),
        regex_mode: true,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let found = find_document_matches(&doc, &q, &ignores).expect("matches");
    assert_eq!(found.len(), 3, "divider block skipped cleanly");
    ignores.ignore(
        q.key(),
        found[0].block_id,
        found[0].raw_range.clone(),
        found[0].matched_text.clone(),
    );
    ignores.ignore(
        q.key(),
        found[0].block_id,
        found[0].raw_range.clone(),
        found[0].matched_text.clone(),
    );
    ignores.ignore(
        q.key(),
        found[1].block_id,
        found[1].raw_range.clone(),
        found[1].matched_text.clone(),
    );
    assert_eq!(ignores.count_for(&q.key()), 2);
    // Editing overlapping `beta` drops `beta` ignore while keeping earlier `Alpha` ignore.
    ignores.adjust_for_block_edit(found[1].block_id, 6..10, 4);
    assert_eq!(ignores.count_for(&q.key()), 1);
    assert!(ignores.is_ignored(
        &q.key(),
        found[0].block_id,
        &found[0].raw_range,
        &found[0].matched_text
    ));
    ignores.clear_all();
    assert_eq!(ignores.count_for(&q.key()), 0);

    // Replacing a match that ends at the exact last byte of a block succeeds cleanly.
    replace_search_match(&mut doc, &found[1], "omega", &mut ignores, DocPos::ZERO)
        .expect("end-of-block match must replace cleanly");
    assert_eq!(doc.block(0).data.editable_text(), "Alpha omega");

    // Stale/out-of-bounds matches (wrong block_id, block_idx == len, range past end) are rejected.
    let mut wrong_id = found[0].clone();
    wrong_id.block_id = u64::MAX;
    assert!(replace_search_match(&mut doc, &wrong_id, "x", &mut ignores, DocPos::ZERO).is_none());
    let mut oob_block = found[0].clone();
    oob_block.block_idx = doc.block_count();
    assert!(replace_search_match(&mut doc, &oob_block, "x", &mut ignores, DocPos::ZERO).is_none());
    let mut oob_range = found[0].clone();
    oob_range.raw_range = 0..999;
    assert!(replace_search_match(&mut doc, &oob_range, "x", &mut ignores, DocPos::ZERO).is_none());
    assert_eq!(
        replace_all_search_matches(
            &mut doc,
            &[wrong_id, oob_block, oob_range],
            &mut ignores,
            DocPos::ZERO
        )
        .0,
        0
    );
    assert_eq!(
        replace_all_search_matches(&mut doc, &[], &mut ignores, DocPos::ZERO).0,
        0
    );

    // Multi-line replacement inside prose blocks splits blocks cleanly while preserving invariants.
    let (replaced, outcome) =
        replace_all_search_matches(&mut doc, &[found[2].clone()], &mut ignores, DocPos::ZERO);
    assert_eq!(replaced, 1);
    assert!(outcome.is_some());
    doc.check_invariants();
    assert!(doc.block_count() >= 4);
}

#[test]
fn non_contiguous_delete_and_convert_preserve_untouched_middle_block_ignores() {
    use folio_core::{BlockData, BlockType};

    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Alpha one"),
        BlockData::text("Keep target here"),
        BlockData::text("Omega two"),
    ]);
    let _ = doc.take_pending_content_changes();
    let q = SearchQuery {
        pattern: "target".into(),
        replacement: String::new(),
        regex_mode: false,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let mut ignores = SearchIgnoreSet::default();
    let found = find_document_matches(&doc, &q, &ignores).expect("valid query");
    assert_eq!(found.len(), 1);
    ignores.ignore(
        q.key(),
        found[0].block_id,
        found[0].raw_range.clone(),
        found[0].matched_text.clone(),
    );
    assert_eq!(ignores.count_for(&q.key()), 1);

    // Non-contiguous convert of blocks 0 and 2 leaves block 1 untouched; its ignore must survive.
    doc.convert_blocks_type(&[0, 2], BlockType::Quote, DocPos::ZERO);
    let conv_changes = doc.take_pending_content_changes();
    ignores.apply_content_changes(&conv_changes);
    assert_eq!(
        ignores.count_for(&q.key()),
        1,
        "converting non-contiguous blocks [0, 2] must not drop ignores on untouched block 1"
    );

    // Non-contiguous delete of blocks 0 and 2 leaves block 1 untouched; its ignore must survive.
    doc.delete_blocks(&[0, 2], DocPos::ZERO);
    let del_changes = doc.take_pending_content_changes();
    ignores.apply_content_changes(&del_changes);
    assert_eq!(
        ignores.count_for(&q.key()),
        1,
        "deleting non-contiguous blocks [0, 2] must not drop ignores on untouched block 1"
    );
}

#[test]
fn block_kind_mask_filters_prose_and_screenplay_blocks_in_o1() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("echo in text"),
        BlockData::heading(1, "echo in heading"),
        BlockData::quote("echo in quote"),
        BlockData::callout(CalloutKind::Note, "echo in callout"),
        BlockData::code("rust", "let echo = 1;"),
        BlockData::latex("echo + 1"),
        BlockData::bullet_item("echo in bullet"),
        BlockData::numbered_item("echo in numbered"),
        BlockData::Table {
            headers: vec!["echo".into()],
            rows: vec![vec!["cell".into()]],
            raw_edit: None,
        },
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ECHO HALL - DAY"),
        BlockData::script(ScriptElementKind::Action, "An echo fills the room."),
        BlockData::script(ScriptElementKind::Character, "ECHO"),
        BlockData::script(ScriptElementKind::Parenthetical, "(with echo)"),
        BlockData::script(ScriptElementKind::Dialogue, "Did you hear that echo?"),
        BlockData::script(ScriptElementKind::Transition, "ECHO CUT TO:"),
        BlockData::script(ScriptElementKind::Shot, "CLOSE ON ECHO DEVICE"),
    ]);
    let ignores = SearchIgnoreSet::default();

    let run_mask = |mask: BlockKindMask| -> Vec<usize> {
        let q = SearchQuery {
            pattern: "echo".into(),
            replacement: String::new(),
            regex_mode: false,
            exact_case: false,
            block_kind_mask: mask,
        };
        let doc_hits: Vec<usize> = find_document_matches(&doc, &q, &ignores)
            .expect("valid query")
            .into_iter()
            .map(|m| m.block_idx)
            .collect();
        let compiled = CompiledSearchPattern::compile(&q)
            .expect("compile")
            .expect("non-empty");
        let span_hits: Vec<usize> = (0..doc.block_count())
            .filter(|&i| !compiled.find_block_spans(doc.block(i), &ignores).is_empty())
            .collect();
        assert_eq!(
            doc_hits, span_hits,
            "CompiledSearchPattern::find_block_spans must match find_document_matches for {mask:?}"
        );
        doc_hits
    };

    let cases: &[(BlockKindMask, &[usize])] = &[
        (BlockKindMask::TEXT, &[0]),
        (BlockKindMask::HEADINGS, &[1]),
        (BlockKindMask::QUOTES, &[2, 3]),
        (BlockKindMask::CODE, &[4, 5]),
        (BlockKindMask::LISTS, &[6, 7]),
        (BlockKindMask::TABLES, &[8]),
        (BlockKindMask::SCENE_HEADINGS, &[9]),
        (BlockKindMask::ACTION, &[10]),
        (BlockKindMask::CHARACTERS, &[11]),
        (BlockKindMask::PARENTHETICALS, &[12]),
        (BlockKindMask::DIALOGUE, &[13]),
        (BlockKindMask::TRANSITIONS, &[14]),
        (BlockKindMask::SHOTS, &[15]),
        (BlockKindMask::ALL_PROSE, &[0, 1, 2, 3, 4, 5, 6, 7, 8]),
        (BlockKindMask::ALL_SCRIPT, &[9, 10, 11, 12, 13, 14, 15]),
        (BlockKindMask::ACTION | BlockKindMask::DIALOGUE, &[10, 13]),
        (
            BlockKindMask::ALL,
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        ),
        (BlockKindMask::from_bits_truncate(0), &[]),
    ];
    for &(mask, expected) in cases {
        assert_eq!(run_mask(mask), expected, "mask mismatch for {mask:?}");
    }
}

#[test]
fn block_kind_mask_bit_helpers_and_query_key_identity() {
    assert!(BlockKindMask::ALL.is_all());
    assert!(BlockKindMask::ALL.includes_comments());
    assert!(BlockKindMask::COMMENTS.includes_comments());
    assert!(!BlockKindMask::ALL_SCRIPT.includes_comments());
    assert!(!BlockKindMask::DIALOGUE.is_all());
    assert_eq!(
        BlockKindMask::from_bits_truncate(u32::MAX),
        BlockKindMask::ALL
    );
    assert_eq!(
        BlockKindMask::from_bits_truncate(BlockKindMask::DIALOGUE.bits()),
        BlockKindMask::DIALOGUE
    );

    let q_all = SearchQuery {
        pattern: "echo".into(),
        replacement: String::new(),
        regex_mode: false,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let q_dlg = SearchQuery {
        block_kind_mask: BlockKindMask::DIALOGUE,
        ..q_all.clone()
    };
    assert_ne!(q_all.key(), q_dlg.key());
}

#[test]
fn search_replace_and_replace_all_never_mutate_managed_bibliography_heading() {
    use folio_core::{BibliographyEntrySpec, reconcile_bibliography};

    let mut doc = DocumentBuffer::from_markdown("See [@key1] for the report.");
    let specs = vec![BibliographyEntrySpec {
        cite_key: "key1".into(),
        formatted_markdown: "Author. *Report*. 2026.".into(),
    }];
    let _ = reconcile_bibliography(&mut doc, "Works Cited", &specs);
    assert_eq!(doc.block_text(1), "Works Cited");

    let q = SearchQuery {
        pattern: "r".into(),
        replacement: String::new(),
        regex_mode: false,
        exact_case: false,
        block_kind_mask: BlockKindMask::ALL,
    };
    let mut ignores = SearchIgnoreSet::default();
    let matches = find_document_matches(&doc, &q, &ignores).expect("find matches");
    let heading_match = matches
        .iter()
        .find(|m| m.block_idx == 1)
        .expect("read-only search still locates Works Cited heading");

    // Single replace must refuse to mutate the derived managed bibliography heading.
    assert!(
        replace_search_match(&mut doc, heading_match, "", &mut ignores, DocPos::ZERO).is_none(),
        "replace_search_match must never mutate managed bibliography heading"
    );
    assert_eq!(doc.block_text(1), "Works Cited");

    // Replace All must mutate user prose while leaving the managed Works Cited heading intact.
    let (_count, _) = replace_all_search_matches(&mut doc, &matches, &mut ignores, DocPos::ZERO);
    assert_eq!(doc.block_text(0), "See [@key1] fo the epot.");
    assert_eq!(
        doc.block_text(1),
        "Works Cited",
        "replace_all_search_matches must preserve managed bibliography heading"
    );
}
