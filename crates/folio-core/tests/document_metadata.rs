use folio_core::{
    BlockComment, BlockData, BlockFlags, BlockType, DocPos, DocumentBuffer, DocumentMetadata,
    DocumentMetadataField, parse_yaml_frontmatter, write_yaml_frontmatter,
};

#[test]
fn yaml_frontmatter_round_trips_all_core_fields_quotes_keywords_and_multiline_abstract() {
    let original = DocumentMetadata {
        title: "Typography: A \"Living\" Craft".into(),
        subtitle: "Notes on Knuth-Plass & Hanging Margins".into(),
        author: "Alexis Purslane".into(),
        affiliation: "Folio Research Lab".into(),
        email: "alexis@example.org".into(),
        orcid: "0000-0002-1825-0097".into(),
        website: "https://folio.example/writing".into(),
        date: "2026-12-11".into(),
        abstract_text: "First paragraph of the abstract.\n\nSecond paragraph with: colons & \"quotes\".".into(),
        keywords: "typography, knuth-plass, \"rust: ui\", marginalia".into(),
        credit: "Written by".into(),
        draft: "Second Draft".into(),
        contact: "Literary Desk\nagent@folio.example".into(),
        ..DocumentMetadata::default()
    };

    let mut yaml = String::new();
    write_yaml_frontmatter(&original, &mut yaml);
    assert!(yaml.starts_with("---\n"));
    assert!(yaml.ends_with("---"));
    assert!(yaml.contains("credit: Written by\n"));
    assert!(yaml.contains("draft: Second Draft\n"));
    assert!(yaml.contains("contact: |-\n  Literary Desk\n  agent@folio.example\n"));
    assert!(yaml.contains("abstract: |-\n"));

    let doc = DocumentBuffer::from_markdown(&format!("{yaml}\n\n# Heading\n\nBody text."));
    doc.check_invariants();
    assert!(doc.has_metadata_block());
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block(0).data, BlockData::document_metadata(original.clone()));
    assert_eq!(doc.block(0).word_count, 0, "metadata must not inflate prose word count");

    // Re-serialize to Markdown and re-parse losslessly.
    let exported = doc.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&exported);
    reloaded.check_invariants();
    assert_eq!(reloaded.block(0).data, BlockData::document_metadata(original));
    assert_eq!(reloaded.block(1).data, BlockData::heading(1, "Heading"));
    assert_eq!(reloaded.block(2).data, BlockData::text("Body text."));
}

#[test]
fn yaml_frontmatter_parses_block_lists_folded_scalars_empty_frontmatter_and_ignores_dividers() {
    // External Pandoc-style block list keywords and folded abstract.
    let external_md = "\
---
title: External Essay
institute: University of Nowhere
url: https://nowhere.edu
draft: true
keywords:
  - phenomenology
  - 'quoted''term'
abstract: >-
  Line one of abstract
  continues cleanly.
---

Opening paragraph.";
    let doc = DocumentBuffer::from_markdown(external_md);
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));
    let BlockData::DocumentMetadata(meta) = &doc.block(0).data else {
        panic!("expected DocumentMetadata at index 0");
    };
    assert_eq!(meta.title, "External Essay");
    assert_eq!(meta.affiliation, "University of Nowhere");
    assert_eq!(meta.website, "https://nowhere.edu");
    assert_eq!(meta.draft, "true");
    assert_eq!(meta.keywords, "phenomenology, quoted'term");
    assert_eq!(meta.abstract_text, "Line one of abstract continues cleanly.");

    // Draft date aliases (`draft date` and `draft_date`) map to `date`.
    let draft_date_alias = parse_yaml_frontmatter("title: Pilot\ndraft date: 2026-12-12")
        .expect("draft date alias");
    assert_eq!(draft_date_alias.title, "Pilot");
    assert_eq!(draft_date_alias.date, "2026-12-12");
    let draft_date_underscore = parse_yaml_frontmatter("draft_date: 2026-12-13")
        .expect("draft_date alias");
    assert_eq!(draft_date_underscore.date, "2026-12-13");

    // Empty frontmatter round-trips cleanly.
    let empty_doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(DocumentMetadata::default()),
        BlockData::text("Paragraph"),
    ]);
    let empty_md = empty_doc.to_markdown();
    assert!(empty_md.starts_with("---\n---\n\nParagraph"));
    let empty_reloaded = DocumentBuffer::from_markdown(&empty_md);
    assert_eq!(
        empty_reloaded.block(0).data,
        BlockData::document_metadata(DocumentMetadata::default())
    );

    // Ordinary thematic break `---` followed by prose is NOT misclassified as frontmatter.
    let divider_doc = DocumentBuffer::from_markdown("---\n\nJust prose.\n\n---");
    divider_doc.check_invariants();
    assert!(!divider_doc.has_metadata_block());
    assert_eq!(divider_doc.block(0).data, BlockData::Divider);
    assert_eq!(divider_doc.block(1).data, BlockData::text("Just prose."));
    assert_eq!(divider_doc.block(2).data, BlockData::Divider);

    // Non-YAML prose sandwiched directly between `---` lines is rejected by parse_yaml_frontmatter.
    assert!(parse_yaml_frontmatter("Just a plain sentence without mapping").is_none());
}

