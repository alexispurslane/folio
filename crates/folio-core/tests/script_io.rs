//! Tier 1 (unit) + Level 2 (proptest round-trip and fuzz) tests for stateless
//! `.fountain` and Final Draft `.fdx` screenplay interchange.

use folio_core::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata,
    ScriptElementKind, export_fdx, export_fountain, import_fdx, import_fountain,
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

    let expected_meta = DocumentMetadata {
        title: "THE LAST SIGNAL".into(),
        subtitle: "A Quiet Thriller".into(),
        credit: "Written by".into(),
        author: "Mara Vance".into(),
        draft: "Second Draft".into(),
        date: "2026-12-11".into(),
        contact: "mara@example.com".into(),
        ..DocumentMetadata::default()
    };
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.document_metadata(), Some(&expected_meta));

    let h_ann = doc.block_annotations_at(1);
    assert!(h_ann.has_flag(BlockFlags::SYNOPSIS));
    assert_eq!(
        h_ann.comments()[0].text.to_string(),
        "The team discovers the broadcast."
    );

    let act_ann = doc.block_annotations_at(3);
    assert!(act_ann.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(act_ann.comments()[0].text.to_string(), "Check pacing here");

    assert!(doc.block_flags_at(12).contains(BlockFlags::OMITTED));
    assert!(doc.block_flags_at(13).contains(BlockFlags::OMITTED));
}

#[test]
fn fountain_imports_elements_dual_dialogue_and_forced_markers() {
    let doc = import_fountain(SAMPLE_FOUNTAIN);
    let expected = [
        BlockData::document_metadata(DocumentMetadata {
            title: "THE LAST SIGNAL".into(),
            subtitle: "A Quiet Thriller".into(),
            credit: "Written by".into(),
            author: "Mara Vance".into(),
            draft: "Second Draft".into(),
            date: "2026-12-11".into(),
            contact: "mara@example.com".into(),
            ..DocumentMetadata::default()
        }),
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

    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::document_metadata(DocumentMetadata {
            title: "HARBOR WATCH".into(),
            author: "Alexis".into(),
            date: "2026-12-11".into(),
            email: "alexis@example.org".into(),
            ..DocumentMetadata::default()
        })),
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

    let exported = export_fountain(&doc);
    assert!(exported.ends_with('\n'));
    assert!(!exported.ends_with("\n\n"));
    assert!(exported.contains("Title: HARBOR WATCH"));
    assert!(exported.contains("Contact: alexis@example.org\n"), "effective_contact fallback must export email");
    assert!(exported.contains("\nEXT. HARBOR - DAWN\n"));
    assert!(!exported.contains(".EXT. HARBOR - DAWN"));
    assert!(exported.contains("\nMARA\n(softly)\nHold steady.\n"));
    assert!(!exported.contains("@MARA"));
    assert!(exported.contains("\nDISSOLVE TO:\n"));
    assert!(!exported.contains("> DISSOLVE TO:"));
    assert!(exported.contains("= Opening beat."));
    assert!(exported.contains("[[Tighten verb.]]"));
    assert!(exported.contains("JONAH ^"));
    assert!(exported.contains("/*"));

    // Empty document exports to empty string without spurious newline.
    let empty_doc = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    assert_eq!(export_fountain(&empty_doc), "");

    let reimported = import_fountain(&exported);
    reimported.check_invariants();
    let re_meta = reimported.document_metadata().expect("reimported metadata");
    assert_eq!(re_meta.title, "HARBOR WATCH");
    assert_eq!(re_meta.author, "Alexis");
    assert_eq!(re_meta.date, "2026-12-11");
    assert_eq!(re_meta.contact, "alexis@example.org");
    assert_eq!(reimported.block_count(), doc.block_count());
    for i in 1..doc.block_count() {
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

    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::document_metadata(DocumentMetadata {
            title: "THE ARCHIVE & KEY".into(),
            subtitle: "Pilot".into(),
            author: "Mara Vance".into(),
            credit: "Written by".into(),
            draft: "First Draft".into(),
            date: "2026-12-11".into(),
            contact: "desk@example.com".into(),
            ..DocumentMetadata::default()
        })),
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

    // Export WITHOUT notes: strips Todo, Critique, Omitted, Alt, and keeps DocumentMetadata out of <Content>.
    let xml_clean = export_fdx(&doc, false);
    assert!(xml_clean.contains("<FinalDraft DocumentType=\"Script\" Template=\"No\" Version=\"5\">"));
    assert!(xml_clean.contains("<DualDialogue>"));
    assert!(xml_clean.contains("Style=\"Bold\""));
    assert!(xml_clean.contains("Style=\"Italic\""));
    assert!(xml_clean.contains("Style=\"Underline\""));
    assert!(xml_clean.contains("&amp;"));
    assert!(xml_clean.contains("&lt;now&gt;"));
    assert!(xml_clean.contains("&quot;text&quot;"));
    assert!(!xml_clean.contains("OMITTED SECRET LINE"));
    assert!(!xml_clean.contains("Verify prop"));
    assert!(!xml_clean.contains("Alternate action line"));
    assert!(!xml_clean.contains("<ScriptNote>"));
    assert!(!xml_clean.contains("Trim adjective"));

    let imported_clean = import_fdx(&xml_clean).expect("clean FDX parses");
    imported_clean.check_invariants();
    assert_eq!(imported_clean.document_metadata(), doc.document_metadata());
    // Omitted block was stripped, so DocumentMetadata + 9 body blocks = 10 remain.
    assert_eq!(imported_clean.block_count(), 10);
    for i in 0..10 {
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
    let ann = imported_notes.block_annotations_at(2);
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
        "<FinalDraft><Content/></FinalDraft>trailing",
        "<FinalDraft><Content><Paragraph Type=ActionA><Text>Hi</Text></Paragraph></Content></FinalDraft>",
    ] {
        assert!(
            import_fdx(bad).is_err(),
            "malformed FDX must return Err: {bad:?}"
        );
    }

    // Excessive XML nesting (> 128 levels) must be rejected cleanly.
    let deep = format!(
        "<FinalDraft><Content>{}{}</Content></FinalDraft>",
        "<A>".repeat(130),
        "</A>".repeat(130)
    );
    assert!(import_fdx(&deep).is_err());
}

