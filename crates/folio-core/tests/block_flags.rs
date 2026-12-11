//! Tier 1 TDD tests for extensible per-block `BlockFlags`, `BlockComment` (`BlockText`),
//! `BlockAnnotations` invariants, structured Markdown comment round-trip, `.folio` JSON
//! migration, and lossless undo/redo in `DocumentBuffer`.

use folio_core::{
    AnnotatedBlock, BLOCK_TEXT_ROPE_THRESHOLD, BlockAnnotations, BlockComment, BlockData,
    BlockFlagKind, BlockFlags, BlockText, BlockType, CommentChainRef, DocPos, DocumentBuffer,
    escape_folio_comment_body, normalize_comment_author, parse_markdown_to_annotated_blocks,
    parse_markdown_to_annotated_blocks_sequential, unescape_folio_comment_body,
};

#[test]
fn block_flags_bitset_operations_and_kind_metadata() {
    assert!(BlockFlags::EMPTY.is_empty());
    assert!(!BlockFlags::TODO.is_empty());
    assert_eq!(BlockFlags::EMPTY.bits(), 0);
    assert_eq!(BlockFlags::TODO.bits(), 1);
    assert_eq!(BlockFlags::CRITIQUE.bits(), 2);
    assert_eq!(BlockFlagKind::Todo.display_label(), "Todo");
    assert_eq!(BlockFlagKind::Critique.display_label(), "Critique");
    assert_eq!(BlockFlags::from_kind(BlockFlagKind::Todo), BlockFlags::TODO);
    assert_eq!(
        BlockFlags::from_kind(BlockFlagKind::Critique),
        BlockFlags::CRITIQUE
    );

    let both = BlockFlags::TODO.with(BlockFlags::CRITIQUE);
    assert_eq!(both.bits(), 3);
    assert_eq!(BlockFlags::TODO.with(BlockFlags::TODO), BlockFlags::TODO);
    assert!(both.contains(BlockFlags::TODO));
    assert!(both.contains(BlockFlags::CRITIQUE));
    assert!(both.contains(both));
    assert!(both.intersects(BlockFlags::TODO));
    assert!(!BlockFlags::TODO.intersects(BlockFlags::CRITIQUE));
    assert!(!BlockFlags::EMPTY.intersects(BlockFlags::TODO));
    assert_eq!(
        both.iter_kinds().collect::<Vec<_>>(),
        vec![BlockFlagKind::Todo, BlockFlagKind::Critique]
    );
    assert_eq!(both.without(BlockFlags::TODO), BlockFlags::CRITIQUE);
}

#[test]
fn block_flags_token_and_display_round_trip() {
    let both = BlockFlags::TODO.with(BlockFlags::CRITIQUE);
    let mut mutable = BlockFlags::EMPTY;
    mutable.insert(BlockFlags::TODO);
    assert!(mutable.contains(BlockFlags::TODO));
    mutable.toggle(BlockFlags::TODO);
    assert!(mutable.is_empty());
    mutable.toggle(BlockFlags::CRITIQUE);
    assert_eq!(mutable, BlockFlags::CRITIQUE);

    assert_eq!(BlockFlags::TODO.format_tokens(), "todo");
    assert_eq!(both.format_tokens(), "todo,critique");
    assert_eq!(format!("{both}"), "todo,critique");
    assert_eq!(both.display_labels(), "Todo · Critique");
    assert_eq!(BlockFlags::parse_tokens("todo"), Some(BlockFlags::TODO));
    assert_eq!(
        BlockFlags::parse_tokens(" CRITIQUE , todo "),
        Some(both)
    );
    assert_eq!(BlockFlags::parse_tokens(""), None);
    assert_eq!(BlockFlags::parse_tokens("   "), None);
    assert_eq!(BlockFlags::parse_tokens("not_a_real_flag"), None);
    assert_eq!(BlockFlags::parse_tokens("bit31"), Some(BlockFlags::from_bits(1 << 31)));
    assert_eq!(BlockFlags::parse_tokens("bit32"), None);

    // Future unknown bit round-trips cleanly via `bitN`.
    let custom = BlockFlags::from_bits(1 << 5);
    assert_eq!(custom.format_tokens(), "bit5");
    assert_eq!(custom.display_labels(), "Flag 5");
    assert_eq!(BlockFlags::parse_tokens("bit5"), Some(custom));
}