#[test]
fn document_metadata_enforces_singleton_invariant_across_insert_duplicate_load_and_json() {
    let meta_a = DocumentMetadata {
        title: "First".into(),
        ..DocumentMetadata::default()
    };
    let meta_b = DocumentMetadata {
        title: "Second".into(),
        ..DocumentMetadata::default()
    };

    // from_blocks drops duplicate metadata blocks.
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta_a.clone()),
        BlockData::text("Body"),
        BlockData::document_metadata(meta_b.clone()),
    ]);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.metadata_block_index(), Some(0));

    // Inserting a second metadata block is a safe no-op pointing at the existing one.
    let ver_before = doc.version();
    let out = doc.insert_block(
        2,
        BlockData::document_metadata(meta_b.clone()),
        DocPos::new(1, 0),
    );
    assert_eq!(out.version, ver_before);
    assert_eq!(out.new_cursor, DocPos::new(0, 0));
    assert_eq!(doc.block_count(), 2);

    // Duplicating single or multi-selection skips DocumentMetadata cleanly.
    let dup_single = doc.duplicate_block(0, DocPos::ZERO);
    assert_eq!(dup_single.version, ver_before);
    let _ = doc.duplicate_blocks(&[0, 1], DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3, "only Body block may be duplicated");
    assert_eq!(doc.metadata_block_index(), Some(0));

    // Converting DocumentMetadata or converting prose into DocumentMetadata is a no-op.
    let ver_mid = doc.version();
    assert_eq!(
        doc.convert_block_type(0, BlockType::Heading1, DocPos::ZERO).version,
        ver_mid
    );
    assert_eq!(
        doc.convert_block_type(1, BlockType::DocumentMetadata, DocPos::new(1, 0))
            .version,
        ver_mid
    );

    // Deleting DocumentMetadata allows inserting a fresh one, and undo restores the old one.
    let _ = doc.delete_block(0, DocPos::ZERO);
    doc.check_invariants();
    assert!(!doc.has_metadata_block());
    let _ = doc.insert_block(0, BlockData::document_metadata(meta_b.clone()), DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.block(0).data, BlockData::document_metadata(meta_b));
    let _ = doc.undo();
    assert!(!doc.has_metadata_block());
    let _ = doc.undo();
    assert_eq!(doc.block(0).data, BlockData::document_metadata(meta_a));
    doc.check_invariants();
}

#[test]
fn document_metadata_preserves_durable_id_annotations_undo_and_exports_at_top_of_markdown() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Chapter One"),
        BlockData::text("Opening paragraph."),
    ]);
    let initial = DocumentMetadata {
        title: "Chapter One".into(),
        author: "Alexis".into(),
        ..DocumentMetadata::default()
    };
    let _ = doc.insert_block(1, BlockData::document_metadata(initial.clone()), DocPos::ZERO);
    doc.check_invariants();
    let meta_id = doc.block(0).id;
    assert_eq!(doc.metadata_block_index(), Some(0));

    // Flag and comment the metadata block, then edit its fields in place.
    assert!(doc.push_block_comment(
        0,
        BlockComment::with_author(BlockFlags::TODO, Some("Editor"), "Confirm ORCID"),
        DocPos::ZERO,
    ));
    let mut updated = initial.clone();
    updated.set_field(DocumentMetadataField::Orcid, "0000-0002-1825-0097".into());
    assert!(doc.update_document_metadata(0, updated.clone(), DocPos::ZERO));
    assert_eq!(doc.block(0).id, meta_id, "metadata edit must preserve durable BlockId");
    assert_eq!(
        doc.block_annotations_or_empty(meta_id).comments().len(),
        1,
        "metadata edit must preserve attached flags and comments"
    );

    // Locked at index 0, Markdown exports YAML frontmatter FIRST.
    let md = doc.to_markdown();
    assert!(
        md.starts_with("---\ntitle: Chapter One\nauthor: Alexis\norcid: 0000-0002-1825-0097\n---\n<!-- folio:flags todo -->\n<!-- folio:comment todo @Editor: Confirm ORCID -->\n\n# Chapter One\n\nOpening paragraph."),
        "unexpected markdown export:\n{md}"
    );
    let md_reloaded = DocumentBuffer::from_markdown(&md);
    md_reloaded.check_invariants();
    assert_eq!(md_reloaded.metadata_block_index(), Some(0));
    assert_eq!(md_reloaded.block(0).data, BlockData::document_metadata(updated.clone()));
    let reloaded_id = md_reloaded.block(0).id;
    assert_eq!(
        md_reloaded.block_annotations_or_empty(reloaded_id).comments()[0].text,
        "Confirm ORCID"
    );

    // Undo restores previous metadata payload cleanly.
    let _ = doc.undo();
    assert_eq!(doc.block(0).data, BlockData::document_metadata(initial));
}