#[test]
fn fountain_edge_cases_cover_multiline_title_notes_directives_boneyard_and_forced_exports() {
    // 1. Multi-line title page (3-space and tab continuations) across all 7 fields + whitespace separator.
    let ml_fountain = "\
Title: LINE ONE
   LINE TWO
Subtitle: SUB ONE
\tSUB TWO
Credit: Written by
   and produced by
Author: Alice
   Bob
Draft: First
\tRevised
Date: 2026-12-11
   Evening
Contact: office@example.com
\t555-0100
   
INT. ROOM - DAY

Action with [[inline one]] and [[   ]] and [[inline two]] text.

[[multi
line
note]]

[[
  
]]

[[broken
note]] trailing

===

==

###### Level Six

######## Not A Heading

> THE END <

CUT TO:

ALL CAPS LINE

cut to:

.FORCED SLUG
Next line.

> FADE OUT.
After trans.

INT. LAB - DAY
After slug.

@mcclane
(Wait) is that true?
= Stop dialogue here.

MARA
Line one.
# Act Two

JONAH
Line two.
[[Stand alone ends turn]]

/*
INT. OMITTED - DAY
*/

After boneyard action.
";
    let doc = import_fountain(ml_fountain);
    doc.check_invariants();
    let tp = doc.document_metadata().expect("multiline title page");
    assert_eq!(tp.title, "LINE ONE\nLINE TWO");
    assert_eq!(tp.subtitle, "SUB ONE\nSUB TWO");
    assert_eq!(tp.credit, "Written by\nand produced by");
    assert_eq!(tp.author, "Alice\nBob");
    assert_eq!(tp.draft, "First\nRevised");
    assert_eq!(tp.date, "2026-12-11\nEvening");
    assert_eq!(tp.contact, "office@example.com\n555-0100");

    // Inline notes + multi-line standalone note attached to block 2 (action after metadata + heading).
    assert_eq!(
        doc.block(2).data,
        BlockData::script(ScriptElementKind::Action, "Action with  and  and  text.")
    );
    let b2_comments: Vec<String> = doc
        .block_annotations_at(2)
        .comments()
        .iter()
        .map(|c| c.text.to_string())
        .collect();
    assert_eq!(
        b2_comments,
        vec![
            "inline one".to_owned(),
            "inline two".to_owned(),
            "multi\nline\nnote".to_owned(),
        ]
    );
    // Unterminated multi-line standalone note at EOF must not panic.
    let unterminated_note = import_fountain("INT. ROOM - DAY\n\n[[unterminated\nline 2");
    unterminated_note.check_invariants();

    // `===` must be treated as a page break, never falling through as a `==` synopsis.
    let has_double_eq_synopsis = (0..doc.block_count()).any(|i| {
        doc.block_annotations_at(i)
            .comments()
            .iter()
            .any(|c| c.flags.contains(BlockFlags::SYNOPSIS) && c.text == "==")
    });
    assert!(!has_double_eq_synopsis, "`===` must be skipped as a page break");

    // Multi-line standalone note must consume its closing line completely (not re-parse `note]]` or `line`).
    let datas: Vec<&BlockData> = (0..doc.block_count()).map(|i| &doc.block(i).data).collect();
    assert!(!datas.contains(&&BlockData::script(ScriptElementKind::Action, "===")));
    assert!(!datas.contains(&&BlockData::script(ScriptElementKind::Action, "note]]")));
    assert!(!datas.contains(&&BlockData::script(ScriptElementKind::Action, "line")));

    // Dialogue lines starting with `[[note]]` or ending with `[[note]]` (inline notes, not standalone
    // directives) must remain Dialogue inside the turn.
    let inline_note_turn = import_fountain(
        "MARA\nHello [[inline end]]\n[[inline start]] world\n",
    );
    assert_eq!(inline_note_turn.block_count(), 3);
    assert_eq!(
        inline_note_turn.block(1).data,
        BlockData::script(ScriptElementKind::Dialogue, "Hello")
    );
    assert_eq!(
        inline_note_turn.block(2).data,
        BlockData::script(ScriptElementKind::Dialogue, "world")
    );
    let has_eq_synopsis = (0..doc.block_count()).any(|i| {
        doc.block_annotations_at(i)
            .comments()
            .iter()
            .any(|c| c.flags.contains(BlockFlags::SYNOPSIS) && c.text == "=")
    });
    assert!(has_eq_synopsis, "`==` must parse as synopsis `=`, not a page break");
    let expected_blocks = [
        BlockData::heading(6, "Level Six"),
        BlockData::script(ScriptElementKind::Action, "######## Not A Heading"),
        BlockData::script(ScriptElementKind::Action, "THE END"),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::Action, "ALL CAPS LINE"),
        BlockData::script(ScriptElementKind::Action, "cut to:"),
        BlockData::script(ScriptElementKind::SceneHeading, "FORCED SLUG"),
        BlockData::script(ScriptElementKind::Transition, "FADE OUT."),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Character, "mcclane"),
        BlockData::script(ScriptElementKind::Dialogue, "(Wait) is that true?"),
        BlockData::heading(1, "Act Two"),
        BlockData::script(ScriptElementKind::Action, "After boneyard action."),
    ];
    for expected in &expected_blocks {
        assert!(datas.contains(&expected), "missing expected block {expected:?}");
    }
    assert!(
        !doc.block_flags_at(doc.block_count() - 1)
            .contains(BlockFlags::OMITTED)
    );
}

