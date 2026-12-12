//! Tier 1 (unit) + Level 2 (proptest round-trip and fuzz) tests for stateless
//! `.fountain` and Final Draft `.fdx` screenplay interchange.

use folio_core::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, ScriptElementKind,
    TitlePageMeta, export_fdx, export_fountain, import_fdx, import_fountain,
};
use proptest::prelude::*;

const SAMPLE_FOUNTAIN: &str = "\
Title: THE LAST SIGNAL
Subtitle: A Quiet Thriller
Credit: Written by
Author: Mara Vance
Draft: Second Draft
Draft date: 2026-12-11
Contact: mara@example.com

# Act One
= The team discovers the broadcast.

INT. RADIO TOWER - NIGHT

Rain lashes the **steel** frame. *Static* fills the _room_.

[[Check pacing here]]

MARA (V.O.)
(quietly)
Do you hear that?

JONAH ^
Loud and clear.

.FLASHBACK - ROOFTOP

!INT. NOT A SCENE HEADING

> SMASH CUT TO:

/*
INT. DELETED SCENE - DAY

This scene is omitted.
*/
";

#[test]
fn fountain_imports_title_page_and_annotations() {
    let doc = import_fountain(SAMPLE_FOUNTAIN);
    doc.check_invariants();

    let expected_tp = TitlePageMeta {
        title: Some("THE LAST SIGNAL".into()),
        subtitle: Some("A Quiet Thriller".into()),
        credit: Some("Written by".into()),
        author: Some("Mara Vance".into()),
        draft: Some("Second Draft".into()),
        date: Some("2026-12-11".into()),
        contact: Some("mara@example.com".into()),
    };
    assert_eq!(doc.title_page(), Some(&expected_tp));

    let h_ann = doc.block_annotations_at(0);
    assert!(h_ann.has_flag(BlockFlags::SYNOPSIS));
    assert_eq!(
        h_ann.comments()[0].text.to_string(),
        "The team discovers the broadcast."
    );

    let act_ann = doc.block_annotations_at(2);
    assert!(act_ann.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(act_ann.comments()[0].text.to_string(), "Check pacing here");

    assert!(doc.block_flags_at(11).contains(BlockFlags::OMITTED));
    assert!(doc.block_flags_at(12).contains(BlockFlags::OMITTED));
}

#[test]
fn fountain_imports_elements_dual_dialogue_and_forced_markers() {
    let doc = import_fountain(SAMPLE_FOUNTAIN);
    let expected = [
        BlockData::heading(1, "Act One"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. RADIO TOWER - NIGHT"),
        BlockData::script(
            ScriptElementKind::Action,
            "Rain lashes the **steel** frame. *Static* fills the _room_.",
        ),
        BlockData::script(ScriptElementKind::Character, "MARA (V.O.)"),
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)"),
        BlockData::script(ScriptElementKind::Dialogue, "Do you hear that?"),
        BlockData::script_dual_character("JONAH"),
        BlockData::script(ScriptElementKind::Dialogue, "Loud and clear."),
        BlockData::script(ScriptElementKind::SceneHeading, "FLASHBACK - ROOFTOP"),
        BlockData::script(ScriptElementKind::Action, "INT. NOT A SCENE HEADING"),
        BlockData::script(ScriptElementKind::Transition, "SMASH CUT TO:"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. DELETED SCENE - DAY"),
        BlockData::script(ScriptElementKind::Action, "This scene is omitted."),
    ];
    assert_eq!(doc.block_count(), expected.len());
    for (idx, exp) in expected.iter().enumerate() {
        assert_eq!(&doc.block(idx).data, exp, "block {idx} mismatch");
    }
}

#[test]
fn fountain_export_round_trips_annotations_dual_dialogue_and_title_page() {
    let mut b0 = AnnotatedBlock::plain(BlockData::heading(2, "Sequence A"));
    b0.annotations
        .push_comment(BlockComment::new(BlockFlags::SYNOPSIS, "Opening beat."));

    let mut b2 = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "INT. not a slugline.",
    ));
    b2.annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Tighten verb."));

    let mut b_omitted = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "Cut beat kept for reference.",
    ));
    b_omitted.annotations.set_flag(BlockFlags::OMITTED);

    let mut doc = DocumentBuffer::from_annotated_blocks(vec![
        b0,
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "EXT. HARBOR - DAWN",
        )),
        b2,
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "MARA")),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Parenthetical,
            "(softly)",
        )),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Dialogue,
            "Hold steady.",
        )),
        AnnotatedBlock::plain(BlockData::script_dual_character("JONAH")),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Dialogue,
            "Already on it.",
        )),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Transition,
            "DISSOLVE TO:",
        )),
        b_omitted,
    ]);
    doc.set_title_page(Some(TitlePageMeta {
        title: Some("HARBOR WATCH".into()),
        author: Some("Alexis".into()),
        date: Some("2026-12-11".into()),
        ..TitlePageMeta::default()
    }));

    let exported = export_fountain(&doc);
    assert!(exported.contains("Title: HARBOR WATCH"));
    assert!(exported.contains("= Opening beat."));
    assert!(exported.contains("[[Tighten verb.]]"));
    assert!(exported.contains("JONAH ^"));
    assert!(exported.contains("/*"));

    let reimported = import_fountain(&exported);
    reimported.check_invariants();
    assert_eq!(reimported.title_page(), doc.title_page());
    assert_eq!(reimported.block_count(), doc.block_count());
    for i in 0..doc.block_count() {
        assert_eq!(
            reimported.block(i).data,
            doc.block(i).data,
            "block {i} mismatch after Fountain round-trip"
        );
        assert_eq!(
            reimported.block_annotations_at(i),
            doc.block_annotations_at(i),
            "annotations mismatch at block {i}"
        );
    }
}