#[test]
fn parallel_and_sequential_markdown_parsers_agree_on_large_document_with_frontmatter() {
    let mut md = String::from("---\ntitle: Large Monograph\nauthor: Ada Lovelace\nkeywords: [math, engines]\n---\n\n");
    for i in 0..3_000 {
        md.push_str(&format!("Paragraph {i} with enough words to exceed the 128 KiB parallel markdown chunking threshold.\n\n"));
    }
    let seq = DocumentBuffer::from_annotated_blocks(
        folio_core::parse_markdown_to_annotated_blocks_sequential(&md),
    );
    let par = DocumentBuffer::from_markdown(&md);
    seq.check_invariants();
    par.check_invariants();
    assert_eq!(seq.block_count(), par.block_count());
    assert_eq!(seq.metadata_block_index(), Some(0));
    assert_eq!(par.metadata_block_index(), Some(0));
    assert_eq!(seq.block(0).data, par.block(0).data);
    assert_eq!(par.to_markdown(), par.to_markdown_sequential());
}

#[test]
fn metadata_is_empty_get_set_and_section_predicates_cover_all_thirteen_fields() {
    let all_fields = [
        DocumentMetadataField::Title,
        DocumentMetadataField::Subtitle,
        DocumentMetadataField::Author,
        DocumentMetadataField::Affiliation,
        DocumentMetadataField::Email,
        DocumentMetadataField::Orcid,
        DocumentMetadataField::Website,
        DocumentMetadataField::Date,
        DocumentMetadataField::Abstract,
        DocumentMetadataField::Keywords,
        DocumentMetadataField::Credit,
        DocumentMetadataField::Draft,
        DocumentMetadataField::Contact,
    ];
    assert!(DocumentMetadata::default().is_empty());
    assert!(!DocumentMetadata::default().has_title_page_fields());
    assert!(!DocumentMetadata::default().has_scholarly_fields());

    for field in all_fields {
        let mut m = DocumentMetadata::default();
        m.set_field(field, "val".into());
        assert!(!m.is_empty(), "setting {field:?} must make metadata non-empty");
        assert_eq!(m.get_field(field), "val");
        let expect_tp = matches!(
            field,
            DocumentMetadataField::Credit
                | DocumentMetadataField::Draft
                | DocumentMetadataField::Contact
        );
        let expect_scholarly = matches!(
            field,
            DocumentMetadataField::Affiliation
                | DocumentMetadataField::Email
                | DocumentMetadataField::Orcid
                | DocumentMetadataField::Website
                | DocumentMetadataField::Keywords
                | DocumentMetadataField::Abstract
        );
        assert_eq!(m.has_title_page_fields(), expect_tp, "title_page check for {field:?}");
        assert_eq!(m.has_scholarly_fields(), expect_scholarly, "scholarly check for {field:?}");
    }
}

#[test]
fn metadata_effective_contact_fallback_and_fill_blank_from_preserve_existing_values() {
    assert_eq!(DocumentMetadata::default().effective_contact(), None);

    let mut fallback_meta = DocumentMetadata {
        email: "  writer@example.org ".into(),
        website: " https://example.org  ".into(),
        ..DocumentMetadata::default()
    };
    assert_eq!(
        fallback_meta.effective_contact(),
        Some("writer@example.org\nhttps://example.org".into())
    );
    fallback_meta.contact = "  Agent Desk\n555-0100  ".into();
    assert_eq!(
        fallback_meta.effective_contact(),
        Some("Agent Desk\n555-0100".into())
    );
    let email_only = DocumentMetadata {
        email: "only@example.org".into(),
        ..DocumentMetadata::default()
    };
    assert_eq!(email_only.effective_contact(), Some("only@example.org".into()));
    let web_only = DocumentMetadata {
        website: "https://only.example".into(),
        ..DocumentMetadata::default()
    };
    assert_eq!(web_only.effective_contact(), Some("https://only.example".into()));

    let mut target = DocumentMetadata {
        title: "Keep Me".into(),
        author: "   ".into(),
        ..DocumentMetadata::default()
    };
    let blank_inferred = DocumentMetadata::default();
    assert!(!target.fill_blank_from(&blank_inferred));

    let inferred = DocumentMetadata {
        title: "Ignored".into(),
        author: "Alexis".into(),
        date: "2026-12-11".into(),
        credit: "Written by".into(),
        draft: "First Draft".into(),
        contact: "desk@example.org".into(),
        email: "   ".into(),
        ..DocumentMetadata::default()
    };
    assert!(target.fill_blank_from(&inferred));
    assert_eq!(target.title, "Keep Me");
    assert_eq!(target.author, "Alexis");
    assert_eq!(target.date, "2026-12-11");
    assert_eq!(target.credit, "Written by");
    assert_eq!(target.draft, "First Draft");
    assert_eq!(target.contact, "desk@example.org");
    assert!(target.email.is_empty());
    assert!(!target.fill_blank_from(&inferred));
}