#[test]
fn block_annotations_enforce_subset_invariant_and_support_small_and_rope_comments() {
    let mut ann = BlockAnnotations::default();
    assert!(ann.is_empty());
    ann.check_invariants();

    // Bare flag with zero comments is valid.
    ann.set_flag(BlockFlags::TODO);
    assert!(ann.has_flag(BlockFlags::TODO));
    assert!(ann.comments().is_empty());
    ann.check_invariants();

    // Adding a comment sets its flags on the block automatically.
    let small_note = BlockText::from("Verify page 42 citation.");
    assert!(small_note.is_compact());
    ann.push_comment(BlockComment::new(BlockFlags::TODO, small_note));

    let long_critique = "Tighten the argument across paragraphs. ".repeat(80);
    assert!(long_critique.len() > BLOCK_TEXT_ROPE_THRESHOLD);
    let rope_text = BlockText::from(long_critique.as_str());
    assert!(!rope_text.is_compact(), "large comments must promote to Rope");
    ann.push_comment(BlockComment::new(
        BlockFlags::TODO.with(BlockFlags::CRITIQUE),
        rope_text,
    ));
    ann.check_invariants();
    assert!(ann.has_flag(BlockFlags::TODO));
    assert!(ann.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(ann.comments().len(), 2);

    // Clearing TODO drops the TODO-only comment and strips TODO from the combined comment,
    // leaving Critique intact!
    ann.clear_flag(BlockFlags::TODO);
    ann.check_invariants();
    assert!(!ann.has_flag(BlockFlags::TODO));
    assert!(ann.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(ann.comments().len(), 1);
    assert_eq!(ann.comments()[0].flags, BlockFlags::CRITIQUE);
    assert_eq!(ann.comments()[0].text, long_critique);

    // Clearing Critique leaves annotations completely empty.
    ann.clear_flag(BlockFlags::CRITIQUE);
    ann.check_invariants();
    assert!(ann.is_empty());
    assert!(ann.comments().is_empty());
}

#[test]
fn block_annotations_upsert_update_and_remove_target_exact_comments_and_bounds() {
    let mut ann = BlockAnnotations::default();
    ann.upsert_comment(BlockFlags::TODO, "First todo");
    ann.upsert_comment(BlockFlags::CRITIQUE, "Keep critique");
    assert_eq!(ann.comments().len(), 2);

    // Upsert with matching flag replaces ONLY that flag's comment, leaving Critique intact.
    ann.upsert_comment(BlockFlags::TODO, "Revised todo");
    assert_eq!(ann.comments().len(), 2);
    assert_eq!(ann.comments()[0].text, "Revised todo");
    assert_eq!(ann.comments()[1].text, "Keep critique");

    // Upsert with whitespace-only body removes ONLY matching flag's comment, keeping Critique & flags.
    ann.upsert_comment(BlockFlags::TODO, "   \t ");
    assert_eq!(ann.comments().len(), 1);
    assert_eq!(ann.comments()[0].flags, BlockFlags::CRITIQUE);
    assert!(ann.has_flag(BlockFlags::TODO));

    // update_comment_text checks exact len boundary and removes whitespace-only updates.
    assert!(!ann.update_comment_text(1, "Out of bounds"));
    assert!(ann.update_comment_text(0, "Polished critique"));
    assert_eq!(ann.comments()[0].text, "Polished critique");
    assert!(ann.update_comment_text(0, "   "));
    assert!(ann.comments().is_empty());

    // remove_comment enforces exact len boundary and returns the removed comment.
    ann.upsert_comment(BlockFlags::TODO, "Final note");
    assert!(ann.remove_comment(1).is_none());
    let removed = ann.remove_comment(0).expect("comment 0 removed");
    assert_eq!(removed.text, "Final note");
    assert!(ann.comments().is_empty());
}

#[test]
fn folio_comment_body_escaping_is_lossless_and_leaves_plain_text_unchanged() {
    let cases = [
        "Plain text with \\alpha and a -- b and x -> y",
        "-",
        "--",
        "--\\",
        "ab-\\>cd",
        "Close marker --> inside comment",
        "Already escaped --\\> and double --\\\\> markers",
        "Multiple --> markers --> in --> one line",
        "Multi-line\n\nwith blank line\nand --> closing tag\n",
        "  leading and trailing spaces  ",
    ];
    for input in cases {
        let escaped = escape_folio_comment_body(input);
        assert!(
            !escaped.contains("-->"),
            "escaped comment body must never contain raw `-->`: {escaped:?}"
        );
        assert_eq!(
            unescape_folio_comment_body(&escaped),
            input,
            "unescape(escape(x)) must round-trip losslessly for {input:?}"
        );
    }
    assert_eq!(escape_folio_comment_body("ab-\\>cd"), "ab-\\>cd");
    assert_eq!(unescape_folio_comment_body("-->"), "-->");
    assert_eq!(unescape_folio_comment_body("ab-\\>cd"), "ab-\\>cd");
    assert_eq!(
        escape_folio_comment_body("Use \\alpha and a -- b"),
        "Use \\alpha and a -- b",
        "ordinary text without `-->` must remain untouched"
    );
}

#[test]
fn structured_markdown_comments_round_trip_flags_and_multiline_comments_without_hijacking_html_todo() {
    let mut table_ann = BlockAnnotations::default();
    table_ann.set_flag(BlockFlags::TODO);
    table_ann.push_comment(BlockComment::new(
        BlockFlags::TODO,
        "Verify Q4 census numbers",
    ));
    table_ann.push_comment(BlockComment::new(
        BlockFlags::CRITIQUE,
        "First paragraph of critique.\n\nSecond paragraph with --> arrow.",
    ));

    let mut bare_heading_ann = BlockAnnotations::default();
    bare_heading_ann.set_flag(BlockFlags::TODO);

    let mut combined_ann = BlockAnnotations::default();
    combined_ann.push_comment(BlockComment::new(
        BlockFlags::TODO.with(BlockFlags::CRITIQUE),
        "Shared note across two flags",
    ));

    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::annotated(BlockData::heading(2, "Methods"), bare_heading_ann.clone()),
        AnnotatedBlock::annotated(
            BlockData::Table {
                headers: vec!["City".into(), "Pop".into()],
                rows: vec![vec!["Kyoto".into(), "1465000".into()]],
                raw_edit: None,
            },
            table_ann.clone(),
        ),
        AnnotatedBlock::annotated(BlockData::text("Final paragraph."), combined_ann.clone()),
        AnnotatedBlock::plain(BlockData::text("<!-- TODO: ordinary HTML comment -->")),
    ]);

    let md = doc.to_markdown();
    assert!(md.contains("<!-- folio:flags todo -->\n## Methods"));
    assert!(md.contains("<!-- folio:flags todo,critique -->\n<!-- folio:comment todo: Verify Q4 census numbers -->"));
    assert!(md.contains("<!-- folio:comment critique\nFirst paragraph of critique.\n\nSecond paragraph with --\\> arrow.\n-->"));
    assert!(md.contains("<!-- TODO: ordinary HTML comment -->"));

    let reloaded = DocumentBuffer::from_markdown(&md);
    reloaded.check_invariants();
    assert_eq!(reloaded.block_count(), 4);
    assert_eq!(reloaded.block(0).data.block_type(), BlockType::Heading2);
    assert_eq!(reloaded.block(0).annotations, bare_heading_ann);
    assert_eq!(reloaded.block(1).data.block_type(), BlockType::Table);
    assert_eq!(reloaded.block(1).annotations, table_ann);
    assert_eq!(reloaded.block(2).annotations, combined_ann);
    // Ordinary hand-written `<!-- TODO: ... -->` stays plain prose with ZERO Folio flags!
    assert_eq!(reloaded.block(3).data.block_type(), BlockType::Text);
    assert!(reloaded.block(3).annotations.is_empty());
    assert_eq!(
        reloaded.block_text(3),
        "<!-- TODO: ordinary HTML comment -->"
    );

    // Second save produces identical Markdown (idempotent round-trip).
    assert_eq!(reloaded.to_markdown(), md);
}

