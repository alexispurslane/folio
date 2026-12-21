//! Level 1 BDD scenarios and Level 2 stateless PBT for contextual smart single/double quotes,
//! `--` -> en-dash (`–`), `---` -> em-dash (`—`), and immediate Backspace straight-ASCII revert.

use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentMetadata, EditorCommand, EditorSession,
    ScriptElementKind, compute_smart_typography,
};
use proptest::prelude::*;

fn type_chars(session: &mut EditorSession, doc: &mut DocumentBuffer, text: &str, smart: bool) {
    let mut buf = [0u8; 4];
    for ch in text.chars() {
        let s = ch.encode_utf8(&mut buf);
        session.insert_typed_text(doc, s, smart);
    }
}

#[test]
fn smart_quotes_convert_opening_closing_contractions_and_emphasis_in_prose() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session = EditorSession::new();

    type_chars(
        &mut session,
        &mut doc,
        "\"Hello,\" she said. \"Don't forget *\"this\"* ('ok') and dogs'.\"",
        true,
    );

    assert_eq!(
        doc.block_text(0),
        "\u{201c}Hello,\u{201d} she said. \u{201c}Don\u{2019}t forget *\u{201c}this\u{201d}* (\u{2018}ok\u{2019}) and dogs\u{2019}.\u{201d}"
    );
}

#[test]
fn smart_dashes_convert_en_and_em_dashes_and_backspace_reverts_to_ascii_and_divider() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session = EditorSession::new();

    type_chars(&mut session, &mut doc, "pages 10--20 --- suddenly", true);
    assert_eq!(doc.block_text(0), "pages 10\u{2013}20 \u{2014} suddenly");

    // Typing `---` on an empty paragraph, pressing Backspace once to revert to straight `---`,
    // then pressing Enter creates a horizontal Divider block.
    let mut doc2 = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session2 = EditorSession::new();
    type_chars(&mut session2, &mut doc2, "---", true);
    assert_eq!(doc2.block_text(0), "\u{2014}");
    let _ = session2.execute(&mut doc2, EditorCommand::DeleteBackwardChar);
    assert_eq!(doc2.block_text(0), "---");
    let _ = session2.execute(&mut doc2, EditorCommand::InsertNewline);
    assert!(matches!(doc2.block(0).data, BlockData::Divider));

    // After reverting `—` -> `---`, typing a fourth `-` stays `----` instead of turning into `--–`.
    let mut doc3 = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session3 = EditorSession::new();
    type_chars(&mut session3, &mut doc3, "---", true);
    let _ = session3.execute(&mut doc3, EditorCommand::DeleteBackwardChar);
    type_chars(&mut session3, &mut doc3, "-", true);
    assert_eq!(doc3.block_text(0), "----");
}

#[test]
fn enter_right_after_typing_three_hyphens_makes_a_divider_despite_the_smart_em_dash() {
    // Given an empty paragraph where `---` was just typed and shown as an em dash
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session = EditorSession::new();
    type_chars(&mut session, &mut doc, "---", true);
    assert_eq!(doc.block_text(0), "\u{2014}");

    // When the user presses Enter immediately
    let _ = session.execute(&mut doc, EditorCommand::InsertNewline);

    // Then the typed source `---` decides the shortcut: a Divider plus an empty paragraph
    assert!(matches!(doc.block(0).data, BlockData::Divider));
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block_text(1), "");
    assert_eq!(session.cursor, DocPos::new(1, 0));
}

#[test]
fn an_em_dash_followed_by_text_or_after_moving_away_stays_prose() {
    // Given `---` typed and immediately followed by a word (no space, e.g. Spanish dialogue)
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session = EditorSession::new();
    type_chars(&mut session, &mut doc, "---Hola", true);
    let _ = session.execute(&mut doc, EditorCommand::InsertNewline);
    assert_eq!(doc.block_text(0), "\u{2014}Hola");
    assert!(matches!(doc.block(0).data, BlockData::Text { .. }));

    // Given a lone em dash whose smart replacement is no longer live (the caret moved away)
    let mut doc2 = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session2 = EditorSession::new();
    type_chars(&mut session2, &mut doc2, "---", true);
    let _ = session2.execute(&mut doc2, EditorCommand::BackwardChar);
    let _ = session2.execute(&mut doc2, EditorCommand::ForwardChar);
    // When the user presses Space or Enter, the em dash stays prose
    session2.insert_typed_text(&mut doc2, " ", true);
    assert_eq!(doc2.block_text(0), "\u{2014} ");
    assert!(matches!(doc2.block(0).data, BlockData::Text { .. }));
}

