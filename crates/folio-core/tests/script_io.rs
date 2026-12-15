//! Tier 1 (unit) + Level 2 (proptest round-trip and fuzz) tests for stateless
//! `.fountain` and Final Draft `.fdx` screenplay interchange.

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use folio_core::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata,
    ScriptElementKind, export_fdx, export_fountain, import_fadein, import_fdx, import_fountain,
    import_osf_xml,
};
use proptest::prelude::*;
use std::io::Write as _;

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
            "Rain lashes the **steel** frame. *Static* fills the <u>room</u>.",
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
        "She reads **A & B** <now> in *italics* and <u>underlined</u> \"text\".",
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
    assert!(out.contains("@MARA\n= Mara arrives.\n\nHi.\n"));
    assert!(out.contains("JONAH [[Check tone]]\n((softly) [[Keep short]]\nBye.\n"));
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
        if let Ok(osf_doc) = import_osf_xml(&input) {
            osf_doc.check_invariants();
        }
    }

    #[test]
    fn proptest_fadein_never_panics_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(doc) = import_fadein(&bytes) {
            doc.check_invariants();
        }
    }

    #[test]
    fn proptest_fadein_store_and_deflate_decode_structured_osf_identically(
        scene in arb_clean_sentence(),
        action in arb_clean_sentence(),
        char1 in arb_clean_word(),
        line1 in arb_clean_sentence(),
        char2 in arb_clean_word(),
        line2 in arb_clean_sentence(),
        note in arb_clean_sentence(),
        use_deflate in any::<bool>(),
    ) {
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <document type=\"Open Screenplay Format document\" version=\"30\">\
             <titlepage>\
               <para><style basestylename=\"Title\"/><text>{scene}</text></para>\
               <para><style basestylename=\"Author\"/><text>{char1}</text></para>\
             </titlepage>\
             <paragraphs>\
               <para><style basestylename=\"Scene Heading\"/><text>INT. {scene} - DAY</text></para>\
               <para><style basestylename=\"Action\"/><text>{action}</text><note>{note}</note></para>\
               <para><style basestylename=\"Character\" dual=\"1\"/><text>{char1}</text></para>\
               <para><style basestylename=\"Dialogue\" dual=\"1\"/><text>{line1}</text></para>\
               <para><style basestylename=\"Character\" dual=\"2\"/><text>{char2}</text></para>\
               <para><style basestylename=\"Dialogue\" dual=\"2\"/><text>{line2}</text></para>\
             </paragraphs>\
             </document>"
        );
        let zip_bytes = build_test_zip(
            &[("document.xml", xml.as_bytes())],
            if use_deflate { 8 } else { 0 },
            false,
        );
        let from_zip = import_fadein(&zip_bytes).expect("valid .fadein zip must decode");
        let from_xml = import_osf_xml(&xml).expect("valid OSF xml must decode");
        from_zip.check_invariants();
        from_xml.check_invariants();
        prop_assert_eq!(from_zip.block_count(), from_xml.block_count());
        for i in 0..from_xml.block_count() {
            prop_assert_eq!(&from_zip.block(i).data, &from_xml.block(i).data);
            prop_assert_eq!(from_zip.block_annotations_at(i), from_xml.block_annotations_at(i));
        }
        prop_assert!(from_zip.block(5).data.is_dual_character());
        prop_assert!(!from_zip.block(3).data.is_dual_character());
    }
}

fn build_test_zip(entries: &[(&str, &[u8])], method: u16, use_data_descriptor: bool) -> Vec<u8> {
    struct EntryMeta<'a> {
        name: &'a [u8],
        crc: u32,
        comp_size: u32,
        uncomp_size: u32,
        local_offset: u32,
    }
    let mut out = Vec::new();
    let mut metas = Vec::with_capacity(entries.len());
    let flags: u16 = if use_data_descriptor { 0x0808 } else { 0x0800 };

    for &(name_str, plain) in entries {
        let name = name_str.as_bytes();
        let mut crc_hasher = Crc::new();
        crc_hasher.update(plain);
        let crc = crc_hasher.sum();

        let payload = if method == 8 {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(plain).expect("deflate write");
            enc.finish().expect("deflate finish")
        } else {
            plain.to_vec()
        };

        let local_offset = out.len() as u32;
        let comp_size = payload.len() as u32;
        let uncomp_size = plain.len() as u32;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5421u16.to_le_bytes());
        if use_data_descriptor {
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
        } else {
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&comp_size.to_le_bytes());
            out.extend_from_slice(&uncomp_size.to_le_bytes());
        }
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&payload);
        if use_data_descriptor {
            out.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&comp_size.to_le_bytes());
            out.extend_from_slice(&uncomp_size.to_le_bytes());
        }

        metas.push(EntryMeta {
            name,
            crc,
            comp_size,
            uncomp_size,
            local_offset,
        });
    }

    let cd_offset = out.len() as u32;
    for meta in &metas {
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0x5421u16.to_le_bytes());
        out.extend_from_slice(&meta.crc.to_le_bytes());
        out.extend_from_slice(&meta.comp_size.to_le_bytes());
        out.extend_from_slice(&meta.uncomp_size.to_le_bytes());
        out.extend_from_slice(&(meta.name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&meta.local_offset.to_le_bytes());
        out.extend_from_slice(meta.name);
    }

    let cd_size = (out.len() as u32) - cd_offset;
    let count = metas.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

const SAMPLE_OSF_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<document type="Open Screenplay Format document" version="30">
  <titlepage>
    <para><style basestylename="Title"/><text>THE GLASS HARBOR</text></para>
    <para><style basestylename="Credit"/><text>Written by</text></para>
    <para><style basestylename="Author"/><text>Jade Mercer</text></para>
    <para><style basestylename="Draft date"/><text>2026-12-12</text></para>
    <para><style basestylename="Contact"/><text>jade@example.com</text></para>
    <para><style basestylename="Notes"/><text>Festival draft</text></para>
  </titlepage>
  <paragraphs>
    <para>
      <style basestylename="Scene Heading"/>
      <text>INT. HARBOR TOWER - NIGHT</text>
      <synopsis>Mara tracks the freighter through fog.</synopsis>
    </para>
    <para>
      <style basestylename="Action"/>
      <text>Rain beats the </text>
      <text style="b">iron</text>
      <text> railing. A </text>
      <text style="i">distant</text>
      <text> horn </text>
      <text style="u">echoes</text>
      <text> with </text>
      <text style="bi">sharp</text>
      <text>, </text>
      <text style="bu">clear</text>
      <text>, </text>
      <text style="iu">cold</text>
      <text>, and </text>
      <text style="biu">urgent</text>
      <text> force.</text>
      <note author="Jade">Tighten the pacing.</note>
    </para>
    <para>
      <style basestylename="Character" dual="1"/>
      <text>MARA</text>
    </para>
    <para>
      <style basestylename="Parenthetical" dual="1"/>
      <text>(whispering)</text>
    </para>
    <para>
      <style basestylename="Dialogue" dual="1"/>
      <text>Cut the floodlights.</text>
    </para>
    <para>
      <style basestylename="Character" dual="2"/>
      <text>ELIAS</text>
    </para>
    <para>
      <style basestylename="Dialogue" dual="2"/>
      <text>Already killed them.</text>
    </para>
    <para>
      <style basestylename="Shot"/>
      <text>CLOSE ON THE RADAR</text>
    </para>
    <para>
      <style basestylename="Transition"/>
      <text>SMASH CUT TO:</text>
    </para>
    <para>
      <style basestylename="Action" omit="1"/>
      <text>An omitted beat.</text>
    </para>
    <para>
      <style basestylename="General"/>
      <text>Plain prose note.</text>
    </para>
  </paragraphs>