#[test]
fn yaml_frontmatter_quotes_edge_case_scalars_keywords_and_abstracts_losslessly() {
    let tricky_cases = [
        // Abstract edge cases that must fall back to double-quoted scalar instead of `|-`
        DocumentMetadata {
            title: " leading space".into(),
            subtitle: "ends-with-colon:".into(),
            author: "has # inline comment".into(),
            affiliation: "true".into(),
            email: "a: b".into(),
            abstract_text: "  leading space\nsecond line".into(),
            keywords: "alpha,  extra-space".into(),
            ..DocumentMetadata::default()
        },
        DocumentMetadata {
            abstract_text: "line1\r\nline2".into(),
            keywords: "a,,b".into(),
            ..DocumentMetadata::default()
        },
        DocumentMetadata {
            abstract_text: "tab\there\nline2".into(),
            keywords: "first\nsecond".into(),
            ..DocumentMetadata::default()
        },
        DocumentMetadata {
            abstract_text: "trailing newline\n".into(),
            keywords: "plain, [brackets], {braces}, a]b, c}d".into(),
            ..DocumentMetadata::default()
        },
        DocumentMetadata {
            keywords: "has\rcarriage".into(),
            ..DocumentMetadata::default()
        },
        DocumentMetadata {
            keywords: ", leading-empty".into(),
            ..DocumentMetadata::default()
        },
    ];

    for (idx, meta) in tricky_cases.iter().enumerate() {
        let mut yaml = String::new();
        write_yaml_frontmatter(meta, &mut yaml);
        if idx == 0 {
            // External YAML parsers require quotes around `: `, ` #`, trailing `:`, leading space, and `true`.
            assert!(yaml.contains("title: \" leading space\"\n"), "yaml:\n{yaml}");
            assert!(yaml.contains("subtitle: \"ends-with-colon:\"\n"), "yaml:\n{yaml}");
            assert!(yaml.contains("author: \"has # inline comment\"\n"), "yaml:\n{yaml}");
            assert!(yaml.contains("affiliation: \"true\"\n"), "yaml:\n{yaml}");
            assert!(yaml.contains("email: \"a: b\"\n"), "yaml:\n{yaml}");
        }
        if idx == 3 {
            // Flow list must quote bracketed/braced items while leaving `plain` unquoted.
            assert!(
                yaml.contains("keywords: [plain, \"[brackets]\", \"{braces}\", \"a]b\", \"c}d\"]\n"),
                "unexpected flow keywords yaml:\n{yaml}"
            );
        }
        let doc = DocumentBuffer::from_markdown(&format!("{yaml}\n\nBody."));
        assert_eq!(
            doc.block(0).data,
            BlockData::document_metadata(meta.clone()),
            "case {idx} failed lossless YAML round-trip:\n{yaml}"
        );
    }
}

#[test]
fn yaml_frontmatter_parser_handles_comments_block_scalars_lists_annotations_and_malformed_lines() {
    // Comments, blank lines, hyphen/underscore keys, stray non-mapping after valid mapping,
    // block scalar `|+` preserving trailing newline, folded `>` with blank line, block list with
    // blank lines and empty `-` item, and unclosed quotes treated as raw scalars.
    let raw = "\
---
# leading comment

my_custom-key: ignored
title: \"unclosed quote
subtitle: 'unclosed single
author: Valid Author
  indented orphan line
no_space:colon
keywords:

  - alpha
  -
  - beta
abstract: |+
  First line.

  Second line.
---
<!-- folio:flags todo -->";
    let doc = DocumentBuffer::from_markdown(raw);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 1, "metadata-only file with EOF annotation");
    let BlockData::DocumentMetadata(meta) = &doc.block(0).data else {
        panic!("expected DocumentMetadata");
    };
    assert_eq!(meta.title, "\"unclosed quote");
    assert_eq!(meta.subtitle, "'unclosed single");
    assert_eq!(meta.author, "Valid Author");
    assert_eq!(meta.keywords, "alpha, , beta");
    assert_eq!(meta.abstract_text, "First line.\n\nSecond line.\n");
    assert!(doc.block_flags(doc.block(0).id).contains(BlockFlags::TODO));

    // Folded scalar with blank paragraph break inside it + trailing comment followed by body.
    let folded_md = "\
---
abstract: >
  Part one
  part two

  Next para
---
<!-- folio:flags critique -->
<!-- folio:comment critique: Check abstract -->

Body after annotated frontmatter.";
    let folded_doc = DocumentBuffer::from_markdown(folded_md);
    assert_eq!(folded_doc.block_count(), 2);
    let BlockData::DocumentMetadata(fmeta) = &folded_doc.block(0).data else {
        panic!("expected DocumentMetadata");
    };
    assert_eq!(fmeta.abstract_text, "Part one part two\n\nNext para");
    assert_eq!(
        folded_doc
            .block_annotations_or_empty(folded_doc.block(0).id)
            .comments()
            .len(),
        1
    );
    assert_eq!(
        folded_doc.block(1).data,
        BlockData::text("Body after annotated frontmatter.")
    );

    // Non-mapping lines with leading space, bad key chars, or missing space after `:` are rejected
    // when no valid mapping exists.
    assert!(parse_yaml_frontmatter("  indented: value").is_none());
    assert!(parse_yaml_frontmatter("bad key: value").is_none());
    assert!(parse_yaml_frontmatter(": missing key").is_none());
    assert!(parse_yaml_frontmatter("key:no_space").is_none());

    // Empty-key value followed by prose (no block list) parses as empty string cleanly.
    let empty_val = parse_yaml_frontmatter("title:\nauthor: Ada").expect("valid yaml");
    assert_eq!(empty_val.title, "");
    assert_eq!(empty_val.author, "Ada");

    // Closing `---` at EOF with no trailing newline, block list at end of frontmatter,
    // `|+` preserving a trailing blank line, and trailing annotation followed directly by prose.
    let eof_doc = DocumentBuffer::from_markdown("---\ntitle: EOF\nkeywords:\n  - one\n  - two\n---");
    assert_eq!(eof_doc.block_count(), 1);
    let BlockData::DocumentMetadata(eof_meta) = &eof_doc.block(0).data else {
        panic!("expected metadata");
    };
    assert_eq!(eof_meta.keywords, "one, two");

    let keep_blank = parse_yaml_frontmatter("abstract: |+\n  Line.\n\n").expect("valid yaml");
    assert_eq!(keep_blank.abstract_text, "Line.\n\n");

    let tight_ann = DocumentBuffer::from_markdown(
        "---\ntitle: Tight\n---\n<!-- folio:flags todo -->\nImmediate prose.",
    );
    assert_eq!(tight_ann.block_count(), 2);
    assert!(tight_ann.block_flags(tight_ann.block(0).id).contains(BlockFlags::TODO));
    assert_eq!(tight_ann.block(1).data, BlockData::text("Immediate prose."));
}