#[test]
fn parallel_markdown_parser_preserves_multiline_folio_comments_with_internal_blank_lines() {
    let mut md = String::with_capacity(240_000);
    for i in 0..3_200 {
        if i > 0 {
            md.push_str("\n\n");
        }
        if i % 400 == 100 {
            md.push_str("<!-- folio:comment todo: single line header -->\n");
            md.push_str("Single-comment intro.\n\n```text\ncode top\n\n-->\n\n");
            for k in 0..500 {
                md.push_str(&format!("fenced chunk {k} padding line to cross worker boundary\n\n"));
            }
            md.push_str("```\n\n");
        }
        if i % 400 == 250 {
            md.push_str("<!-- folio:flags todo,critique -->\n<!-- folio:comment critique\n");
            for k in 0..500 {
                md.push_str(&format!("Multi-line critique body line {k} with padding words.\n\n"));
            }
            md.push_str("-->\n");
        }
        md.push_str(&format!(
            "Paragraph {i} with enough prose words to exceed the 256 KB parallel threshold cleanly."
        ));
    }
    assert!(md.len() > 260_000);

    let seq = parse_markdown_to_annotated_blocks_sequential(&md);
    let par = parse_markdown_to_annotated_blocks(&md);
    assert_eq!(
        par, seq,
        "parallel annotated Markdown parser must match sequential parsing block-for-block"
    );

    // Multi-line plain paragraphs stay joined unless interrupted by a folio annotation line,
    // and trailing/unclosed annotation directives at EOF never panic.
    let two_line = parse_markdown_to_annotated_blocks_sequential("line one\nline two");
    assert_eq!(two_line.len(), 1);
    assert_eq!(two_line[0].data.editable_text(), "line one line two");

    let eof_flag = parse_markdown_to_annotated_blocks_sequential("<!-- folio:flags todo -->");
    assert_eq!(eof_flag.len(), 1);
    assert!(eof_flag[0].annotations.has_flag(BlockFlags::TODO));

    let unclosed =
        parse_markdown_to_annotated_blocks_sequential("<!-- folio:comment todo\nunclosed body");
    assert_eq!(unclosed.len(), 1);
}