#[test]
fn fdx_imports_and_exports_all_elements_dual_dialogue_inline_styles_entities_and_notes() {
    let mut act_with_notes = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "She reads **A & B** <now> in *italics* and _underlined_ \"text\".",
    ));
    act_with_notes
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Trim adjective"));
    act_with_notes
        .annotations
        .push_comment(BlockComment::new(BlockFlags::TODO, "Verify prop"));
    act_with_notes
        .annotations
        .push_comment(BlockComment::new(BlockFlags::ALT, "Alternate action line"));

    let mut omitted = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "OMITTED SECRET LINE",
    ));
    omitted.annotations.set_flag(BlockFlags::OMITTED);

    let mut doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "INT. ARCHIVE - NIGHT",
        )),
        act_with_notes,
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "MARA")),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Parenthetical,
            "(whispering)",
        )),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Dialogue,
            "Left side &amp; raw.",
        )),
        AnnotatedBlock::plain(BlockData::script_dual_character("JONAH")),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Dialogue,
            "Right side.",
        )),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Shot,
            "CLOSE ON THE LEDGER",
        )),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Transition,
            "CUT TO:",
        )),
        omitted,
    ]);
    doc.set_title_page(Some(TitlePageMeta {
        title: Some("THE ARCHIVE & KEY".into()),
        subtitle: Some("Pilot".into()),
        author: Some("Mara Vance".into()),
        credit: Some("Written by".into()),
        draft: Some("First Draft".into()),
        date: Some("2026-12-11".into()),
        contact: Some("desk@example.com".into()),
    }));

    // Export WITHOUT notes: strips Todo, Critique, Omitted, Alt.
    let xml_clean = export_fdx(&doc, false);
    assert!(xml_clean.contains("<FinalDraft DocumentType=\"Script\" Template=\"No\" Version=\"5\">"));
    assert!(xml_clean.contains("<DualDialogue>"));
    assert!(xml_clean.contains("Style=\"Bold\""));
    assert!(xml_clean.contains("Style=\"Italic\""));
    assert!(xml_clean.contains("Style=\"Underline\""));
    assert!(xml_clean.contains("&amp;"));
    assert!(xml_clean.contains("&lt;now&gt;"));
    assert!(!xml_clean.contains("OMITTED SECRET LINE"));
    assert!(!xml_clean.contains("Verify prop"));
    assert!(!xml_clean.contains("Alternate action line"));
    assert!(!xml_clean.contains("<ScriptNote>"));
    assert!(!xml_clean.contains("Trim adjective"));

    let imported_clean = import_fdx(&xml_clean).expect("clean FDX parses");
    imported_clean.check_invariants();
    assert_eq!(imported_clean.title_page(), doc.title_page());
    // Omitted block was stripped, so 9 blocks remain.
    assert_eq!(imported_clean.block_count(), 9);
    for i in 0..9 {
        assert_eq!(
            imported_clean.block(i).data,
            doc.block(i).data,
            "FDX block {i} mismatch"
        );
    }

    // Export WITH notes: Critique comment becomes <ScriptNote>, Todo/Alt/Omitted stay stripped.
    let xml_notes = export_fdx(&doc, true);
    assert!(xml_notes.contains("<ScriptNote>"));
    assert!(xml_notes.contains("Trim adjective"));
    assert!(!xml_notes.contains("Verify prop"));
    assert!(!xml_notes.contains("OMITTED SECRET LINE"));

    let imported_notes = import_fdx(&xml_notes).expect("FDX with notes parses");
    let ann = imported_notes.block_annotations_at(1);
    assert!(ann.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(ann.comments()[0].text.to_string(), "Trim adjective");
}