#[test]
fn replace_blocks_with_metadata_enforces_singleton_handles_single_and_multi_and_undoes_atomically() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Draft Title"),
        BlockData::text("First body paragraph."),
        BlockData::text("Middle kept paragraph."),
        BlockData::quote("Third erased quote."),
    ]);
    let id0 = doc.block(0).id;
    let id1 = doc.block(1).id;
    let id2 = doc.block(2).id;
    let id3 = doc.block(3).id;
    assert!(doc.push_block_comment(
        1,
        BlockComment::with_author(BlockFlags::TODO, Some("Jade"), "Erase me"),
        DocPos::ZERO,
    ));
    assert!(doc.push_block_comment(
        2,
        BlockComment::with_author(BlockFlags::SYNOPSIS, Some("Jade"), "Keep me"),
        DocPos::ZERO,
    ));

    // Replace non-contiguous blocks [3, 1] -> inserts one singleton DocumentMetadata locked at
    // index 0, preserving untouched blocks 0 and 2 with their durable BlockIds and annotations.
    let out = doc.replace_blocks_with_metadata(&[3, 1], DocPos::new(1, 4));
    doc.check_invariants();
    assert_eq!(out.new_cursor, DocPos::new(0, 0));
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(
        doc.block(0).data,
        BlockData::DocumentMetadata(Box::default())
    );
    assert_eq!(doc.block(1).id, id0);
    assert_eq!(doc.block(2).id, id2);
    assert_eq!(
        doc.block_annotations_or_empty(id2).comments().len(),
        1,
        "untouched block between non-contiguous targets must keep its annotations"
    );

    // Singleton invariant: calling replace_blocks_with_metadata again is a no-op.
    let ver_after = doc.version();
    let noop = doc.replace_blocks_with_metadata(&[1], DocPos::new(1, 2));
    assert_eq!(noop.version, ver_after);
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.metadata_block_index(), Some(0));

    // Single undo restores both erased blocks, their original durable BlockIds, and annotations.
    let _ = doc.undo();
    doc.check_invariants();
    assert!(!doc.has_metadata_block());
    assert_eq!(doc.block_count(), 4);
    assert_eq!(doc.block(0).id, id0);
    assert_eq!(doc.block(1).id, id1);
    assert_eq!(doc.block(1).data, BlockData::text("First body paragraph."));
    assert_eq!(doc.block(2).id, id2);
    assert_eq!(doc.block(3).id, id3);
    assert_eq!(doc.block(3).data, BlockData::quote("Third erased quote."));
    assert_eq!(
        doc.block_annotations_or_empty(id1).comments()[0].text,
        "Erase me"
    );

    // Redo re-applies the replacement cleanly.
    let _ = doc.redo();
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.metadata_block_index(), Some(0));
}