#[test]
fn fountain_export_formats_forced_prefixes_annotations_parentheticals_and_omitted_boundaries() {
    let mut om0 = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "Cut first."));
    om0.annotations.set_flag(BlockFlags::OMITTED);

    let mut ch_syn = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "MARA"));
    ch_syn
        .annotations
        .push_comment(BlockComment::new(BlockFlags::SYNOPSIS, "Mara arrives."));

    let mut ch_crit =
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "JONAH"));
    ch_crit
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Check tone"));

    let mut par_crit =
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Parenthetical, "(softly"));
    par_crit
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Keep short"));

    let doc = DocumentBuffer::from_annotated_blocks(vec![
        om0,
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "FLASHBACK",
        )),
        ch_syn,
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Dialogue, "Hi.")),
        ch_crit,
        par_crit,
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Dialogue, "Bye.")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "ORPHAN")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "Plain action.")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "#hash")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, ".dot")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, ">gt")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "=eq")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "@at")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "!bang")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "ALLCAPS")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Transition, "FADE OUT.")),
    ]);

    let out = export_fountain(&doc);
    assert!(out.starts_with("/*\nCut first.\n*/\n\n.FLASHBACK\n"));
    assert!(out.contains("MARA\n= Mara arrives.\n\nHi.\n"));
    assert!(out.contains("JONAH [[Check tone]]\n((softly)\n\n[[Keep short]]\n\nBye.\n"));
    assert!(out.contains("\n@ORPHAN\n\nPlain action.\n"));
    assert!(out.contains("\n!#hash\n"));
    assert!(out.contains("\n!.dot\n"));
    assert!(out.contains("\n!>gt\n"));
    assert!(out.contains("\n!=eq\n"));
    assert!(out.contains("\n!@at\n"));
    assert!(out.contains("\n!!bang\n"));
    assert!(out.contains("\n!ALLCAPS\n"));
    assert!(out.contains("\n> FADE OUT.\n"));

    // Characters whose names start with Fountain prefixes or have no letters must be forced with `@`.
    for weird in [".BOB", "!BOB", "#BOB", ">BOB", "=BOB", "@BOB", "INT. BOB", "123", "bob"] {
        let d = DocumentBuffer::from_blocks(vec![
            BlockData::script(ScriptElementKind::Character, weird),
            BlockData::script(ScriptElementKind::Dialogue, "Line."),
        ]);
        let f = export_fountain(&d);
        assert!(
            f.starts_with(&format!("@{weird}\n")),
            "expected forced @ for character {weird:?}, got {f:?}"
        );
    }
}

