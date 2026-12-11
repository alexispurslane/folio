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
    };

    let mut yaml = String::new();
    write_yaml_frontmatter(&original, &mut yaml);
    assert!(yaml.starts_with("---\n"));
    assert!(yaml.ends_with("---"));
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
    assert_eq!(meta.keywords, "phenomenology, quoted'term");
    assert_eq!(meta.abstract_text, "Line one of abstract continues cleanly.");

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
    let meta_id = doc.block(1).id;
    assert_eq!(doc.metadata_block_index(), Some(1));

    // Flag and comment the metadata block, then edit its fields in place.
    assert!(doc.push_block_comment(
        1,
        BlockComment::with_author(BlockFlags::TODO, Some("Editor"), "Confirm ORCID"),
        DocPos::ZERO,
    ));
    let mut updated = initial.clone();
    updated.set_field(DocumentMetadataField::Orcid, "0000-0002-1825-0097".into());
    assert!(doc.update_document_metadata(1, updated.clone(), DocPos::ZERO));
    assert_eq!(doc.block(1).id, meta_id, "metadata edit must preserve durable BlockId");
    assert_eq!(
        doc.block_annotations_or_empty(meta_id).comments().len(),
        1,
        "metadata edit must preserve attached flags and comments"
    );

    // Even when positioned at index 1 in the document, Markdown exports YAML frontmatter FIRST.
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

    // Native .folio JSON preserves the exact block index (1), durable ID, and annotations.
    let json = doc.to_folio_json().expect("to_folio_json");
    let json_reloaded = DocumentBuffer::from_folio_json(&json).expect("from_folio_json");
    json_reloaded.check_invariants();
    assert_eq!(json_reloaded.metadata_block_index(), Some(1));
    assert_eq!(json_reloaded.block(1).id, meta_id);
    assert_eq!(json_reloaded.block(1).data, BlockData::document_metadata(updated));
    assert_eq!(
        json_reloaded.block_annotations_or_empty(meta_id).comments().len(),
        1
    );

    // Undo restores previous metadata payload cleanly.
    let _ = doc.undo();
    assert_eq!(doc.block(1).data, BlockData::document_metadata(initial));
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