#[test]
fn smart_quotes_and_dashes_skip_code_latex_inline_syntax_and_escaped_punctuation() {
    // Code and LaTeX blocks never convert quotes or dashes.
    for data in [
        BlockData::code("rust", ""),
        BlockData::latex(""),
        BlockData::document_metadata(DocumentMetadata::default()),
    ] {
        assert_eq!(compute_smart_typography(&data, "", "\""), None);
        assert_eq!(compute_smart_typography(&data, "", "'"), None);
        assert_eq!(compute_smart_typography(&data, "-", "-"), None);
    }

    // Inline code, inline math, Markdown link URLs, citation brackets, autolinks, and `\` escapes.
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut session = EditorSession::new();
    type_chars(
        &mut session,
        &mut doc,
        "Run `x = \"a\" -- b` and $a--b$ and [site](https://a--b.dev/'q') and [@ref--1] and <https://a--b.dev> and \\\"lit\\\"",
        true,
    );
    assert_eq!(
        doc.block_text(0),
        "Run `x = \"a\" -- b` and $a--b$ and [site](https://a--b.dev/'q') and [@ref--1] and <https://a--b.dev> and \\\"lit\\\""
    );

    // Escaped `$` outside code does not open math, while `\` inside code does not escape `` ` ``.
    let prose = BlockData::text("");
    assert!(compute_smart_typography(&prose, "price \\$5 ", "\"").is_some());
    // Ensure `\` skips exactly one following byte (`i + 2`, not `i * 2`) so a real `$` right after opens math.
    assert!(compute_smart_typography(&prose, "abcd\\$ $x ", "\"").is_none());
    assert!(compute_smart_typography(&prose, "code `a\\` ", "\"").is_some());
    assert!(compute_smart_typography(&prose, "code `a\\", "\"").is_none());

    // Multi-backtick code spans require a matching closing run of backticks.
    assert!(compute_smart_typography(&prose, "use ``a ` b ", "\"").is_none());
    assert!(compute_smart_typography(&prose, "use ``a ` b`` ", "\"").is_some());

    // Markdown link and autolink boundaries: unclosed vs non-link prose.
    assert!(compute_smart_typography(&prose, "[a](https://ex.com/", "\"").is_none());
    assert!(compute_smart_typography(&prose, "see [a][b](https://ex.com/", "\"").is_none());
    assert!(compute_smart_typography(&prose, "see [a] (note ", "\"").is_some());
    assert!(compute_smart_typography(&prose, "see [a]b](url ", "\"").is_some());
    assert!(compute_smart_typography(&prose, "foo <", "\"").is_some());
    assert!(compute_smart_typography(&prose, "foo <a b ", "\"").is_some());
    assert!(compute_smart_typography(&prose, "foo <https://a.b> ", "\"").is_some());
}