</document>
"#;

#[test]
fn osf_xml_imports_titlepage_elements_and_inline_styles() {
    let doc = import_osf_xml(SAMPLE_OSF_XML).expect("OSF XML must parse cleanly");
    doc.check_invariants();

    assert_eq!(doc.metadata_block_index(), Some(0));
    let meta = doc.document_metadata().expect("metadata block at index 0");
    assert_eq!(meta.title, "THE GLASS HARBOR");
    assert_eq!(meta.credit, "Written by");
    assert_eq!(meta.author, "Jade Mercer");
    assert_eq!(meta.date, "2026-12-12");
    assert_eq!(meta.contact, "jade@example.com");
    assert_eq!(meta.abstract_text, "Festival draft");

    assert_eq!(
        doc.block(1).data,
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR TOWER - NIGHT")
    );
    assert_eq!(
        doc.block(2).data,
        BlockData::script(
            ScriptElementKind::Action,
            "Rain beats the **iron** railing. A *distant* horn <u>echoes</u> with ***sharp***, <u>**clear**</u>, <u>*cold*</u>, and <u>***urgent***</u> force."
        )
    );
    assert_eq!(
        doc.block(8).data,
        BlockData::script(ScriptElementKind::Shot, "CLOSE ON THE RADAR")
    );
    assert_eq!(
        doc.block(9).data,
        BlockData::script(ScriptElementKind::Transition, "SMASH CUT TO:")
    );
    assert_eq!(doc.block(11).data, BlockData::text("Plain prose note."));
}

#[test]
fn osf_xml_imports_dual_dialogue_omitted_and_annotations() {
    let doc = import_osf_xml(SAMPLE_OSF_XML).expect("OSF XML must parse cleanly");
    doc.check_invariants();

    let scene_ann = doc.block_annotations_at(1);
    assert!(scene_ann.flags().contains(BlockFlags::SYNOPSIS));
    assert_eq!(
        scene_ann.comments()[0].text.to_string(),
        "Mara tracks the freighter through fog."
    );

    let action_ann = doc.block_annotations_at(2);
    assert!(action_ann.flags().contains(BlockFlags::CRITIQUE));
    assert_eq!(action_ann.comments()[0].author.as_deref(), Some("Jade"));
    assert_eq!(action_ann.comments()[0].text.to_string(), "Tighten the pacing.");

    assert_eq!(
        doc.block(3).data,
        BlockData::script(ScriptElementKind::Character, "MARA")
    );
    assert!(!doc.block(3).data.is_dual_character());
    assert_eq!(
        doc.block(4).data,
        BlockData::script(ScriptElementKind::Parenthetical, "(whispering)")
    );
    assert_eq!(
        doc.block(5).data,
        BlockData::script(ScriptElementKind::Dialogue, "Cut the floodlights.")
    );
    assert_eq!(
        doc.block(6).data,
        BlockData::script_dual_character("ELIAS")
    );
    assert_eq!(
        doc.block(7).data,
        BlockData::script(ScriptElementKind::Dialogue, "Already killed them.")
    );
    assert_eq!(
        doc.block(10).data,
        BlockData::script(ScriptElementKind::Action, "An omitted beat.")
    );
    assert!(doc.block_flags_at(10).contains(BlockFlags::OMITTED));
}

#[test]
fn osf_xml_supports_direct_para_attributes_single_dual_marker_and_long_style_names() {
    let xml = r#"<document>
      <paragraphs>
        <para basestylename="Character"><text>ALICE</text></para>
        <para basestylename="Dialogue"><text style="bold">Hello</text> <text style="italic">world</text></para>
        <para basestylename="Character" dual="true"><text>BOB</text></para>
        <para basestylename="Dialogue"><text style="underline">Hey</text></para>
        <para basestylename="Action" omit="true"><text>Cut line</text></para>
      </paragraphs>
    </document>"#;
    let doc = import_osf_xml(xml).expect("OSF XML with para attributes must parse");
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), None);
    assert!(!doc.block(0).data.is_dual_character());
    assert_eq!(
        doc.block(1).data,
        BlockData::script(ScriptElementKind::Dialogue, "**Hello** *world*")
    );
    assert!(doc.block(2).data.is_dual_character());
    assert_eq!(
        doc.block(3).data,
        BlockData::script(ScriptElementKind::Dialogue, "<u>Hey</u>")
    );
    assert!(doc.block_flags_at(4).contains(BlockFlags::OMITTED));
}

#[test]
fn fadein_zip_imports_store_deflate_and_data_descriptor_archives() {
    for (method, dd) in [(0u16, false), (8u16, false), (8u16, true)] {
        let zip_bytes = build_test_zip(
            &[
                ("styles.xml", b"<styles/>"),
                ("document.xml", SAMPLE_OSF_XML.as_bytes()),
            ],
            method,
            dd,
        );
        let doc = import_fadein(&zip_bytes)
            .unwrap_or_else(|e| panic!("method={method} dd={dd} failed: {e}"));
        doc.check_invariants();
        assert_eq!(
            doc.document_metadata().map(|m| m.title.as_str()),
            Some("THE GLASS HARBOR")
        );
        assert!(doc.block(6).data.is_dual_character());
    }
}