#[test]
fn fdx_rejects_malformed_xml_without_panicking() {
    for bad in [
        "",
        "   ",
        "not xml at all",
        "<NotFinalDraft><Content/></NotFinalDraft>",
        "<FinalDraft DocumentType=\"Script\"><Content><Paragraph Type=\"Action\"><Text>Unclosed",
        "<FinalDraft><Content><Paragraph Type=\"Action\"></Content></FinalDraft>",
        "<FinalDraft><Content><Paragraph Type=\"Action\"><Text>Hi</Text></Paragraph></Content>",
        "<FinalDraft><Content><Paragraph Type=\"unterminated><Text>Hi</Text></Paragraph></Content></FinalDraft>",
        "<FinalDraft><!-- unclosed comment</FinalDraft>",
    ] {
        assert!(
            import_fdx(bad).is_err(),
            "malformed FDX must return Err: {bad:?}"
        );
    }
}

fn arb_clean_word() -> impl Strategy<Value = String> {
    "[a-zA-Z]{2,8}"
}

fn arb_clean_sentence() -> impl Strategy<Value = String> {
    prop::collection::vec(arb_clean_word(), 1..6).prop_map(|w| w.join(" "))
}

fn arb_fdx_doc() -> impl Strategy<Value = DocumentBuffer> {
    prop::collection::vec(
        prop_oneof![
            arb_clean_sentence().prop_map(|s| vec![BlockData::script(
                ScriptElementKind::SceneHeading,
                format!("INT. {} - DAY", s.to_uppercase())
            )]),
            arb_clean_sentence()
                .prop_map(|s| vec![BlockData::script(ScriptElementKind::Action, format!("{s}."))]),
            (arb_clean_word(), arb_clean_sentence()).prop_map(|(name, line)| vec![
                BlockData::script(ScriptElementKind::Character, name.to_uppercase()),
                BlockData::script(ScriptElementKind::Dialogue, format!("{line}.")),
            ]),
            (arb_clean_word(), arb_clean_word(), arb_clean_sentence()).prop_map(
                |(name, paren, line)| vec![
                    BlockData::script(ScriptElementKind::Character, name.to_uppercase()),
                    BlockData::script(
                        ScriptElementKind::Parenthetical,
                        format!("({})", paren.to_lowercase())
                    ),
                    BlockData::script(ScriptElementKind::Dialogue, format!("{line}.")),
                ]
            ),
            (
                arb_clean_word(),
                arb_clean_sentence(),
                arb_clean_word(),
                arb_clean_sentence()
            )
                .prop_map(|(n1, l1, n2, l2)| vec![
                    BlockData::script(ScriptElementKind::Character, n1.to_uppercase()),
                    BlockData::script(ScriptElementKind::Dialogue, format!("{l1}.")),
                    BlockData::script_dual_character(n2.to_uppercase()),
                    BlockData::script(ScriptElementKind::Dialogue, format!("{l2}.")),
                ]),
            Just(vec![BlockData::script(
                ScriptElementKind::Transition,
                "CUT TO:"
            )]),
            arb_clean_sentence().prop_map(|s| vec![BlockData::script(
                ScriptElementKind::Shot,
                format!("ANGLE ON {}", s.to_uppercase())
            )]),
        ],
        1..10,
    )
    .prop_map(|chunks| {
        let blocks: Vec<BlockData> = chunks.into_iter().flatten().collect();
        DocumentBuffer::from_blocks(blocks)
    })
}