#[test]
fn smart_typography_applies_to_screenplay_dialogue_and_action_and_respects_disabled_flag() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "",
    )]);
    let mut session = EditorSession::new();
    type_chars(&mut session, &mut doc, "\"Wait---don't!\"", true);
    assert_eq!(
        doc.block_text(0),
        "\u{201c}Wait\u{2014}don\u{2019}t!\u{201d}"
    );

    let mut raw_doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut raw_session = EditorSession::new();
    type_chars(&mut raw_session, &mut raw_doc, "\"Wait---don't!\"", false);
    assert_eq!(raw_doc.block_text(0), "\"Wait---don't!\"");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn prop_smart_typography_never_mutates_protected_blocks_or_inline_spans(
        body in "[a-zA-Z0-9 _/.,:=+-]{0,24}",
        typed in prop_oneof![Just("\""), Just("'"), Just("-")],
    ) {
        for block in [
            BlockData::code("rs", ""),
            BlockData::latex(""),
            BlockData::document_metadata(DocumentMetadata::default()),
            BlockData::Divider,
            BlockData::Image {
                alt: String::new(),
                path: "pic.png".to_owned(),
                raw_edit: None,
            },
            BlockData::Video {
                caption: String::new(),
                path: "clip.mp4".to_owned(),
                raw_edit: None,
            },
            BlockData::bibliography_entry("k1", "ref"),
        ] {
            prop_assert_eq!(compute_smart_typography(&block, &body, typed), None);
        }

        let prose = BlockData::text("");
        let clean_body = body.replace(['`', '$', ']', ')', '<', '>', '\\'], "x");
        for prefix in [
            format!("prefix `{clean_body}"),
            format!("prefix ${clean_body}"),
            format!("see [label](https://ex.com/{clean_body}"),
            format!("cite [@{clean_body}"),
            format!("link <https://ex.com/{}", clean_body.replace(' ', "")),
            format!("{clean_body}\\"),
        ] {
            prop_assert_eq!(
                compute_smart_typography(&prose, &prefix, typed),
                None,
                "protected prefix {:?} must never trigger smart replacement for {:?}",
                prefix,
                typed
            );
        }
    }

    #[test]
    fn prop_smart_quotes_and_dashes_backspace_reverts_to_exact_ascii(
        prefix in "[a-zA-Z0-9 (\\[.,!?]{0,16}",
        seq in prop_oneof![Just("\""), Just("'"), Just("--"), Just("---")],
    ) {
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(prefix.clone())]);
        let mut session = EditorSession::new();
        session.cursor = DocPos::new(0, prefix.len());

        type_chars(&mut session, &mut doc, seq, true);
        let after_smart = doc.block_text(0);
        let raw_expected = format!("{prefix}{seq}");
        prop_assert_ne!(
            after_smart.as_ref(),
            raw_expected.as_str(),
            "typing {:?} after plain prose {:?} must trigger smart replacement",
            seq,
            prefix
        );

        let _ = session.execute(&mut doc, EditorCommand::DeleteBackwardChar);
        prop_assert_eq!(
            doc.block_text(0),
            format!("{prefix}{seq}"),
            "immediate Backspace after {:?} must restore straight ASCII",
            seq
        );
        doc.check_invariants();
    }

    #[test]
    fn prop_disabled_smart_quotes_matches_raw_insert_text(
        input in "[a-zA-Z0-9 '\"-]{0,32}",
    ) {
        let mut doc_typed = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
        let mut sess_typed = EditorSession::new();
        type_chars(&mut sess_typed, &mut doc_typed, &input, false);

        let mut doc_raw = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
        let mut sess_raw = EditorSession::new();
        let mut buf = [0u8; 4];
        for ch in input.chars() {
            sess_raw.insert_text(&mut doc_raw, ch.encode_utf8(&mut buf));
        }

        prop_assert_eq!(doc_typed.block_text(0), doc_raw.block_text(0));
    }
}

#[test]
fn standalone_emdash_from_three_dashes_plus_space_becomes_a_divider_immediately() {
    for smart_quotes in [true, false] {
        // Given an empty Text block
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
        let mut session = EditorSession::new();
        let orig_id = doc.block(0).id;

        // When the user types `---` followed by Space
        type_chars(&mut session, &mut doc, "--- ", smart_quotes);

        // Then block 0 becomes a Divider (preserving its durable BlockId) and the caret sits in a
        // fresh empty Text block right below it, without waiting for Enter.
        assert_eq!(
            doc.block(0).data,
            BlockData::Divider,
            "typing `--- ` (smart_quotes={smart_quotes}) must create a Divider immediately"
        );
        assert_eq!(doc.block(0).id, orig_id);
        assert_eq!(doc.block_count(), 2);
        assert_eq!(doc.block(1).data, BlockData::text(""));
        assert_eq!(session.cursor, DocPos::new(1, 0));
        doc.check_invariants();
    }
}

#[test]
fn literal_pasted_or_non_standalone_emdash_plus_space_stays_prose() {
    // 1. Pasted/literal Unicode em-dash at byte 0 + Space (dialogue dash) stays prose.
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("\u{2014}")]);
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, "\u{2014}".len());
    session.insert_typed_text(&mut doc, " ", true);
    assert_eq!(doc.block(0).data, BlockData::text("\u{2014} "));

    // 2. Three dashes after other words + Space stays an em-dash in prose.
    let mut mid_doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    let mut mid_session = EditorSession::new();
    type_chars(&mut mid_session, &mut mid_doc, "Wait--- ", true);
    assert_eq!(mid_doc.block(0).data, BlockData::text("Wait\u{2014} "));

    // 3. Three dashes at byte 0 when trailing text already follows in the block stays prose.
    let mut tail_doc = DocumentBuffer::from_blocks(vec![BlockData::text("hello")]);
    let mut tail_session = EditorSession::new();
    tail_session.cursor = DocPos::new(0, 0);
    type_chars(&mut tail_session, &mut tail_doc, "--- ", true);
    assert_eq!(tail_doc.block(0).data, BlockData::text("\u{2014} hello"));
}