#[test]
fn fdx_edge_cases_cover_inline_styles_entities_misc_xml_unlabeled_title_and_dual_variants() {
    // 1. Export: ***bold italic***, <u>underline</u>, empty **** / ****** / <u></u>, apostrophes,
    // orphan dual character (must NOT wrap with preceding Action or as dual pair).
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(
            ScriptElementKind::Action,
            "It's ***loud*** and <u>café</u> end.",
        ),
        BlockData::script(ScriptElementKind::Action, "<u>café</u>"),
        BlockData::script(ScriptElementKind::Action, "<u></u> and <u>ab"),
        BlockData::script(ScriptElementKind::Action, "<u>abcdef"),
        BlockData::script(ScriptElementKind::Action, "****"),
        BlockData::script(ScriptElementKind::Action, "******"),
        BlockData::script_dual_character("SOLO"),
        BlockData::script(ScriptElementKind::Dialogue, "Only one."),
    ]);
    let xml = export_fdx(&doc, false);
    assert!(xml.contains(
        "<Text>It&apos;s </Text>\n      <Text Style=\"Bold+Italic\">loud</Text>\n      <Text> and </Text>\n      <Text Style=\"Underline\">café</Text>\n      <Text> end.</Text>"
    ));
    assert!(xml.contains("<Paragraph Type=\"Action\">\n      <Text Style=\"Underline\">café</Text>\n    </Paragraph>"));
    assert!(xml.contains("&lt;u&gt;&lt;/u&gt; and &lt;u&gt;ab"));
    assert!(xml.contains("&lt;u&gt;abcdef"));
    assert!(xml.contains("<Text>****</Text>"));
    assert!(xml.contains("<Text>******</Text>"));
    assert!(!xml.contains("<DualDialogue>"));

    // 2. Import: header comment + DOCTYPE, interior comment + CDATA + PI + 1-char self-closing tag,
    // &apos; entity, multi-paragraph ScriptNote with multiple Text runs, unlabeled TitlePage,
    // single-char DualDialogue with 2 Dialogue paragraphs and a non-Paragraph child.
    let rich_fdx = "\
<?xml version=\"1.0\" encoding=\"UTF-8\"?><!--ab--><!DOCTYPE FinalDraft><FinalDraft DocumentType=\"Script\" Version=\"5\">
  <Content>
    <X/>
    <Paragraph Type=\"Action\">
      <Text><!--ab-->Don&apos;t <?cde?><![CDATA[panic <now>]]></Text>
      <Text/>
      <ScriptNote><Paragraph><Text>Note </Text><Text>line 1</Text></Paragraph><Paragraph><Text>Note line 2</Text></Paragraph></ScriptNote>
    </Paragraph>
    <Paragraph Type=\"Character\"><Text>MARA</Text></Paragraph>
    <Paragraph Type=\"Dialogue\"><Text>Left.</Text></Paragraph>
    <Paragraph>
      <DualDialogue>
        <Metadata/>
        <Paragraph Type=\"Character\"><Text>JONAH</Text></Paragraph>
        <Paragraph Type=\"Dialogue\"><Text>Right 1.</Text></Paragraph>
        <Paragraph Type=\"Dialogue\"><Text>Right 2.</Text></Paragraph>
      </DualDialogue>
    </Paragraph>
  </Content>
  <TitlePage>
    <Content>
      <Paragraph><Text>UNLABELED TITLE</Text></Paragraph>
      <Paragraph><Text>Written by</Text></Paragraph>
      <Paragraph><Text>Jane Doe</Text></Paragraph>
    </Content>
  </TitlePage>