#[test]
fn fadein_rejects_corrupt_zip_missing_document_xml_malformed_xml_and_zip_bombs() {
    assert!(import_fadein(b"").is_err());
    assert!(import_fadein(b"not a zip file at all").is_err());

    let no_doc = build_test_zip(&[("other.xml", b"<document><paragraphs/></document>")], 8, false);
    let err_missing = import_fadein(&no_doc).expect_err("missing document.xml must error");
    assert!(err_missing.to_lowercase().contains("document.xml"));

    let bad_xml_zip = build_test_zip(&[("document.xml", b"<document><unclosed")], 8, false);
    assert!(import_fadein(&bad_xml_zip).is_err());

    let wrong_root = build_test_zip(&[("document.xml", b"<FinalDraft/>")], 8, false);
    assert!(import_fadein(&wrong_root).is_err());

    // Corrupt CRC-32 inside valid zip must fail cleanly.
    let mut bad_crc = build_test_zip(&[("document.xml", SAMPLE_OSF_XML.as_bytes())], 0, false);
    let last_byte = bad_crc.len() - 1;
    // Flip a byte inside the stored payload (after local header 30 + 12 = 42).
    bad_crc[44] ^= 0xFF;
    assert_ne!(last_byte, 44);
    assert!(import_fadein(&bad_crc).is_err());

    // Zip bomb: highly compressible 65 MiB zero payload that deflates to ~65 KiB.
    let bomb_plain = vec![b' '; 65 * 1024 * 1024];
    let mut bomb_zip = build_test_zip(&[("document.xml", &bomb_plain)], 8, false);
    let bomb_err = import_fadein(&bomb_zip).expect_err("65 MiB zip bomb must be rejected");
    assert!(
        bomb_err.to_lowercase().contains("limit") || bomb_err.to_lowercase().contains("size"),
        "expected size limit error, got: {bomb_err}"
    );

    // Forged-header zip bomb: overwrite declared uncompressed size in central directory to 64 bytes
    // while keeping the 65 MiB deflate stream intact -> streaming cap must still reject cleanly.
    let cd_pos = bomb_zip
        .windows(4)
        .position(|w| w == 0x0201_4b50u32.to_le_bytes())
        .expect("central directory header");
    bomb_zip[cd_pos + 24..cd_pos + 28].copy_from_slice(&64u32.to_le_bytes());
    let forged_err = import_fadein(&bomb_zip).expect_err("forged-header zip bomb must be rejected");
    assert!(
        forged_err.to_lowercase().contains("limit") || forged_err.to_lowercase().contains("size"),
        "expected streaming size limit error, got: {forged_err}"
    );
}

#[test]
fn fadein_osf_covers_dual_markers_inline_attrs_notes_synopses_and_title_variants() {
    use folio_core::{BlockFlags, import_osf_xml};

    let osf = r#"<?xml version="1.0" encoding="UTF-8"?>
<document type="Open Screenplay Format document" version="40">
  <titlepage>
    <content>
      <para><style basestylename="Title"/>HARBOR</para>
      <para><style basestylename="Subtitle"/>Act One</para>
      <para><style basestylename="Draft"/>Second Draft</para>
      <para>Trailing unlabeled subtitle ignored when labeled fields exist</para>
      <para><style basestylename="Action"/>   </para>
      <author>   </author>
      <author>A. Writer</author>
    </content>
  </titlepage>
  <paragraphs>
    <synopsis>   </synopsis>
    <synopsis>Opening synopsis attaches forward</synopsis>
    <para synopsis=""><style basestylename="Character"/>MARA</para>
    <para><style basestylename="Dialogue"/>Single turn zero.</para>
    <para><style basestylename="Character" dual="0"/>ZERO</para>
    <para><style basestylename="Dialogue"/>Not dual after prior non-dual turn.</para>
    <para><style basestylename="Character" dual="false"/>ELIAS</para>
    <para><style basestylename="Dialogue"/>Single turn false.</para>
    <para><style basestylename="Character" dual="no"/>SORA</para>
    <para><style basestylename="Dialogue"/>Single turn no.</para>
    <para><style basestylename="Character" dual="1"/>LEFTY</para>
    <para><style basestylename="Dialogue"/>Left paired with explicit two.</para>
    <para><style basestylename="Synopsis"/>Mid-pair synopsis</para>
    <para><style basestylename="Character" dual="2"/>RIGHTY</para>
    <para><style basestylename="Dialogue"/>Right explicit two.</para>
    <para><style basestylename="Note"/>Check prop continuity</para>
    <scriptnote author="Jade">Trim beat</scriptnote>
    <para><style basestylename="Character"/>SOLO</para>
    <para><style basestylename="Dialogue"/>Paired with right keyword.</para>
    <para><style basestylename="Character" dual="right"/>ECHO</para>
    <para><style basestylename="Dialogue"/>Right keyword.</para>
    <para><style basestylename="Action">ignored style body</style><text bold="1">B</text> <text i="1">I</text> <text u="1">U</text><scriptnote author="Sam">Inline note</scriptnote></para>
    <para><style basestylename="Action"/>  Unwrapped plain action  </para>
  </paragraphs>
</document>"#;

    let doc = import_osf_xml(osf).expect("import rich OSF");
    doc.check_invariants();
    let meta = doc.document_metadata().expect("metadata from titlepage");
    assert_eq!(meta.title, "HARBOR");
    assert_eq!(meta.subtitle, "Act One");
    assert_eq!(meta.draft, "Second Draft");
    assert_eq!(meta.author, "A. Writer");
    assert!(meta.contact.is_empty(), "unlabeled title para must not overwrite labeled titlepage");

    // Block 1 (MARA) received only the non-empty opening synopsis (empty synopsis="" ignored) and is NOT dual.
    assert!(!doc.block(1).data.is_dual_character());
    assert_eq!(doc.block_annotations_or_empty(doc.block(1).id).comments().len(), 1);
    assert!(doc
        .block_annotations_or_empty(doc.block(1).id)
        .comments()
        .iter()
        .any(|c| c.flags == BlockFlags::SYNOPSIS && c.text == "Opening synopsis attaches forward"));
    // ZERO (dual="0" right after non-dual MARA), ELIAS (dual="false"), and SORA (dual="no") are NOT dual.
    for name in ["ZERO", "ELIAS", "SORA"] {
        let idx = (0..doc.block_count())
            .find(|&i| doc.block_text(i) == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert!(!doc.block(idx).data.is_dual_character(), "{name} must not be dual");
    }
    // LEFTY (dual="1" followed by RIGHTY dual="2") is left (dual=false); RIGHTY is right (dual=true).
    let lefty_idx = (0..doc.block_count())
        .find(|&i| doc.block_text(i) == "LEFTY")
        .expect("LEFTY");
    let righty_idx = (0..doc.block_count())
        .find(|&i| doc.block_text(i) == "RIGHTY")
        .expect("RIGHTY");
    assert!(!doc.block(lefty_idx).data.is_dual_character());
    assert!(doc.block(righty_idx).data.is_dual_character());
    // ECHO (dual="right") is right (dual=true).
    let echo_idx = (0..doc.block_count())
        .find(|&i| doc.block_text(i) == "ECHO")
        .expect("ECHO");
    assert!(doc.block(echo_idx).data.is_dual_character());

    // Inline bold/italic/underline + preserved space between <text> nodes + inline scriptnote.
    let styled_idx = (0..doc.block_count())
        .find(|&i| doc.block_text(i).contains("**B**"))
        .expect("styled action");
    assert_eq!(doc.block_text(styled_idx), "**B** *I* <u>U</u>");
    assert_eq!(
        doc.block_annotations_or_empty(doc.block(styled_idx).id).comments().len(),
        1,
        "<style> text body must not be collected as a critique comment"
    );
    assert!(doc
        .block_annotations_or_empty(doc.block(styled_idx).id)
        .comments()
        .iter()
        .any(|c| c.text == "Inline note" && c.author.as_deref() == Some("Sam")));
    // Unwrapped plain action is trimmed.
    assert_eq!(doc.block_text(doc.block_count() - 1), "Unwrapped plain action");

    // Mid-pair synopsis, Note para, and top-level scriptnote attached cleanly.
    let all_comments: Vec<String> = (0..doc.block_count())
        .flat_map(|i| {
            doc.block_annotations_or_empty(doc.block(i).id)
                .comments()
                .iter()
                .map(|c| c.text.to_string())
        })
        .collect();
    assert!(all_comments.iter().any(|s| s == "Mid-pair synopsis"));
    assert!(all_comments.iter().any(|s| s == "Check prop continuity"));
    assert!(all_comments.iter().any(|s| s == "Trim beat"));
}

#[test]
fn fadein_osf_unlabeled_titlepage_orphan_note_and_commented_zip() {
    use folio_core::import_osf_xml;

    // Unlabeled titlepage paragraphs populate title/credit/author/contact and note-only doc emits fallback block.
    let unlabeled_and_orphan_note = r#"<document>
  <titlepage>
    <para>NIGHT HARBOR</para>
    <para>written by</para>
    <para>Jade</para>
    <para>555-0100</para>
  </titlepage>
  <paragraphs>
    <note author="Ed">Orphan note only</note>
  </paragraphs>
</document>"#;
    let doc2 = import_osf_xml(unlabeled_and_orphan_note).expect("unlabeled titlepage + orphan note");
    let meta2 = doc2.document_metadata().expect("unlabeled metadata");
    assert_eq!(meta2.title, "NIGHT HARBOR");
    assert_eq!(meta2.credit, "written by");
    assert_eq!(meta2.author, "Jade");
    assert_eq!(meta2.contact, "555-0100");
    assert_eq!(doc2.block_count(), 2);
    assert_eq!(
        doc2.block_annotations_or_empty(doc2.block(1).id).comments()[0].text,
        "Orphan note only"
    );

    // Valid ZIP with a 24-byte trailing archive comment exercises backward EOCD scanning.
    let mut commented_zip = build_test_zip(&[("document.xml", SAMPLE_OSF_XML.as_bytes())], 8, false);
    let eocd_comment_len_pos = commented_zip.len() - 2;
    commented_zip[eocd_comment_len_pos..].copy_from_slice(&24u16.to_le_bytes());
    commented_zip.extend_from_slice(b"trailing zip comment txt");
    let from_commented = import_fadein(&commented_zip).expect("ZIP with trailing comment");
    assert!(from_commented.block_count() >= 5);
}

#[test]
fn fdx_export_emits_page_layout_and_element_settings_with_positive_margins() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(DocumentMetadata {
            title: "THE GLASS OBSERVATORY".into(),
            credit: "Written by".into(),
            author: "Jade Vance".into(),
            draft: "Second Draft".into(),
            date: "December 2026".into(),
            contact: "jade@example.com".into(),
            ..DocumentMetadata::default()
        }),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - NIGHT"),
        BlockData::script(ScriptElementKind::Action, "Rain lashes the window."),
    ]);

    let xml = export_fdx(&doc, true);
    assert!(
        xml.contains("<PageLayout "),
        "FDX export must include <PageLayout> so Fade In does not compute negative margins"
    );
    for element_type in [
        "General",
        "Scene Heading",
        "Action",
        "Character",
        "Parenthetical",
        "Dialogue",
        "Transition",
        "Shot",
    ] {
        let marker = format!("<ElementSettings Type=\"{element_type}\">");
        assert!(
            xml.contains(&marker),
            "FDX export missing standard element settings for {element_type}"
        );
    }
    assert!(
        xml.contains("LeftIndent=\"1.50\" RightIndent=\"7.50\""),
        "FDX element settings must use positive Final Draft inch indents"
    );
    assert!(
        xml.contains("<Behavior PaginateAs=\"Scene Heading\" ReturnKey=\"Action\" Shortcut=\"7\"/>"),
        "FDX Shot element settings must paginate as Scene Heading"
    );
    assert!(
        xml.contains("<Behavior PaginateAs=\"Action\" ReturnKey=\"Action\" Shortcut=\"2\"/>"),
        "FDX Action element settings must paginate as Action"
    );
    assert!(
        xml.contains("<Paragraph Alignment=\"Center\" LeftIndent=\"1.50\" RightIndent=\"7.50\" Label=\"Title\">"),
        "FDX title page paragraphs must specify positive left/right indents"
    );

    let reimported = import_fdx(&xml).expect("FDX with layout and settings must reimport cleanly");
    reimported.check_invariants();
    assert_eq!(reimported.document_metadata(), doc.document_metadata());
    assert_eq!(reimported.block_count(), doc.block_count());
}