#[test]
fn folio_json_round_trips_annotations_omits_empty_and_migrates_legacy_todo_blocks() {
    let mut ann = BlockAnnotations::default();
    ann.push_comment(BlockComment::new(BlockFlags::TODO, "Add figure caption"));
    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::text("Unannotated prose")),
        AnnotatedBlock::annotated(
            BlockData::Image {
                alt: "Diagram".into(),
                path: "fig1.png".into(),
                raw_edit: None,
            },
            ann.clone(),
        ),
    ]);
    let json = doc.to_folio_json().expect("serialize folio json");
    // Unannotated block 0 should not bloat JSON with empty flags/comments.
    let val: serde_json::Value = serde_json::from_str(&json).expect("parse json value");
    assert!(val["blocks"][0].get("flags").is_none());
    assert!(val["blocks"][0].get("comments").is_none());
    assert!(val["blocks"][1].get("flags").is_some());
    assert!(val["blocks"][1].get("comments").is_some());

    let loaded = DocumentBuffer::from_folio_json(&json).expect("reload folio json");
    loaded.check_invariants();
    assert!(loaded.block(0).annotations.is_empty());
    assert_eq!(loaded.block(1).annotations, ann);

    // Legacy v1 `.folio` JSON containing `"type": "Todo"` migrates cleanly to a Todo-flagged Text block!
    let legacy_json = r#"{
        "format": "folio",
        "version": 1,
        "blocks": [
            { "id": 1, "type": "Todo", "text": "Write conclusion" },
            { "id": 2, "type": "Todo", "text": "" }
        ]
    }"#;
    let migrated = DocumentBuffer::from_folio_json(legacy_json).expect("migrate legacy todo json");
    migrated.check_invariants();
    assert_eq!(migrated.block_count(), 2);
    assert_eq!(migrated.block(0).data.block_type(), BlockType::Text);
    assert!(migrated.block(0).annotations.has_flag(BlockFlags::TODO));
    assert_eq!(migrated.block(0).annotations.comments().len(), 1);
    assert_eq!(
        migrated.block(0).annotations.comments()[0].text,
        "Write conclusion"
    );
    assert_eq!(migrated.block(1).data.block_type(), BlockType::Text);
    assert!(migrated.block(1).annotations.has_flag(BlockFlags::TODO));
    assert!(migrated.block(1).annotations.comments().is_empty());
}