</FinalDraft>
";
    let parsed = import_fdx(rich_fdx).expect("rich FDX must parse");
    parsed.check_invariants();
    assert_eq!(parsed.metadata_block_index(), Some(0));
    assert_eq!(
        parsed.block(1).data,
        BlockData::script(ScriptElementKind::Action, "Don't panic <now>")
    );
    assert_eq!(
        parsed.block_annotations_at(1).comments()[0].text.to_string(),
        "Note line 1\nNote line 2"
    );
    assert_eq!(parsed.block_count(), 7);
    assert!(!parsed.block(2).data.is_dual_character());
    assert!(parsed.block(4).data.is_dual_character());
    let tp = parsed.document_metadata().expect("unlabeled title page");
    assert_eq!(tp.title, "UNLABELED TITLE");
    assert_eq!(tp.credit, "Written by");
    assert_eq!(tp.author, "Jane Doe");

    // Labeled TitlePage with an extra unlabeled paragraph must NOT overwrite labeled fields.
    let labeled_plus_extra = "\
<FinalDraft>
  <Content><Paragraph Type=\"Action\"><Text>Hi</Text></Paragraph></Content>
  <TitlePage>
    <Content>
      <Paragraph Label=\"Title\"><Text>REAL TITLE</Text></Paragraph>
      <Paragraph><Text>STRAY LINE</Text></Paragraph>
    </Content>
  </TitlePage>
</FinalDraft>
";
    let parsed2 = import_fdx(labeled_plus_extra).expect("labeled title page");
    assert_eq!(
        parsed2.document_metadata().map(|t| t.title.as_str()),
        Some("REAL TITLE")
    );
    assert_eq!(
        parsed2.document_metadata().map(|t| t.author.as_str()),
        Some("")
    );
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

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 48),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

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