#[test]
fn fdx_imports_fadein_unlabeled_title_page_with_draft_date_and_contact() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<FinalDraft DocumentType="Script" Template="No" Version="2">
  <Content>
    <Paragraph Type="Scene Heading">
      <Text>INT. HARBOR DINER - NIGHT</Text>
    </Paragraph>
  </Content>
  <TitlePage>
    <Content>
      <Paragraph SpaceBefore="0" Spacing="1.0" StartsNewPage="No" Alignment="Center" RightIndent="7.50" LeftIndent="1.0">
        <Text>THE GLASS OBSERVATORY</Text>
      </Paragraph>
      <Paragraph SpaceBefore="0" Spacing="1.0" StartsNewPage="No" Alignment="Center" RightIndent="7.50" LeftIndent="1.0">
        <Text>Written by</Text>
      </Paragraph>
      <Paragraph SpaceBefore="0" Spacing="1.0" StartsNewPage="No" Alignment="Center" RightIndent="7.50" LeftIndent="1.0">
        <Text>Jade Vance</Text>
      </Paragraph>
      <Paragraph Alignment="Left" SpaceBefore="0" Spacing="1.0" StartsNewPage="No" RightIndent="7.50" LeftIndent="1.0">
        <Text>Second Draft</Text>
      </Paragraph>
      <Paragraph Alignment="Left" SpaceBefore="0" Spacing="1.0" StartsNewPage="No" RightIndent="7.50" LeftIndent="1.0">
        <Text>December 2026</Text>
      </Paragraph>
      <Paragraph Alignment="Left" SpaceBefore="0" Spacing="1.0" StartsNewPage="No" RightIndent="7.50" LeftIndent="1.0">
        <Text>jade@example.com</Text>
      </Paragraph>
    </Content>
  </TitlePage>
</FinalDraft>"#;

    let doc = import_fdx(xml).expect("Fade In FDX must parse");
    doc.check_invariants();
    let meta = doc.document_metadata().expect("metadata from Fade In FDX title page");
    assert_eq!(meta.title, "THE GLASS OBSERVATORY");
    assert_eq!(meta.credit, "Written by");
    assert_eq!(meta.author, "Jade Vance");
    assert_eq!(meta.draft, "Second Draft");
    assert_eq!(meta.date, "December 2026");
    assert_eq!(meta.contact, "jade@example.com");
}