#[test]
fn apply_text_replacements_and_upsert_metadata_compound_undo_and_boundaries() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Hello Mara"),
        BlockData::text("Second Mara"),
    ]);
    let ver0 = doc.version();

    // 1. Empty replacements + None metadata is a pure no-op.
    let noop = doc.apply_text_replacements_and_upsert_metadata(&[], None, DocPos::new(0, 2));
    assert_eq!(noop.version, ver0);
    assert_eq!(noop.dirty_blocks, 0..0);
    assert_eq!(noop.new_cursor, DocPos::new(0, 2));

    // 2. Out-of-bounds or inverted ranges are ignored; valid replacement + new metadata at index 0
    //    forms one atomic compound edit with shifted cursor and distinct BlockIds.
    let meta1 = DocumentMetadata {
        title: "First".into(),
        ..DocumentMetadata::default()
    };
    let out1 = doc.apply_text_replacements_and_upsert_metadata(
        &[
            (0, std::ops::Range { start: 8, end: 6 }, "bad".into()),
            (0, 0..99, "oob".into()),
            (0, 6..10, "Elena".into()),
            (1, 7..11, "Elena".into()),
        ],
        Some(meta1.clone()),
        DocPos::new(0, 1),
    );
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(out1.dirty_blocks, 0..2);
    // Replacement last touched block 1 at 7..11 -> offset 7 + 5 = 12, then shifted +1 by inserted meta.
    assert_eq!(out1.new_cursor, DocPos::new(2, 12));
    assert_eq!(doc.block_text(1), "Hello Elena");
    assert_eq!(doc.block_text(2), "Second Elena");
    assert_ne!(doc.block(0).id, doc.block(1).id);
    assert_ne!(doc.block(0).id, doc.block(2).id);

    // 3. Re-applying identical metadata with empty replacements is a no-op.
    let ver1 = doc.version();
    let noop_same_meta = doc.apply_text_replacements_and_upsert_metadata(
        &[],
        Some(meta1),
        DocPos::new(1, 0),
    );
    assert_eq!(noop_same_meta.version, ver1);
    assert_eq!(noop_same_meta.dirty_blocks, 0..0);

    // 4. Undoing compound insert+replace removes inserted metadata and restores original text.
    let undo1 = doc.undo().expect("undo compound insert");
    doc.check_invariants();
    assert_eq!(undo1.dirty_blocks, 0..2);
    assert_eq!(doc.block_count(), 2);
    assert!(!doc.has_metadata_block());
    assert_eq!(doc.block_text(0), "Hello Mara");
    assert_eq!(doc.block_text(1), "Second Mara");
}

#[test]
fn apply_text_replacements_and_upsert_metadata_updates_existing_and_allocates_unique_ids() {
    let meta1 = DocumentMetadata {
        title: "First".into(),
        ..DocumentMetadata::default()
    };
    let meta2 = DocumentMetadata {
        title: "Second".into(),
        ..DocumentMetadata::default()
    };
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::DocumentMetadata(Box::new(meta1)),
        BlockData::text("Hello Elena"),
        BlockData::text("Second Elena"),
    ]);

    // Updating existing metadata in-place + mid-string replacement (including zero-width insert)
    // returns exact dirty range, unclamped cursor offset, and undoes atomically.
    let out2 = doc.apply_text_replacements_and_upsert_metadata(
        &[
            (2, 7..12, "Sora".into()),
            (2, 0..0, "X".into()),
        ],
        Some(meta2.clone()),
        DocPos::new(2, 0),
    );
    doc.check_invariants();
    assert_eq!(out2.dirty_blocks, 0..3);
    // Second replacement inserts "X" at 0..0 -> cursor lands at offset 0 + 1 = 1 (not 0 * 1 = 0).
    assert_eq!(out2.new_cursor, DocPos::new(2, 1));
    assert_eq!(doc.document_metadata().unwrap().title, "Second");
    assert_eq!(doc.block_text(2), "XSecond Sora");

    let undo2 = doc.undo().expect("undo compound update");
    doc.check_invariants();
    assert_eq!(undo2.dirty_blocks, 0..3);
    assert_eq!(doc.document_metadata().unwrap().title, "First");
    assert_eq!(doc.block_text(2), "Second Elena");

    // In-place metadata-only update at meta_idx = 0 reports dirty_blocks = 0..1.
    let out_meta_only = doc.apply_text_replacements_and_upsert_metadata(
        &[],
        Some(meta2.clone()),
        DocPos::new(1, 0),
    );
    assert_eq!(out_meta_only.dirty_blocks, 0..1);

    // Single-op metadata-only upsert on a doc without metadata allocates a distinct BlockId
    // and advances next_id so subsequent inserts never collide with existing BlockIds.
    let mut plain = DocumentBuffer::from_blocks(vec![BlockData::text("A"), BlockData::text("B")]);
    let out3 = plain.apply_text_replacements_and_upsert_metadata(
        &[],
        Some(meta2),
        DocPos::new(0, 0),
    );
    assert_eq!(out3.dirty_blocks, 0..1);
    assert_eq!(plain.block_count(), 3);
    let _ = plain.insert_block(3, BlockData::text("Tail"), DocPos::ZERO);
    let _ = plain.insert_block(4, BlockData::text("Tail2"), DocPos::ZERO);
    plain.check_invariants();
    let ids: std::collections::HashSet<u64> = (0..plain.block_count()).map(|i| plain.block(i).id).collect();
    assert_eq!(ids.len(), plain.block_count());
}