#[test]
fn document_buffer_flag_and_comment_edits_support_undo_and_redo() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Alpha paragraph"),
        BlockData::text("Beta paragraph"),
    ]);

    assert!(doc.toggle_block_flag(0, BlockFlags::TODO, DocPos::ZERO));
    assert!(doc.block(0).annotations.has_flag(BlockFlags::TODO));
    assert!(doc.upsert_block_comment(0, BlockFlags::TODO, "Check wording", DocPos::ZERO));
    assert_eq!(doc.block(0).annotations.comments()[0].text, "Check wording");
    doc.check_invariants();

    // Undo comment edit -> bare Todo flag.
    assert!(doc.undo().is_some());
    assert!(doc.block(0).annotations.has_flag(BlockFlags::TODO));
    assert!(doc.block(0).annotations.comments().is_empty());

    // Undo flag toggle -> clean unflagged block.
    assert!(doc.undo().is_some());
    assert!(doc.block(0).annotations.is_empty());

    // Redo restores flag and comment.
    assert!(doc.redo().is_some());
    assert!(doc.block(0).annotations.has_flag(BlockFlags::TODO));
    assert!(doc.redo().is_some());
    assert_eq!(doc.block(0).annotations.comments()[0].text, "Check wording");
    doc.check_invariants();
}

#[test]
fn document_buffer_preserves_annotations_across_conversion_delete_undo_and_merge() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Alpha"),
        BlockData::text("Beta"),
    ]);
    assert!(doc.upsert_block_comment(0, BlockFlags::TODO, "Check alpha", DocPos::ZERO));
    assert!(doc.add_block_comment(1, BlockFlags::CRITIQUE, "Tighten beta", DocPos::ZERO));

    // Converting block 0 to Heading 2 preserves its annotations.
    let _ = doc.convert_block_type(0, BlockType::Heading2, DocPos::ZERO);
    assert_eq!(doc.block(0).data.block_type(), BlockType::Heading2);
    assert_eq!(doc.block(0).annotations.comments()[0].text, "Check alpha");

    // Merging block 1 into block 0 via Backspace combines both annotations, and undo separates them.
    let _ = doc.smart_backspace(DocPos::new(1, 0), None);
    assert_eq!(doc.block_count(), 1);
    assert!(doc.block(0).annotations.has_flag(BlockFlags::TODO));
    assert!(doc.block(0).annotations.has_flag(BlockFlags::CRITIQUE));
    assert_eq!(doc.block(0).annotations.comments().len(), 2);

    assert!(doc.undo().is_some());
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(0).annotations.comments().len(), 1);
    assert_eq!(doc.block(1).annotations.comments().len(), 1);

    // Deleting block 0 and undoing restores both content and annotations.
    let _ = doc.delete_block(0, DocPos::ZERO);
    assert_eq!(doc.block_count(), 1);
    assert!(doc.undo().is_some());
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(0).annotations.comments()[0].text, "Check alpha");
    doc.check_invariants();
}