#[test]
fn fadein_osf_imports_real_fadein_5_fountain_saved_schema() {
    let xml = r##"<?xml version="1.0" encoding="UTF-8"?>
<document type="Open Screenplay Format document" version="50">
  <paragraphs>
    <para synopsis="Mara checks the harbor azimuth before the storm hits." synopsis_color="#40A0FF">
      <style basestyle="Scene Heading"/>
      <text>INT. HARBOR DINER - NIGHT</text>
    </para>
    <para>
      <style basestyle="Action"/>
      <text>Rain lashes the </text>
      <text bold="1">neon</text>
      <text> sign &amp; </text>
      <text italic="1">fog</text>
      <text> curls past the </text>
      <text underline="1">glass</text>
      <text> window.</text>
    </para>
    <para>
      <style basestyle="Character"/>
      <text>MARA (V.O.)</text>
    </para>
    <para>
      <style basestyle="Parenthetical"/>
      <text>quietly</text>
    </para>
    <para>
      <style basestyle="Dialogue"/>
      <text>Check the </text>
      <text italic="1">azimuth</text>
      <text> log.</text>
    </para>
    <para note="Verify magnetic declination for winter.">
      <style basestyle="Action"/>
      <text>The needle twitches toward true north.</text>
    </para>
    <para>
      <style basestyle="Character" dualdialogue="1"/>
      <text>ELIOT</text>
    </para>
    <para>
      <style basestyle="Dialogue"/>
      <text>The shutter relay was locked out.</text>
    </para>
    <para>
      <style basestyle="Character"/>
      <text>MARA</text>
    </para>
    <para>
      <style basestyle="Parenthetical"/>
      <text>overlapping</text>
    </para>
    <para>
      <style basestyle="Dialogue"/>
      <text>I checked the manual log twice.</text>
    </para>
    <para>
      <style basestyle="Transition"/>
      <text>SMASH CUT TO:</text>
    </para>
    <para>
      <style name="Normal Text" builtin="1" builtin_index="0" font="DejaVu Sans Mono" size="12"/>
      <text></text>
    </para>
  </paragraphs>
  <titlepage>
    <para><style basestyle="Normal Text"/><text></text></para>
    <para bookmark="Title">
      <style basestyle="Normal Text" align="center"/>
      <text underline="1">THE GLASS OBSERVATORY</text>
    </para>
    <para>
      <style basestyle="Normal Text" align="center"/>
      <text>Written by</text>
    </para>
    <para bookmark="Author">
      <style basestyle="Normal Text" align="center"/>
      <text>Jade Vance</text>
    </para>
    <para bookmark="Copyright">
      <style basestyle="Normal Text"/>
      <text>Copyright (c) 2026</text>
    </para>
    <para bookmark="Draft">
      <style basestyle="Normal Text"/>
      <text>December 2026</text>
    </para>
    <para bookmark="Contact">
      <style basestyle="Normal Text"/>
      <text>jade@example.com</text>
    </para>
  </titlepage>
</document>"##;

    let doc = import_osf_xml(xml).expect("Fade In 5.0.15 Fountain-saved document.xml must parse");
    doc.check_invariants();

    let meta = doc.document_metadata().expect("metadata from Fade In titlepage");
    assert_eq!(meta.title, "THE GLASS OBSERVATORY");
    assert_eq!(meta.credit, "Written by");
    assert_eq!(meta.author, "Jade Vance");
    assert_eq!(meta.date, "December 2026");
    assert_eq!(meta.contact, "jade@example.com");

    // Metadata + 12 real script paragraphs (trailing empty Normal Text sentinel dropped).
    assert_eq!(doc.block_count(), 13);
    assert_eq!(
        doc.block(1).data,
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR DINER - NIGHT")
    );
    assert_eq!(
        doc.block_annotations_at(1).comments()[0].text.to_string(),
        "Mara checks the harbor azimuth before the storm hits."
    );
    assert_eq!(
        doc.block(2).data,
        BlockData::script(
            ScriptElementKind::Action,
            "Rain lashes the **neon** sign & *fog* curls past the <u>glass</u> window."
        )
    );
    assert_eq!(
        doc.block(4).data,
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)")
    );
    let note_ann = doc.block_annotations_at(6);
    assert!(note_ann.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(
        note_ann.comments()[0].text.to_string(),
        "Verify magnetic declination for winter."
    );
    assert_eq!(
        doc.block(7).data,
        BlockData::script(ScriptElementKind::Character, "ELIOT")
    );
    assert!(!doc.block(7).data.is_dual_character());
    assert_eq!(
        doc.block(9).data,
        BlockData::script_dual_character("MARA")
    );
    assert_eq!(
        doc.block(10).data,
        BlockData::script(ScriptElementKind::Parenthetical, "(overlapping)")
    );
    assert_eq!(
        doc.block(12).data,
        BlockData::script(ScriptElementKind::Transition, "SMASH CUT TO:")
    );
}

#[test]
fn fadein_osf_imports_real_fadein_5_fdx_saved_schema() {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<document type="Open Screenplay Format document" version="50">
  <paragraphs>
    <para>
      <style basestyle="Scene Heading"/>
      <text>INT. HARBOR DINER - NIGHT</text>
    </para>
    <para>
      <style basestyle="Shot"/>
      <text>CLOSE ON THE BRASS COMPASS</text>
    </para>
    <para note="Verify magnetic declination for winter.">
      <style basestyle="Action"/>
      <text>The needle twitches toward true north.</text>
    </para>
    <para>
      <style basestyle="Character" dualdialogue="1"/>
      <text>ELIOT</text>
    </para>
    <para>
      <style basestyle="Dialogue"/>
      <text>The shutter relay was locked out.</text>
    </para>
    <para>
      <style basestyle="Character" dualdialogue="1"/>
      <text>MARA</text>
    </para>
    <para>
      <style basestyle="Parenthetical"/>
      <text>overlapping</text>
    </para>
    <para>
      <style basestyle="Dialogue"/>
      <text>I checked the manual log twice.</text>
    </para>
  </paragraphs>
  <titlepage>
    <para>
      <style basestyle="(Title Page Text)" align="center"/>
      <text>THE GLASS OBSERVATORY</text>
    </para>
    <para>
      <style basestyle="(Title Page Text)" align="center"/>
      <text>Written by</text>
    </para>
    <para>
      <style basestyle="(Title Page Text)" align="center"/>
      <text>Jade Vance</text>
    </para>
    <para>
      <style basestyle="(Title Page Text)"/>
      <text>Second Draft</text>
    </para>
    <para>
      <style basestyle="(Title Page Text)"/>
      <text>December 2026</text>
    </para>
    <para>
      <style basestyle="(Title Page Text)"/>
      <text>jade@example.com</text>
    </para>
  </titlepage>
</document>"#;

    let doc = import_osf_xml(xml).expect("Fade In 5.0.15 FDX-saved document.xml must parse");
    doc.check_invariants();

    let meta = doc.document_metadata().expect("metadata from Fade In FDX titlepage");
    assert_eq!(meta.title, "THE GLASS OBSERVATORY");
    assert_eq!(meta.credit, "Written by");
    assert_eq!(meta.author, "Jade Vance");
    assert_eq!(meta.draft, "Second Draft");
    assert_eq!(meta.date, "December 2026");
    assert_eq!(meta.contact, "jade@example.com");

    assert_eq!(
        doc.block(2).data,
        BlockData::script(ScriptElementKind::Shot, "CLOSE ON THE BRASS COMPASS")
    );
    assert_eq!(
        doc.block_annotations_at(3).comments()[0].text.to_string(),
        "Verify magnetic declination for winter."
    );
    assert_eq!(
        doc.block(4).data,
        BlockData::script(ScriptElementKind::Character, "ELIOT")
    );
    assert!(!doc.block(4).data.is_dual_character());
    assert_eq!(
        doc.block(6).data,
        BlockData::script_dual_character("MARA")
    );
    assert_eq!(
        doc.block(7).data,
        BlockData::script(ScriptElementKind::Parenthetical, "(overlapping)")
    );
}