#[test]
fn entity_category_labels_json_skip_false_and_yaml_entity_comments() {
    use folio_core::{EntityCategory, EntityEntry};

    assert_eq!(EntityCategory::Character.label(), "Character");
    assert_eq!(EntityCategory::Location.label(), "Location");
    assert_eq!(EntityCategory::Concept.label(), "Concept");
    assert_eq!(EntityCategory::Term.label(), "Term");
    assert_eq!(EntityCategory::Character.plural_label(), "Characters");
    assert_eq!(EntityCategory::Location.plural_label(), "Locations");
    assert_eq!(EntityCategory::Concept.plural_label(), "Concepts");
    assert_eq!(EntityCategory::Term.plural_label(), "Terms");

    let insensitive = EntityEntry {
        canonical_name: "Mara".into(),
        category: EntityCategory::Character,
        aliases: vec!["Captain".into()],
        case_sensitive: false,
    };
    let json_false = serde_json::to_string(&insensitive).expect("serialize insensitive");
    assert!(
        !json_false.contains("case_sensitive"),
        "default case_sensitive=false must be skipped in JSON: {json_false}"
    );
    let sensitive = EntityEntry {
        case_sensitive: true,
        ..insensitive
    };
    let json_true = serde_json::to_string(&sensitive).expect("serialize sensitive");
    assert!(json_true.contains("\"case_sensitive\":true"), "{json_true}");

    // YAML entities with comments, blank lines, indented block-list aliases, and empty flow items.
    let md = "\
---
title: Test
entities:
  # leading comment

  - name: Captain Mara
    category: character
    aliases:
      # alias comment
      - Mara
      - The Captain
  - name: AI
    category: term
    aliases: [A.I., , Artificial Intelligence]
    case_sensitive: true
---

Body text.";
    let doc = DocumentBuffer::from_markdown(md);
    let meta = doc.document_metadata().expect("parsed metadata");
    assert_eq!(meta.entities.len(), 2);
    assert_eq!(meta.entities[0].canonical_name, "Captain Mara");
    assert_eq!(meta.entities[0].aliases, vec!["Mara", "The Captain"]);
    assert!(!meta.entities[0].case_sensitive);
    assert_eq!(meta.entities[1].canonical_name, "AI");
    assert_eq!(meta.entities[1].aliases, vec!["A.I.", "Artificial Intelligence"]);
    assert!(meta.entities[1].case_sensitive);

    // 1-space entity indent, tab separator after colon, apostrophe in unquoted flow item,
    // and empty `aliases:` immediately followed by a sibling entity at the same indent.
    let edge_md = "\
---
title: Edge
entities:
 - name:\tO'Brien
   aliases: [O'Brien, D'Arcy]
 - aliases:
 - name: Sibling
---

Body.";
    let edge_doc = DocumentBuffer::from_markdown(edge_md);
    let edge_meta = edge_doc.document_metadata().expect("parsed edge metadata");
    assert_eq!(edge_meta.entities.len(), 2);
    assert_eq!(edge_meta.entities[0].canonical_name, "O'Brien");
    assert_eq!(edge_meta.entities[0].aliases, vec!["O'Brien", "D'Arcy"]);
    assert_eq!(edge_meta.entities[1].canonical_name, "Sibling");
}

#[test]
fn document_metadata_stays_locked_at_index_zero_across_all_structural_operations() {
    // 1. Constructing with metadata mid-document hoists it to index 0.
    let meta = DocumentMetadata {
        title: "Locked Top".into(),
        ..DocumentMetadata::default()
    };
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Alpha"),
        BlockData::document_metadata(meta.clone()),
        BlockData::text("Beta"),
        BlockData::text("Gamma"),
    ]);
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.block(1).data, BlockData::text("Alpha"));

    // 2. Inserting a non-metadata block at index 0 places it at index 1 below metadata.
    let out = doc.insert_block(0, BlockData::text("Inserted"), DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.block(1).data, BlockData::text("Inserted"));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    // 3. Moving metadata away from 0, or moving other blocks into slot 0, keeps metadata at 0.
    let ver = doc.version();
    assert_eq!(doc.move_block(0, 3, DocPos::ZERO).version, ver);
    assert_eq!(doc.move_block(99, 1, DocPos::ZERO).version, ver);
    let _ = doc.move_block(3, 0, DocPos::new(3, 0));
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.block(1).data, BlockData::text("Beta"));
    // Clamping out-of-bounds target index `to >= len` moves to last slot and clamps new_cursor.
    let clamp_out = doc.move_block(1, 99, DocPos::new(1, 0));
    doc.check_invariants();
    assert_eq!(clamp_out.new_cursor, DocPos::new(doc.block_count() - 1, 0));
    assert_eq!(doc.block(doc.block_count() - 1).data, BlockData::text("Beta"));

    // Multi-block move containing 0 skips metadata (0) and still moves the other selected block.
    let moved_target = doc.block(2).data.clone();
    let _ = doc.move_blocks(&[0, 2], doc.block_count(), DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.block(doc.block_count() - 1).data, moved_target);

    let _ = doc.move_blocks(&[3, 4], 0, DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));

    // move_block_range blocks range starting at 0, and clamps gap 0 to 1 for non-zero ranges.
    let ver_r = doc.version();
    assert_eq!(doc.move_block_range(0..2, 4, DocPos::ZERO).version, ver_r);
    let moved_r = doc.block(2).data.clone();
    let _ = doc.move_block_range(2..3, 0, DocPos::ZERO);
    doc.check_invariants();
    assert_eq!(doc.metadata_block_index(), Some(0));
    assert_eq!(doc.block(1).data, moved_r);

    // 4. Pasting annotated Markdown with YAML frontmatter into block > 0 strips metadata instead
    //    of inserting mid-doc (falling back to empty Text if nothing else remains).
    let mut no_meta = DocumentBuffer::from_blocks(vec![
        BlockData::text("Top"),
        BlockData::text(""),
    ]);
    no_meta.replace_range(
        DocPos::new(1, 0)..DocPos::new(1, 0),
        "---\ntitle: Mid Paste\n---\n\n<!-- folio:flags todo -->\nAfter",
        DocPos::new(1, 0),
    );
    no_meta.check_invariants();
    assert!(!no_meta.has_metadata_block());
    assert_eq!(no_meta.block(1).data, BlockData::text("After"));

    let mut only_meta_mid = DocumentBuffer::from_blocks(vec![
        BlockData::text("Top"),
        BlockData::text(""),
    ]);
    only_meta_mid.replace_range(
        DocPos::new(1, 0)..DocPos::new(1, 0),
        "---\ntitle: Only\n---\n<!-- folio:flags todo -->",
        DocPos::new(1, 0),
    );
    only_meta_mid.check_invariants();
    assert!(!only_meta_mid.has_metadata_block());
    assert_eq!(only_meta_mid.block(1).data, BlockData::text(""));

    // Pasting annotated Markdown with YAML frontmatter into empty block 0 installs it at index 0.
    let mut empty_top = DocumentBuffer::from_blocks(vec![BlockData::text("")]);
    empty_top.replace_range(
        DocPos::ZERO..DocPos::ZERO,
        "---\ntitle: Top Paste\n---\n\n<!-- folio:flags todo -->\nBody",
        DocPos::ZERO,
    );
    empty_top.check_invariants();
    assert_eq!(empty_top.metadata_block_index(), Some(0));
    assert_eq!(empty_top.document_metadata().map(|m| m.title.as_str()), Some("Top Paste"));
}