#[test]
fn comment_chains_group_chronologically_by_distinct_flag_bitset() {
    let mut ann = BlockAnnotations::default();
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some("Editor"),
        "Opening metaphor mixes imagery.",
    ));
    ann.push_comment(BlockComment::new(BlockFlags::TODO, "Verify citation date."));
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some("Alexis"),
        "Swapped machinery for scaffolding.",
    ));
    ann.push_comment(BlockComment::new(
        BlockFlags::TODO.with(BlockFlags::CRITIQUE),
        "Shared concern across both flags.",
    ));

    let chains: Vec<CommentChainRef<'_>> = ann.chains();
    assert_eq!(chains.len(), 3);

    assert_eq!(chains[0].flags, BlockFlags::CRITIQUE);
    assert_eq!(chains[0].entries.len(), 2);
    assert_eq!(chains[0].entries[0].0, 0);
    assert_eq!(chains[0].entries[0].1.author.as_deref(), Some("Editor"));
    assert_eq!(chains[0].entries[0].1.text, "Opening metaphor mixes imagery.");
    assert_eq!(chains[0].entries[1].0, 2);
    assert_eq!(chains[0].entries[1].1.author.as_deref(), Some("Alexis"));
    assert_eq!(chains[0].entries[1].1.text, "Swapped machinery for scaffolding.");

    assert_eq!(chains[1].flags, BlockFlags::TODO);
    assert_eq!(chains[1].entries.len(), 1);
    assert_eq!(chains[1].entries[0].0, 1);

    assert_eq!(chains[2].flags, BlockFlags::TODO.with(BlockFlags::CRITIQUE));
    assert_eq!(chains[2].entries.len(), 1);
    assert_eq!(chains[2].entries[0].0, 3);

    // Clearing Critique drops pure Critique turns and folds the combined turn into Todo's chain.
    ann.clear_flag(BlockFlags::CRITIQUE);
    ann.check_invariants();
    let remaining = ann.chains();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].flags, BlockFlags::TODO);
    assert_eq!(remaining[0].entries.len(), 2);
    assert_eq!(remaining[0].entries[0].1.text, "Verify citation date.");
    assert_eq!(remaining[0].entries[1].1.text, "Shared concern across both flags.");
}

#[test]
fn comment_author_normalizes_whitespace_and_omits_blank_in_json_and_markdown() {
    assert_eq!(
        normalize_comment_author("  @Editor  "),
        Some("Editor".to_owned())
    );
    assert_eq!(
        normalize_comment_author("  Dr.\n  Jane\tDoe "),
        Some("Dr. Jane Doe".to_owned())
    );
    assert_eq!(normalize_comment_author("   @@@   "), None);
    assert_eq!(normalize_comment_author(""), None);

    let mut ann = BlockAnnotations::default();
    ann.push_comment(BlockComment::with_author(
        BlockFlags::TODO,
        Some("  @  "),
        "Solo note without author",
    ));
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some(" @Reviewer One\n"),
        "Tighten verb choice",
    ));
    ann.check_invariants();

    assert_eq!(ann.comments()[0].author, None);
    assert_eq!(ann.comments()[1].author.as_deref(), Some("Reviewer One"));

    let doc = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock::annotated(
        BlockData::text("Annotated paragraph."),
        ann.clone(),
    )]);
    let json = doc.to_folio_json().expect("serialize folio json");
    let val: serde_json::Value = serde_json::from_str(&json).expect("parse json");
    assert!(
        val["blocks"][0]["comments"][0].get("author").is_none(),
        "blank author must be omitted from JSON"
    );
    assert_eq!(
        val["blocks"][0]["comments"][1]["author"].as_str(),
        Some("Reviewer One")
    );

    let reloaded = DocumentBuffer::from_folio_json(&json).expect("reload json");
    reloaded.check_invariants();
    assert_eq!(reloaded.block(0).annotations, ann);

    // Legacy v0.3.0 JSON without an `author` property loads cleanly with `author: None`.
    let legacy_v03 = r#"{
        "format": "folio",
        "version": 1,
        "blocks": [
            {
                "id": 1,
                "type": "text",
                "text": "Existing paragraph.",
                "flags": ["todo"],
                "comments": [{ "flags": ["todo"], "text": "Legacy comment" }]
            }
        ]
    }"#;
    let legacy_doc = DocumentBuffer::from_folio_json(legacy_v03).expect("load v0.3.0 json");
    assert_eq!(legacy_doc.block(0).annotations.comments()[0].author, None);
    assert_eq!(
        legacy_doc.block(0).annotations.comments()[0].text,
        "Legacy comment"
    );
}