#[test]
fn fountain_export_attaches_single_line_critique_notes_inline_and_preserves_multiline_notes() {
    let mut act = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "The needle twitches toward true north.",
    ));
    act.annotations.push_comment(BlockComment::new(
        BlockFlags::CRITIQUE,
        "Verify magnetic declination for winter.",
    ));

    let mut par = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Parenthetical,
        "(quietly)",
    ));
    par.annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Keep short"));

    let mut multi = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "Rain beats the glass.",
    ));
    multi.annotations.push_comment(BlockComment::new(
        BlockFlags::CRITIQUE,
        "Line one\nLine two",
    ));

    let doc = DocumentBuffer::from_annotated_blocks(vec![
        act,
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "ELIOT")),
        par,
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Dialogue,
            "The shutter relay was locked out.",
        )),
        multi,
    ]);

    let out = export_fountain(&doc);
    assert!(
        out.contains(
            "The needle twitches toward true north. [[Verify magnetic declination for winter.]]\n\nELIOT\n(quietly) [[Keep short]]\nThe shutter relay was locked out."
        ),
        "single-line critique notes must sit inline on their owning block, got:\n{out}"
    );
    assert!(
        out.contains("Rain beats the glass.\n\n[[Line one\nLine two]]"),
        "multi-line critique notes must remain standalone blocks, got:\n{out}"
    );

    let reimported = import_fountain(&out);
    reimported.check_invariants();
    assert_eq!(reimported.block_count(), 5);
    assert_eq!(
        reimported.block_annotations_at(0).comments()[0].text.to_string(),
        "Verify magnetic declination for winter."
    );
    assert!(reimported.block_annotations_at(1).comments().is_empty());
    assert_eq!(
        reimported.block_annotations_at(2).comments()[0].text.to_string(),
        "Keep short"
    );
    assert_eq!(
        reimported.block(3).data,
        BlockData::script(
            ScriptElementKind::Dialogue,
            "The shutter relay was locked out."
        )
    );
    assert_eq!(
        reimported.block_annotations_at(4).comments()[0].text.to_string(),
        "Line one\nLine two"
    );
}

#[test]
fn script_io_title_page_classification_and_inline_edge_cases() {
    // Unlabeled FDX title page exercises numeric date, draft keywords (revision/polish/shooting script),
    // copyright/email rejection, and malformed numeric dates falling back to contact.
    let fdx_cases = [
        ("Revision 2", "2026-12-12", "draft@example.com", "Revision 2", "2026-12-12", "draft@example.com"),
        ("Shooting Script", "12/11/2026", "Agency", "Shooting Script", "12/11/2026", "Agency"),
        ("Final Polish", "Jan 2026", "Office", "Final Polish", "Jan 2026", "Office"),
        ("Blue Draft", "12.11.2026", "Studio", "Blue Draft", "12.11.2026", "Studio"),
        ("NoMatch", "January", "Room 2026", "", "", "NoMatch\nJanuary\nRoom 2026"),
        ("Copyright Dec 2026", "(c) Dec 2026", "jan@2026.com", "", "", "Copyright Dec 2026\n(c) Dec 2026\njan@2026.com"),
        ("Jan 02026", "Jan 202x", "1-2-34567", "", "", "Jan 02026\nJan 202x\n1-2-34567"),
        ("1--3", "a-b-c", "Jan 1800", "", "", "1--3\na-b-c\nJan 1800"),
    ];
    for (f1, f2, f3, exp_draft, exp_date, exp_contact) in fdx_cases {
        let xml = format!(
            "<FinalDraft><Content><Paragraph Type=\"Action\"><Text>Hi</Text></Paragraph></Content>\
             <TitlePage><Content>\
               <Paragraph><Text>TITLE</Text></Paragraph>\
               <Paragraph><Text>Author</Text></Paragraph>\
               <Paragraph><Text>{f1}</Text></Paragraph>\
               <Paragraph><Text>{f2}</Text></Paragraph>\
               <Paragraph><Text>{f3}</Text></Paragraph>\
             </Content></TitlePage></FinalDraft>"
        );
        let parsed = import_fdx(&xml).expect("unlabeled FDX title page");
        let meta = parsed.document_metadata().expect("metadata");
        assert_eq!(meta.draft, exp_draft, "draft mismatch for ({f1}, {f2}, {f3})");
        assert_eq!(meta.date, exp_date, "date mismatch for ({f1}, {f2}, {f3})");
        assert_eq!(meta.contact, exp_contact, "contact mismatch for ({f1}, {f2}, {f3})");
    }

    // FDX inline underline boundary guards: single `_solo_`, double underscores, trailing double underscore, and nested `<u>`.
    let fdx_u = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "_solo_"),
        BlockData::script(ScriptElementKind::Action, "__,__"),
        BlockData::script(ScriptElementKind::Action, "_x__"),
        BlockData::script(ScriptElementKind::Action, "__x_"),
        BlockData::script(ScriptElementKind::Action, "_<u>y</u>_"),
    ]);
    let xml_u = export_fdx(&fdx_u, false);
    assert!(xml_u.contains("<Text Style=\"Underline\">solo</Text>"));
    assert!(xml_u.contains("<Text>__,__</Text>"));
    assert!(xml_u.contains("<Text>_x__</Text>"));
    assert!(xml_u.contains("<Text>__x_</Text>"));
    assert!(xml_u.contains("<Text Style=\"Underline\">y</Text>"));
    let re_u = import_fdx(&xml_u).expect("reimport FDX underline edges");
    assert_eq!(export_fdx(&re_u, false), xml_u);

    // Fade In OSF edge cases: partial parens wrapped, trailing single dualdialogue="1" speaker,
    // centered non-credit/second credit/non-centered credit, and Draft vs Date bookmark rules.
    let osf = r#"<document>
      <titlepage>
        <para bookmark="Title"><style basestyle="Normal Text" align="center"/><text>SCRIPT</text></para>
        <para><style basestyle="Normal Text" align="center"/><text>A Quiet Drama</text></para>
        <para><style basestyle="Normal Text"/><text>Written by Ignored</text></para>
        <para><style basestyle="Normal Text" align="center"/><text>Written by First</text></para>
        <para><style basestyle="Normal Text" align="center"/><text>Directed by Second</text></para>
        <para bookmark="Date"><style basestyle="Normal Text"/><text>2026-01-01</text></para>
        <para bookmark="Draft"><style basestyle="Normal Text"/><text>December 2026</text></para>
      </titlepage>
      <paragraphs>
        <para><style basestyle="Character"/><text>ELIOT</text></para>
        <para><style basestyle="Parenthetical"/><text>(half</text></para>
        <para><style basestyle="Parenthetical"/><text>half)</text></para>
        <para><style basestyle="Dialogue"/><text>Left.</text></para>
        <para><style basestyle="Character" dualdialogue="1"/><text>MARA</text></para>
        <para><style basestyle="Dialogue"/><text>Right last speaker.</text></para>
        <para><style basestyle="Action"/><text>End.</text></para>
      </paragraphs>
    </document>"#;
    let doc_osf = import_osf_xml(osf).expect("OSF edge cases");
    let meta_osf = doc_osf.document_metadata().expect("OSF metadata");
    assert_eq!(meta_osf.credit, "Written by First");
    assert_eq!(meta_osf.date, "2026-01-01");
    assert_eq!(meta_osf.draft, "December 2026");
    assert_eq!(
        doc_osf.block(2).data,
        BlockData::script(ScriptElementKind::Parenthetical, "((half)")
    );
    assert_eq!(
        doc_osf.block(3).data,
        BlockData::script(ScriptElementKind::Parenthetical, "(half))")
    );
    assert!(doc_osf.block(5).data.is_dual_character());

    // Non-bookmark Draft containing a date stays in `draft`, not `date`.
    let osf_non_bm = r#"<document>
      <titlepage><para><style basestylename="Draft"/><text>December 2026</text></para></titlepage>
      <paragraphs><para><style basestyle="Action"/><text>Hi</text></para></paragraphs>
    </document>"#;
    let doc_nbm = import_osf_xml(osf_non_bm).expect("non-bookmark Draft");
    assert_eq!(doc_nbm.document_metadata().expect("meta").draft, "December 2026");
    assert_eq!(doc_nbm.document_metadata().expect("meta").date, "");
}