#[test]
fn yaml_frontmatter_preserves_indented_rules_multiline_blank_comments_and_unknown_keys() {
    // 1. Indented `---` and `...` inside multiline contact/abstract must not prematurely close YAML.
    let meta = DocumentMetadata {
        title: "Frontmatter Torture".into(),
        contact: "Agency\n---\nRoom 4\n...\nEnd".into(),
        abstract_text: "Para one.\n\n---\n\nPara two.".into(),
        extra_yaml: vec![
            "layout: post".into(),
            "tags:\n  - rust\n  - typography".into(),
            "custom_map:\n  nested: true\n  note: |-\n    first\n    ---\n    second".into(),
        ],
        ..DocumentMetadata::default()
    };
    let mut ann = folio_core::BlockAnnotations::default();
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some("Editor"),
        "First comment paragraph.\n\nSecond comment paragraph.",
    ));
    let doc = DocumentBuffer::from_annotated_blocks(vec![
        folio_core::AnnotatedBlock::annotated(BlockData::document_metadata(meta.clone()), ann.clone()),
        folio_core::AnnotatedBlock::plain(BlockData::text("Body paragraph.")),
    ]);
    let md = doc.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&md);
    reloaded.check_invariants();
    assert_eq!(reloaded.block_count(), 2);
    assert_eq!(reloaded.document_metadata(), Some(&meta));
    assert_eq!(reloaded.block_annotations_at(0), &ann);
    assert_eq!(reloaded.block(1).data, BlockData::text("Body paragraph."));

    // 2. External Markdown file with foreign YAML keys keeps them verbatim across edit + save.
    let external = "\
---
layout: essay
title: Foreign Doc
tags:
  - obsidian
  - zettelkasten
bibliography: refs.bib
---

Opening line.";
    let mut ext_doc = DocumentBuffer::from_markdown(external);
    ext_doc.check_invariants();
    let mut edited = ext_doc.document_metadata().cloned().expect("metadata");
    edited.author = "Alexis".into();
    assert!(ext_doc.update_document_metadata(0, edited.clone(), DocPos::ZERO));
    let saved = ext_doc.to_markdown();
    assert!(saved.contains("layout: essay\n"));
    assert!(saved.contains("tags:\n  - obsidian\n  - zettelkasten\n"));
    assert!(saved.contains("bibliography: refs.bib\n"));
    let reopened = DocumentBuffer::from_markdown(&saved);
    assert_eq!(reopened.document_metadata(), Some(&edited));

    // 3. Non-canonical extra_yaml entries (CRLF, trailing blanks, known keys, invalid syntax)
    //    canonicalize cleanly on construction, and raw invalid extra_yaml fails invariants.
    let dirty_meta = DocumentMetadata {
        extra_yaml: vec![
            "layout: post\r\n\r\n".into(),
            "title: known_key_dropped".into(),
            "not valid yaml".into(),
            String::new(),
        ],
        ..DocumentMetadata::default()
    };
    let clean_doc = DocumentBuffer::from_blocks(vec![BlockData::document_metadata(dirty_meta)]);
    clean_doc.check_invariants();
    assert_eq!(
        clean_doc.document_metadata().map(|m| m.extra_yaml.clone()),
        Some(vec!["layout: post".to_owned()])
    );
    assert!(std::panic::catch_unwind(|| {
        BlockData::document_metadata(DocumentMetadata {
            extra_yaml: vec!["not valid yaml".into()],
            ..DocumentMetadata::default()
        })
        .check_invariants();
    })
    .is_err());
    assert!(std::panic::catch_unwind(|| {
        BlockData::document_metadata(DocumentMetadata {
            extra_yaml: vec!["layout: post\r\n".into()],
            ..DocumentMetadata::default()
        })
        .check_invariants();
    })
    .is_err());
}