#[test]
fn markdown_round_trips_multi_turn_chains_optional_authors_and_multiline_notes() {
    let mut ann = BlockAnnotations::default();
    ann.push_comment(BlockComment::new(
        BlockFlags::TODO,
        "Verify archival citation.",
    ));
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some("Editor"),
        "Opening metaphor mixes imagery.",
    ));
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some("Alexis Purslane"),
        "Swapped machinery for scaffolding.\n\nDoes clause two land earlier now?",
    ));
    ann.push_comment(BlockComment::with_author(
        BlockFlags::CRITIQUE,
        Some("Dr: A --> B"),
        "Keep a --> b escaped across lines.\nSecond line.",
    ));

    let doc = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock::annotated(
        BlockData::text("Typography shapes reading rhythm."),
        ann.clone(),
    )]);
    let md = doc.to_markdown();
    assert!(md.contains("<!-- folio:comment todo: Verify archival citation. -->"));
    assert!(md.contains("<!-- folio:comment critique @Editor: Opening metaphor mixes imagery. -->"));
    assert!(md.contains("<!-- folio:comment critique @Alexis Purslane\n"));
    assert!(
        !md.contains("<!-- folio:comment todo @"),
        "anonymous comments must not emit an @ author marker"
    );

    let seq = parse_markdown_to_annotated_blocks_sequential(&md);
    let par = parse_markdown_to_annotated_blocks(&md);
    assert_eq!(seq.len(), 1);
    assert_eq!(seq[0].annotations, ann);
    assert_eq!(par, seq);
}

#[test]
fn document_buffer_appends_updates_and_removes_chain_turns_with_author_and_undo() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("Opening thesis.")]);

    // Blank turn is ignored without creating a comment or bumping version.
    let v0 = doc.version();
    assert!(!doc.push_block_comment(
        0,
        BlockComment::with_author(BlockFlags::CRITIQUE, Some("Editor"), "   \n\t "),
        DocPos::ZERO,
    ));
    assert_eq!(doc.version(), v0);
    assert!(doc.block(0).annotations.is_empty());

    // Append two turns into the same Critique chain.
    assert!(doc.push_block_comment(
        0,
        BlockComment::with_author(BlockFlags::CRITIQUE, Some("Editor"), "First critique turn."),
        DocPos::ZERO,
    ));
    assert!(doc.push_block_comment(
        0,
        BlockComment::with_author(
            BlockFlags::CRITIQUE,
            Some("Alexis"),
            "Reply line one.\nReply line two.",
        ),
        DocPos::ZERO,
    ));
    assert_eq!(doc.block(0).annotations.comments().len(), 2);
    assert_eq!(doc.block(0).annotations.chains().len(), 1);
    assert_eq!(doc.block(0).annotations.chains()[0].entries.len(), 2);

    // Update turn 0's text and author without disturbing turn 1.
    assert!(doc.replace_block_comment(
        0,
        0,
        BlockComment::with_author(
            BlockFlags::CRITIQUE,
            Some("Senior Editor"),
            "Revised critique turn.",
        ),
        DocPos::ZERO,
    ));
    assert_eq!(
        doc.block(0).annotations.comments()[0].author.as_deref(),
        Some("Senior Editor")
    );
    assert_eq!(
        doc.block(0).annotations.comments()[0].text,
        "Revised critique turn."
    );
    assert_eq!(
        doc.block(0).annotations.comments()[1].text,
        "Reply line one.\nReply line two."
    );

    // Clearing turn 0 to whitespace removes turn 0 while keeping turn 1 and the Critique flag.
    assert!(doc.replace_block_comment(
        0,
        0,
        BlockComment::with_author(BlockFlags::CRITIQUE, None, "   "),
        DocPos::ZERO,
    ));
    assert_eq!(doc.block(0).annotations.comments().len(), 1);
    assert_eq!(
        doc.block(0).annotations.comments()[0].author.as_deref(),
        Some("Alexis")
    );
    assert!(doc.block(0).annotations.has_flag(BlockFlags::CRITIQUE));

    // Undo restores turn 0 -> undo restores original turn 0 -> undo removes turn 1.
    assert!(doc.undo().is_some());
    assert_eq!(doc.block(0).annotations.comments().len(), 2);
    assert_eq!(
        doc.block(0).annotations.comments()[0].text,
        "Revised critique turn."
    );
    assert!(doc.undo().is_some());
    assert_eq!(
        doc.block(0).annotations.comments()[0].text,
        "First critique turn."
    );
    assert!(doc.undo().is_some());
    assert_eq!(doc.block(0).annotations.comments().len(), 1);
    doc.check_invariants();
}