#[test]
fn fountain_and_markdown_edge_cases_cover_orphans_underlines_and_multiline_blocks() {
    // Whitespace-only metadata must not emit a leading blank line.
    let ws_meta = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(DocumentMetadata {
            title: "   ".into(),
            ..DocumentMetadata::default()
        }),
        BlockData::script(ScriptElementKind::Action, "Hello."),
    ]);
    assert_eq!(export_fountain(&ws_meta), "Hello.\n");

    // Textless document with only orphan synopsis + critique comments emits and re-imports cleanly.
    let mut orphan = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, ""));
    orphan
        .annotations
        .push_comment(BlockComment::new(BlockFlags::TODO, "Ignored todo"));
    orphan
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "   "));
    orphan
        .annotations
        .push_comment(BlockComment::new(BlockFlags::SYNOPSIS, "Orphan syn"));
    orphan
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Orphan note"));
    let orphan_doc = DocumentBuffer::from_annotated_blocks(vec![orphan]);
    let orphan_f = export_fountain(&orphan_doc);
    assert_eq!(orphan_f, "= Orphan syn\n\n[[Orphan note]]\n");

    // Textless block beside a text-bearing block folds only non-empty SYNOPSIS/CRITIQUE, not TODO.
    let mut empty_side = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, ""));
    empty_side
        .annotations
        .push_comment(BlockComment::new(BlockFlags::TODO, "Skip todo"));
    empty_side
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "   "));
    empty_side
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Keep note"));
    let mut ch_multi = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "MARA"));
    ch_multi
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "   "));
    ch_multi
        .annotations
        .push_comment(BlockComment::new(BlockFlags::CRITIQUE, "Line A\nLine B"));
    let mixed = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "First.")),
        empty_side,
        ch_multi,
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Dialogue, "Hi.")),
    ]);
    let mixed_f = export_fountain(&mixed);
    assert!(mixed_f.contains("First. [[Keep note]]"));
    assert!(!mixed_f.contains("Skip todo"));
    assert!(mixed_f.contains("@MARA\n\n[[Line A\nLine B]]\n\nHi."));

    // Fountain HTML-underline export & underscore-underline import boundaries.
    let ul_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "<u>good</u> <u>a_b</u> <u></u> <u>ab <u>abcd",
    )]);
    let ul_out = export_fountain(&ul_doc);
    assert_eq!(ul_out, "_good_ <u>a_b</u> <u></u> <u>ab <u>abcd\n");

    let ul_in = import_fountain(
        "_good_ foo_bar_baz __dbl__ _ lead_ _trail _ _a<b_ _a>b_ _ok_x\n",
    );
    assert_eq!(
        ul_in.block_text(0),
        "<u>good</u> foo_bar_baz __dbl__ _ lead_ _trail _ _a<b_ _a>b_ _ok_x"
    );

    // Single-line Quote canonicalization and multi-line/empty Latex Markdown round-trip.
    let md_doc = DocumentBuffer::from_blocks(vec![
        BlockData::quote("Line one\nLine two"),
        BlockData::latex("x = 1\ny = 2"),
        BlockData::latex(""),
    ]);
    let md = md_doc.to_markdown();
    assert!(md.contains("> Line one Line two"));
    assert!(md.contains("$$\nx = 1\ny = 2\n$$"));
    assert!(md.contains("$$\n$$"));
    let md_re = DocumentBuffer::from_markdown(&md);
    assert_eq!(md_re.block(0).data, BlockData::quote("Line one Line two"));
    assert_eq!(md_re.block(1).data, BlockData::latex("x = 1\ny = 2"));
    assert_eq!(md_re.block(2).data, BlockData::latex(""));
}