fn arb_fountain_doc() -> impl Strategy<Value = DocumentBuffer> {
    prop::collection::vec(
        prop_oneof![
            arb_clean_sentence().prop_map(|s| vec![BlockData::heading(1, s)]),
            arb_clean_sentence().prop_map(|s| vec![BlockData::script(
                ScriptElementKind::SceneHeading,
                format!("INT. {} - DAY", s.to_uppercase())
            )]),
            arb_clean_sentence()
                .prop_map(|s| vec![BlockData::script(ScriptElementKind::Action, format!("{s}."))]),
            (arb_clean_word(), arb_clean_sentence()).prop_map(|(name, line)| vec![
                BlockData::script(ScriptElementKind::Character, name.to_uppercase()),
                BlockData::script(ScriptElementKind::Dialogue, format!("{line}.")),
            ]),
            (
                arb_clean_word(),
                arb_clean_sentence(),
                arb_clean_word(),
                arb_clean_sentence()
            )
                .prop_map(|(n1, l1, n2, l2)| vec![
                    BlockData::script(ScriptElementKind::Character, n1.to_uppercase()),
                    BlockData::script(ScriptElementKind::Dialogue, format!("{l1}.")),
                    BlockData::script_dual_character(n2.to_uppercase()),
                    BlockData::script(ScriptElementKind::Dialogue, format!("{l2}.")),
                ]),
            Just(vec![BlockData::script(
                ScriptElementKind::Transition,
                "CUT TO:"
            )]),
        ],
        1..10,
    )
    .prop_map(|chunks| {
        let blocks: Vec<BlockData> = chunks.into_iter().flatten().collect();
        DocumentBuffer::from_blocks(blocks)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn proptest_fountain_round_trip_preserves_screenplay_structure(doc in arb_fountain_doc()) {
        let exported = export_fountain(&doc);
        let reimported = import_fountain(&exported);
        reimported.check_invariants();
        prop_assert_eq!(reimported.block_count(), doc.block_count());
        for i in 0..doc.block_count() {
            prop_assert_eq!(&reimported.block(i).data, &doc.block(i).data);
        }
    }

    #[test]
    fn proptest_fdx_round_trip_preserves_screenplay_structure(doc in arb_fdx_doc()) {
        let exported = export_fdx(&doc, true);
        let reimported = import_fdx(&exported).expect("exported FDX must parse cleanly");
        reimported.check_invariants();
        prop_assert_eq!(reimported.block_count(), doc.block_count());
        for i in 0..doc.block_count() {
            prop_assert_eq!(&reimported.block(i).data, &doc.block(i).data);
        }
    }

    #[test]
    fn proptest_importers_never_panic_on_arbitrary_unicode_and_markup(
        input in "[\\x00-\\x7f<>\"'&/=*\\[\\]()#!.^@:\\n\\r\\t\\u{00e9}\\u{2014}\\u{1f600}]{0,256}"
    ) {
        let doc = import_fountain(&input);
        doc.check_invariants();
        if let Ok(fdx_doc) = import_fdx(&input) {
            fdx_doc.check_invariants();
        }
    }
}