#[test]
fn regression_fountain_and_fdx_stay_linear_on_repeated_unclosed_openers() {
    use std::time::{Duration, Instant};

    // 1. Repeated unclosed `<u>` (and single trailing `</u>`) in Fountain export and FDX export.
    let n = 6_000;
    let unclosed_u = "<u>".repeat(n);
    let single_close_u = format!("{}ok</u>", "<u>".repeat(n));
    for (label, payload) in [("unclosed_u", &unclosed_u), ("single_close_u", &single_close_u)] {
        let doc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Action,
            payload.as_str(),
        )]);
        let t0 = Instant::now();
        let fountain = export_fountain(&doc);
        let f_elapsed = t0.elapsed();
        assert!(
            f_elapsed < Duration::from_millis(250),
            "export_fountain({label}) took {f_elapsed:?} (quadratic regression)"
        );
        if label == "single_close_u" {
            assert!(fountain.ends_with("_ok_\n"));
        }

        let t1 = Instant::now();
        let fdx = export_fdx(&doc, true);
        let x_elapsed = t1.elapsed();
        assert!(
            x_elapsed < Duration::from_millis(250),
            "export_fdx({label}) took {x_elapsed:?} (quadratic regression)"
        );
        if label == "single_close_u" {
            assert!(fdx.contains("Style=\"Underline\">ok</Text>"));
        }
    }

    // 2. Thousands of unclosed standalone `[[` note lines in Fountain import.
    let mut script = String::new();
    for i in 0..4_000 {
        script.push_str("[[unclosed note ");
        script.push_str(&i.to_string());
        script.push('\n');
    }
    let t2 = Instant::now();
    let imported = import_fountain(&script);
    let i_elapsed = t2.elapsed();
    assert!(
        i_elapsed < Duration::from_millis(250),
        "import_fountain(unclosed notes) took {i_elapsed:?} (quadratic regression)"
    );
    assert_eq!(imported.block_count(), 4_000);
}

#[test]
fn regression_fdx_nested_underline_underscore_boundaries_whitespace_padding_and_xml_controls() {
    use folio_core::{InlineKind, parse_inlines};

    // 1. Combined underline styles must round-trip FDX -> Markdown -> FDX without literal asterisks.
    let combined_fdx = r#"<?xml version="1.0" encoding="UTF-8"?>
<FinalDraft DocumentType="Script" Template="No" Version="5">
  <Content>
    <Paragraph Type="Action">
      <Text Style="Bold+Underline">Hi</Text>
      <Text> </Text>
      <Text Style="Italic+Underline">Mid</Text>
      <Text> </Text>
      <Text Style="Bold+Italic+Underline">All</Text>
    </Paragraph>
  </Content>
</FinalDraft>"#;
    let imported = import_fdx(combined_fdx).expect("combined underline FDX parses");
    imported.check_invariants();
    let exported = export_fdx(&imported, false);
    assert!(
        exported.contains("<Text Style=\"Bold+Underline\">Hi</Text>"),
        "Bold+Underline lost on export:\n{exported}"
    );
    assert!(
        exported.contains("<Text Style=\"Italic+Underline\">Mid</Text>"),
        "Italic+Underline lost on export:\n{exported}"
    );
    assert!(
        exported.contains("<Text Style=\"Bold+Italic+Underline\">All</Text>"),
        "Bold+Italic+Underline lost on export:\n{exported}"
    );
    let reimported = import_fdx(&exported).expect("reimported combined styles parse");
    assert_eq!(reimported.block(0).data, imported.block(0).data);

    // 2. Snake-case identifiers must not be corrupted by unguarded `_..._` matching.
    let snake_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "ACTION_SCENE_ONE and foo_bar_baz."),
    ]);
    let snake_xml = export_fdx(&snake_doc, false);
    assert!(
        snake_xml.contains("<Text>ACTION_SCENE_ONE and foo_bar_baz.</Text>"),
        "snake_case text corrupted on FDX export:\n{snake_xml}"
    );
    assert!(!snake_xml.contains("Style=\"Underline\""));

    // 3. Whitespace-padded styled runs on FDX import must move outer spaces outside delimiters
    //    so parse_inlines renders them as formatted spans instead of literal asterisks.
    let padded_fdx = r#"<?xml version="1.0" encoding="UTF-8"?>
<FinalDraft DocumentType="Script" Template="No" Version="5">
  <Content>
    <Paragraph Type="Action">
      <Text Style="Italic">hello </Text>
      <Text>world</Text>
      <Text Style="Bold">  </Text>
      <Text Style="Bold+Underline"> Hi </Text>
    </Paragraph>
  </Content>
</FinalDraft>"#;
    let padded_doc = import_fdx(padded_fdx).expect("padded FDX parses");
    let padded_text = padded_doc.block_text(0);
    assert_eq!(padded_text, "*hello* world   <u>**Hi**</u> ");
    let spans = parse_inlines(&padded_text, 0);
    assert!(
        spans.iter().any(|s| s.kind == InlineKind::Emphasis && &padded_text[s.content_range.clone()] == "hello"),
        "imported italic run must parse cleanly in parse_inlines: {padded_text:?}"
    );

    // 4. Illegal XML 1.0 control characters and non-characters must be stripped on export.
    let mut act = AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "Clean\x00\x07\x0B\x0C\x1F\u{FFFE}\u{FFFF}\ttext",
    ));
    act.annotations.push_comment(BlockComment::new(
        BlockFlags::CRITIQUE,
        "Note\x01\x08\u{FFFF}ok",
    ));
    let ctrl_doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::document_metadata(DocumentMetadata {
            title: "Title\x00\x1B\u{FFFE}One".into(),
            ..DocumentMetadata::default()
        })),
        act,
    ]);
    let ctrl_xml = export_fdx(&ctrl_doc, true);
    for ch in ctrl_xml.chars() {
        let valid_xml10 = matches!(
            ch,
            '\t' | '\n' | '\r' | '\u{0020}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
        );
        assert!(
            valid_xml10,
            "export_fdx emitted illegal XML 1.0 scalar U+{:04X}",
            ch as u32
        );
    }
    assert!(ctrl_xml.contains("<Text>Clean\ttext</Text>"));
    assert!(ctrl_xml.contains("<Text>Noteok</Text>"));
    assert!(ctrl_xml.contains("<Text>TitleOne</Text>"));
    assert!(import_fdx(&ctrl_xml).is_ok());
}

#[test]
fn regression_fol_euff_fdx_nested_inline_whitespace_reaches_one_step_fixed_point() {
    for sample in ["*_0_ >*", "*A _>_>*", "<u>foo *bar* baz</u>"] {
        let doc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::SceneHeading,
            sample,
        )]);
        let pass1 = export_fdx(&doc, false);
        let reimported = import_fdx(&pass1).expect("reimport pass1 FDX");
        let pass2 = export_fdx(&reimported, false);
        assert_eq!(
            pass1, pass2,
            "FDX export -> import -> export must reach a 1-step fixed point for {sample:?}"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 48),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn proptest_fdx_export_emits_only_valid_xml10_chars_and_reimports(
        raw in "[A-Za-z0-9 _*<>\\x00-\\x1f\\u{FFFE}\\u{FFFF}é]{0,64}"
    ) {
        let doc = DocumentBuffer::from_blocks(vec![
            BlockData::script(ScriptElementKind::Action, raw),
        ]);
        let xml = export_fdx(&doc, true);
        for ch in xml.chars() {
            let valid_xml10 = matches!(
                ch,
                '\t' | '\n' | '\r' | '\u{0020}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}'
            );
            prop_assert!(valid_xml10, "illegal XML 1.0 char U+{:04X}", ch as u32);
        }
        let reimported = import_fdx(&xml);
        prop_assert!(reimported.is_ok(), "exported FDX failed to parse: {reimported:?}");
    }
}
