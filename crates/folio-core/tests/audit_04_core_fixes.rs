//! RED-first BDD regression scenarios and stateless PBTs for Audit 04 findings
//! F-17, F-18, F-20, F-21, F-22, F-23, F-24, and F-25 (`fol-qzdo`).

use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockContentChange, BlockData, BlockFlags,
    BlockKind, BlockText, CalloutKind, CommandEffect, DocPos, DocumentBuffer, DocumentMetadata,
    EditorCommand, EditorSession, EntityCategory, EntityEntry, InlineKind, Key, KeyOutcome,
    KeyStroke, KeymapDispatcher, KeymapMode, Modifiers, ScriptElementKind, build_zip_archive,
    compute_smart_typography, detect_active_citation_trigger, detect_active_entity_trigger,
    import_fadein, import_fountain, parse_block, parse_inlines,
    parse_markdown_to_annotated_blocks, parse_markdown_to_annotated_blocks_sequential,
    should_open_local_path_in_folio, step_word_backward, step_word_forward, table_to_xlsx,
    word_range_at,
};
use proptest::prelude::*;
use std::io::{Read as _, Write as _};
use std::path::Path;

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// =============================================================================
// F-17: Unicode case-folding byte-offset mapping in Emacs ISearch
// =============================================================================

#[test]
fn f17_isearch_maps_unicode_case_folding_byte_offsets() {
    // Expanding lowercase: 'İ' (2 bytes) -> "i\u{0307}" (3 bytes) shifts lower offsets by +1.
    let doc_tr = DocumentBuffer::from_blocks(vec![BlockData::text("İstanbul hello")]);
    let mut sess = EditorSession::new();
    let _ = sess.execute(&mut doc_tr.clone(), EditorCommand::ISearchForward);
    for ch in "hello".chars() {
        sess.isearch_push_char(&doc_tr, ch);
    }
    let m = sess
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone())
        .expect("forward ISearch must find 'hello' after 'İstanbul'");
    assert_eq!(doc_tr.extract_range_text(m.clone()), "hello");
    assert_eq!(m, DocPos::new(0, 10)..DocPos::new(0, 15));

    // Backward ISearch on the same expanding-case text.
    let mut sess_back = EditorSession::new();
    sess_back.cursor = doc_tr.end_pos();
    let _ = sess_back.execute(&mut doc_tr.clone(), EditorCommand::ISearchBackward);
    for ch in "hello".chars() {
        sess_back.isearch_push_char(&doc_tr, ch);
    }
    let mb = sess_back
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone())
        .expect("backward ISearch must find 'hello' after 'İstanbul'");
    assert_eq!(doc_tr.extract_range_text(mb.clone()), "hello");
    assert_eq!(mb, DocPos::new(0, 10)..DocPos::new(0, 15));

    // Shrinking lowercase: 'ẞ' (3 bytes) -> 'ß' (2 bytes) shifts lower offsets by -1.
    let doc_de = DocumentBuffer::from_blocks(vec![BlockData::text("ẞ hello")]);
    let mut sess_de = EditorSession::new();
    let _ = sess_de.execute(&mut doc_de.clone(), EditorCommand::ISearchForward);
    for ch in "hello".chars() {
        sess_de.isearch_push_char(&doc_de, ch);
    }
    let m_de = sess_de
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone())
        .expect("forward ISearch must find 'hello' after 'ẞ'");
    assert_eq!(doc_de.extract_range_text(m_de.clone()), "hello");
    assert_eq!(m_de, DocPos::new(0, 4)..DocPos::new(0, 9));

    // Matching the case-folded character itself: "ß" matches "ẞ" (0..3).
    let mut sess_ss = EditorSession::new();
    let _ = sess_ss.execute(&mut doc_de.clone(), EditorCommand::ISearchForward);
    sess_ss.isearch_push_char(&doc_de, 'ß');
    let m_ss = sess_ss
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone())
        .expect("ISearch for 'ß' must match 'ẞ'");
    assert_eq!(doc_de.extract_range_text(m_ss.clone()), "ẞ");
    assert_eq!(m_ss, DocPos::new(0, 0)..DocPos::new(0, 3));

    // Matching a prefix inside an expanding lowercase ('i' inside 'İ' -> "i\u{0307}") must
    // still return a valid, non-empty char-boundary range covering 'İ'.
    let mut sess_i = EditorSession::new();
    let _ = sess_i.execute(&mut doc_tr.clone(), EditorCommand::ISearchForward);
    sess_i.isearch_push_char(&doc_tr, 'i');
    let m_i = sess_i
        .isearch
        .as_ref()
        .and_then(|s| s.matched_range.clone())
        .expect("ISearch for 'i' in 'İstanbul' must match 'İ'");
    assert_eq!(doc_tr.extract_range_text(m_i.clone()), "İ");
    assert_eq!(m_i, DocPos::new(0, 0)..DocPos::new(0, 2));
}

// =============================================================================
// F-18: Kill-line no-op, smart-dash selection, bounded word motion, Shift+PageUp/Down
// =============================================================================

#[test]
fn f18_kill_line_noop_before_non_mergeable_block_preserves_kill_ring_and_clipboard() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("hello"),
        BlockData::code("rust", "let x = 1;"),
    ]);
    let mut sess = EditorSession::new();
    sess.kill_ring.push("saved".to_owned(), false, false);
    sess.cursor = DocPos::new(0, 5);
    let prev_version = doc.version();

    let effect = sess.execute(&mut doc, EditorCommand::KillLine);
    assert_eq!(effect, CommandEffect::Handled);
    assert_eq!(doc.version(), prev_version);
    assert_eq!(sess.kill_ring.current(), Some("saved"));
}

#[test]
fn f18_smart_dash_does_not_eat_unselected_hyphen_before_selection() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("foo-world")]);
    let mut sess = EditorSession::new();
    sess.mark = Some(DocPos::new(0, 4));
    sess.mark_from_shift = true;
    sess.cursor = DocPos::new(0, 9);

    sess.insert_typed_text(&mut doc, "-", true);
    assert_eq!(doc.block_text(0), "foo--");
    assert_eq!(sess.cursor, DocPos::new(0, 5));
    assert_eq!(sess.selection(), None);
}

#[test]
fn f18_word_motion_unifies_underscore_and_bounds_empty_block_scans() {
    let doc = DocumentBuffer::from_blocks(vec![BlockData::text("foo_bar baz")]);
    assert_eq!(word_range_at("foo_bar baz", 0), 0..7);
    assert_eq!(step_word_forward(&doc, DocPos::ZERO), DocPos::new(0, 7));
    assert_eq!(
        step_word_backward(&doc, DocPos::new(0, 7)),
        DocPos::new(0, 0)
    );

    // Long run of empty blocks must stop within a bounded window instead of scanning O(B).
    let mut blocks: Vec<BlockData> = (0..2_000).map(|_| BlockData::text("")).collect();
    blocks.push(BlockData::text("tail"));
    let big = DocumentBuffer::from_blocks(blocks);
    let fwd = step_word_forward(&big, DocPos::ZERO);
    assert!(
        fwd.block > 0 && fwd.block <= 128,
        "step_word_forward scanned unbounded blocks: landed at {fwd:?}"
    );
    let back = step_word_backward(&big, DocPos::new(1_999, 0));
    assert!(
        back.block < 1_999 && back.block >= 1_999 - 128,
        "step_word_backward scanned unbounded blocks: landed at {back:?}"
    );
}

#[test]
fn f18_shift_page_up_and_page_down_extend_selection() {
    for mode in [KeymapMode::Cua, KeymapMode::Emacs] {
        let mut km = KeymapDispatcher::new(mode);
        assert_eq!(
            km.dispatch(KeyStroke::new(Key::PageDown, Modifiers::SHIFT)),
            KeyOutcome::Command(EditorCommand::SelectPageDown)
        );
        assert_eq!(
            km.dispatch(KeyStroke::new(Key::PageUp, Modifiers::SHIFT)),
            KeyOutcome::Command(EditorCommand::SelectPageUp)
        );
    }

    let blocks: Vec<BlockData> = (0..30)
        .map(|i| BlockData::text(format!("Line {i}")))
        .collect();
    let mut doc = DocumentBuffer::from_blocks(blocks);
    let mut sess = EditorSession::new();

    let _ = sess.execute(&mut doc, EditorCommand::SelectPageDown);
    assert_eq!(sess.cursor.block, 16);
    assert_eq!(
        sess.selection(),
        Some(DocPos::ZERO..DocPos::new(16, 0))
    );

    let _ = sess.execute(&mut doc, EditorCommand::SelectPageUp);
    assert_eq!(sess.cursor, DocPos::ZERO);
    assert_eq!(sess.mark, Some(DocPos::ZERO));
    sess.check_invariants(&doc);
}

// =============================================================================
// F-20: Fountain title-page parser preserves notes and arbitrary valid keys
// =============================================================================

#[test]
fn f20_fountain_title_page_preserves_notes_and_arbitrary_keys() {
    let fountain = "\
Title: Pilot
Author: Jane Doe
Source: Based on the novel
Copyright: (c) 2026 Studio
Episode: 101
Story By: Alice
Notes: Draft remarks
   Second note line

INT. OFFICE - DAY

Jane sits at her desk.
";
    let doc = import_fountain(fountain);
    doc.check_invariants();

    let meta = doc
        .document_metadata()
        .expect("title page with custom keys must parse as DocumentMetadata");
    assert_eq!(meta.title, "Pilot");
    assert_eq!(meta.author, "Jane Doe");
    assert_eq!(meta.abstract_text, "Draft remarks\nSecond note line");
    assert!(
        meta.extra_yaml.iter().any(|e| e.starts_with("source:")),
        "expected source in extra_yaml, got {:?}",
        meta.extra_yaml
    );
    assert!(
        meta.extra_yaml.iter().any(|e| e.starts_with("copyright:")),
        "expected copyright in extra_yaml, got {:?}",
        meta.extra_yaml
    );
    assert!(
        meta.extra_yaml.iter().any(|e| e.starts_with("episode:")),
        "expected episode in extra_yaml, got {:?}",
        meta.extra_yaml
    );
    assert!(
        meta.extra_yaml.iter().any(|e| e.starts_with("story_by:")),
        "expected story_by in extra_yaml, got {:?}",
        meta.extra_yaml
    );
    assert_eq!(
        doc.block(1).data,
        BlockData::script(ScriptElementKind::SceneHeading, "INT. OFFICE - DAY")
    );

    // Markdown frontmatter round-trip must preserve extra_yaml and abstract_text losslessly.
    let md = doc.to_markdown();
    let reparsed = DocumentBuffer::from_markdown(&md);
    reparsed.check_invariants();
    assert_eq!(reparsed.document_metadata(), Some(meta));

    // Leading transitions like `CUT TO:` without any known title-page key stay Transitions.
    let no_tp = import_fountain("CUT TO:\n\nINT. OFFICE - DAY\n");
    no_tp.check_invariants();
    assert!(no_tp.document_metadata().is_none());
    assert_eq!(
        no_tp.block(0).data,
        BlockData::script(ScriptElementKind::Transition, "CUT TO:")
    );
}

// =============================================================================
// F-21: Smart typography skips Table and applies to Callout
// =============================================================================

#[test]
fn f21_smart_typography_skips_table_and_applies_to_callout() {
    let table = BlockData::Table {
        headers: vec!["A".into(), "B".into()],
        rows: vec![vec!["1".into(), "2".into()]],
        raw_edit: None,
    };
    assert_eq!(compute_smart_typography(&table, "| -", "-"), None);
    assert_eq!(compute_smart_typography(&table, "| ", "\""), None);
    assert_eq!(compute_smart_typography(&table, "| ", "'"), None);

    let callout = BlockData::callout(CalloutKind::Note, "");
    assert!(compute_smart_typography(&callout, "a -", "-").is_some());
    assert!(compute_smart_typography(&callout, "", "\"").is_some());
}

// =============================================================================
// F-22: Multi-link peeling, parens in link URLs, UTF-8 truncated-scalar sniffing
// =============================================================================

#[test]
fn f22_inline_link_does_not_peel_across_two_links() {
    let raw = "[a](https://a.test) and [b](https://b.test)";
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(raw)]);
    let full = DocPos::ZERO..DocPos::new(0, raw.len());
    assert_eq!(doc.active_inline_formats(full.clone()).link_url, None);

    let v0 = doc.version();
    let _ = doc.apply_inline_link(full, "", DocPos::ZERO);
    assert_eq!(doc.version(), v0);
    assert_eq!(doc.block_text(0), raw);

    // Selecting between `[` of first link and `](` of second link must not peel outward either.
    let inner = DocPos::new(0, 1)..DocPos::new(0, "[a](https://a.test) and [b".len());
    assert_eq!(doc.active_inline_formats(inner).link_url, None);
}

#[test]
fn f22_link_urls_with_parentheses_apply_and_parse_without_truncation() {
    let wiki = "https://en.wikipedia.org/wiki/Rust_(programming_language)";

    // 1. Hand-written Markdown link with balanced parens parses intact in `parse_inlines`.
    let raw = format!("See [Rust]({wiki}) now.");
    let spans = parse_inlines(&raw, 0);
    let links: Vec<(&str, &str)> = spans
        .iter()
        .filter_map(|s| match &s.kind {
            InlineKind::Link { url } => Some((&raw[s.content_range.clone()], url.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(links, vec![("Rust", wiki)]);
    assert_eq!(spans[0].raw_range, 4..(4 + "[Rust](".len() + wiki.len() + 1));

    // 2. `apply_inline_link` on a URL containing parentheses emits valid parseable Markdown.
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("Read Rust guide")]);
    let sel = DocPos::new(0, 5)..DocPos::new(0, 9); // "Rust"
    let (_, next_sel) = doc.apply_inline_link(sel, wiki, DocPos::new(0, 9));
    let emitted = doc.block_text(0).into_owned();
    let parsed = parse_inlines(&emitted, 0);
    assert_eq!(parsed.len(), 1, "emitted link must parse as one link: {emitted:?}");
    assert_eq!(&emitted[parsed[0].content_range.clone()], "Rust");
    assert_eq!(
        &emitted[parsed[0].raw_range.end..],
        " guide",
        "no trailing ')' may leak outside link: {emitted:?}"
    );
    assert_eq!(doc.extract_range_text(next_sel.clone()), "Rust");
    assert!(doc.active_inline_formats(next_sel).link_url.is_some());

    // 3. Verbatim balanced-paren link peels cleanly in `active_inline_formats` and unlink.
    let mut doc2 = DocumentBuffer::from_blocks(vec![BlockData::text(&raw)]);
    let link_sel = DocPos::new(0, 4)..DocPos::new(0, 4 + "[Rust](".len() + wiki.len() + 1);
    assert_eq!(
        doc2.active_inline_formats(link_sel.clone()).link_url.as_deref(),
        Some(wiki)
    );
    let _ = doc2.apply_inline_link(link_sel, "", DocPos::new(0, 4));
    assert_eq!(doc2.block_text(0), "See Rust now.");
}

#[test]
fn f22_should_open_local_path_accepts_truncated_utf8_prefix_and_rejects_invalid() {
    // 4096-byte sample where a 3-byte '€' ([0xE2, 0x82, 0xAC]) starts at byte 4094.
    let mut truncated = vec![b'a'; 4094];
    truncated.extend_from_slice(&[0xE2, 0x82]);
    assert_eq!(truncated.len(), 4096);
    assert!(should_open_local_path_in_folio(
        Path::new("notes"),
        false,
        Some(&truncated)
    ));

    // Genuine invalid UTF-8 sequence inside sample is still rejected.
    let invalid = [b'a', 0xE2, 0x28, 0xA1, b'b'];
    assert!(!should_open_local_path_in_folio(
        Path::new("notes"),
        false,
        Some(&invalid)
    ));

    // NUL byte is still rejected.
    assert!(!should_open_local_path_in_folio(
        Path::new("notes"),
        false,
        Some(b"hello\0world")
    ));
}

// =============================================================================
// F-23: Unfloored byte ranges, DocumentMetadata skip, BlockEvalPool Markdown load
// =============================================================================

#[test]
fn f23_unfloored_byte_range_and_metadata_skip_in_apply_text_replacements() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(DocumentMetadata {
            title: "Doc".into(),
            ..DocumentMetadata::default()
        }),
        BlockData::text("café world"),
    ]);
    let _ = doc.take_pending_content_changes();

    // Standalone 0..0 edit on DocumentMetadata must be skipped completely.
    let v0 = doc.version();
    let u0 = doc.undo_log_len();
    let noop_out = doc.apply_text_replacements(&[(0, 0..0, "ignored".to_owned())], DocPos::ZERO);
    assert_eq!(noop_out.version, v0);
    assert_eq!(doc.undo_log_len(), u0);
    assert!(doc.take_pending_content_changes().is_empty());

    // In "café world", 'é' occupies bytes 3..5. Passing unfloored 4..5 must floor to 3..5
    // consistently across text replacement, pending_content_changes, and TextEditUndo.
    let _ = doc.apply_text_replacements(
        &[(0, 0..0, "ignored".to_owned()), (1, 4..5, "e".to_owned())],
        DocPos::new(1, 0),
    );
    assert_eq!(doc.block_text(1), "cafe world");
    let changes = doc.take_pending_content_changes();
    assert_eq!(changes.len(), 1);
    match changes[0] {
        BlockContentChange::TextEdit {
            block_id,
            byte_start,
            byte_end,
            inserted_len,
        } => {
            assert_eq!(block_id, doc.block(1).id);
            assert_eq!(byte_start, 3);
            assert_eq!(byte_end, 5);
            assert_eq!(inserted_len, 1);
        }
        other => panic!("expected TextEdit, got {other:?}"),
    }

    // Undo must restore exact original UTF-8 text cleanly.
    assert!(doc.undo().is_some());
    assert_eq!(doc.block_text(1), "café world");
    doc.check_invariants();
}

#[test]
fn f23_large_markdown_parallel_load_matches_sequential() {
    let mut md = String::from("---\ntitle: Big Book\n---\n\n");
    for i in 0..3_500 {
        md.push_str(&format!(
            "## Chapter {i}\n\nParagraph {i} with some prose and **emphasis** to exceed parallel threshold.\n\n"
        ));
    }
    assert!(md.len() > 300_000);
    let par_blocks = parse_markdown_to_annotated_blocks(&md);
    let seq_blocks = parse_markdown_to_annotated_blocks_sequential(&md);
    assert_eq!(par_blocks, seq_blocks);

    let par_doc = DocumentBuffer::from_markdown(&md);
    let seq_doc = DocumentBuffer::from_annotated_blocks(seq_blocks);
    par_doc.check_invariants();
    assert_eq!(par_doc.block_count(), seq_doc.block_count());
    assert_eq!(par_doc.to_markdown(), seq_doc.to_markdown());
}

// =============================================================================
// F-24: BlockText::len_lines() agreement and cycle_alt single-line normalization
// =============================================================================

#[test]
fn f24_block_text_len_lines_matches_between_compact_and_rope() {
    let sample = "a\u{2028}b\u{2029}c\x0Cd\x0Be\rf\u{0085}g\nh\ni";
    let compact = BlockText::from(sample);
    assert!(compact.is_compact());
    assert_eq!(compact.len_lines(), 3);

    let padded = format!("{sample}{}", "x".repeat(3_000));
    let rope = BlockText::from(padded);
    assert!(!rope.is_compact());
    assert_eq!(rope.len_lines(), 3);
}

#[test]
fn f24_cycle_alt_normalizes_and_conserves_single_line_alt_multiset() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "Active beat.",
    )]);
    assert!(doc.add_block_comment(0, BlockFlags::ALT, "Alt line 1\nAlt line 2", DocPos::ZERO));
    assert_eq!(
        doc.block_annotations_at(0).comments()[0].text.as_cow().as_ref(),
        "Alt line 1 Alt line 2"
    );

    let multiset = |d: &DocumentBuffer| -> Vec<String> {
        let mut v = vec![d.block_text(0).into_owned()];
        for c in d.block_annotations_at(0).comments() {
            if c.flags.contains(BlockFlags::ALT) {
                v.push(c.text.to_string());
            }
        }
        v.sort();
        v
    };
    let initial = multiset(&doc);
    assert!(doc.cycle_alt(0, true, DocPos::ZERO).is_some());
    assert_eq!(multiset(&doc), initial);
    assert!(doc.cycle_alt(0, false, DocPos::ZERO).is_some());
    assert_eq!(multiset(&doc), initial);
    doc.check_invariants();

    // Even when a multi-line Alt comment enters via `from_annotated_blocks`, cycling keeps
    // every variant single-line and conserves the normalized multiset thereafter.
    let mut ann = BlockAnnotations::default();
    ann.push_comment(BlockComment::new(BlockFlags::ALT, "First\nSecond"));
    let mut doc2 = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock::annotated(
        BlockData::text("Main"),
        ann,
    )]);
    assert!(doc2.cycle_alt(0, true, DocPos::ZERO).is_some());
    let after_first = multiset(&doc2);
    assert_eq!(after_first, vec!["First Second".to_owned(), "Main".to_owned()]);
    assert!(doc2.cycle_alt(0, true, DocPos::ZERO).is_some());
    assert_eq!(multiset(&doc2), after_first);
    doc2.check_invariants();
}

// =============================================================================
// F-25: Autocomplete backticks, split_table_row, YAML aliases & empty name,
//       table_export XML/Excel/ZIP, fadein ZIP encryption & inflated size
// =============================================================================

#[test]
fn f25_autocomplete_triggers_handle_escaped_and_multi_backtick_spans() {
    // Escaped backtick before trigger must not disable autocomplete.
    let e1 = detect_active_entity_trigger(r"Escaped \` [[Ma", 15)
        .expect("entity trigger after escaped backtick");
    assert_eq!(e1.query, "Ma");
    let c1 = detect_active_citation_trigger(r"Escaped \` [@knuth", 18)
        .expect("citation trigger after escaped backtick");
    assert_eq!(c1.query, "knuth");

    // Closed double-backtick span containing a single backtick must not disable autocomplete.
    let s_ent = "Use `` ` `` then [[Ma";
    let e2 = detect_active_entity_trigger(s_ent, s_ent.len())
        .expect("entity trigger after closed multi-backtick span");
    assert_eq!(e2.query, "Ma");
    let s_cit = "Use `` ` `` then [@knuth";
    let c2 = detect_active_citation_trigger(s_cit, s_cit.len())
        .expect("citation trigger after closed multi-backtick span");
    assert_eq!(c2.query, "knuth");

    // Unclosed double-backtick span containing a single backtick must suppress autocomplete.
    let open_ent = "Use `` code ` [[Ma";
    assert!(detect_active_entity_trigger(open_ent, open_ent.len()).is_none());
    let open_cit = "Use `` code ` [@knuth";
    assert!(detect_active_citation_trigger(open_cit, open_cit.len()).is_none());
}

#[test]
fn f25_markdown_parse_block_table_respects_escaped_pipes() {
    let raw = "| A \\| B | C |\n| --- | --- |\n| 1 \\| 2 | 3 |";
    let parsed = parse_block(raw);
    match parsed.kind {
        BlockKind::Table { headers, rows, .. } => {
            assert_eq!(headers, vec!["A | B", "C"]);
            assert_eq!(rows, vec![vec!["1 | 2", "3"]]);
        }
        other => panic!("expected Table, got {other:?}"),
    }
}

#[test]
fn f25_yaml_frontmatter_equal_indent_aliases_and_empty_canonical_name_guard() {
    let md = "\
---
entities:
  - name: Mara
    category: character
    aliases:
    - Detective
    - Investigator
  - name: Eliot
    category: character
---

Mara met Eliot.
";
    let doc = DocumentBuffer::from_markdown(md);
    doc.check_invariants();
    let meta = doc.document_metadata().expect("metadata");
    assert_eq!(meta.entities.len(), 2);
    assert_eq!(meta.entities[0].canonical_name, "Mara");
    assert_eq!(meta.entities[0].aliases, vec!["Detective", "Investigator"]);
    assert_eq!(meta.entities[1].canonical_name, "Eliot");

    // Empty/whitespace canonical_name entries are stripped by canonicalization and guarded by invariants.
    let dirty_meta = DocumentMetadata {
        entities: vec![
            EntityEntry {
                canonical_name: "   ".into(),
                category: EntityCategory::Character,
                aliases: vec!["Ghost".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Valid".into(),
                category: EntityCategory::Term,
                aliases: vec![],
                case_sensitive: false,
            },
        ],
        ..DocumentMetadata::default()
    };
    let doc2 = DocumentBuffer::from_blocks(vec![BlockData::document_metadata(dirty_meta)]);
    doc2.check_invariants();
    let clean_meta = doc2.document_metadata().expect("clean metadata");
    assert_eq!(clean_meta.entities.len(), 1);
    assert_eq!(clean_meta.entities[0].canonical_name, "Valid");
}

#[test]
fn f25_table_export_strips_nonchars_caps_excel_digits_and_guards_zip() {
    let headers = vec!["ID".into(), "Note".into(), "Exact15".into()];
    let rows = vec![vec![
        "1234567890123456".into(),
        "ok\u{fffe}mid\u{ffff}end".into(),
        "123456789012345".into(),
    ]];
    let xlsx = table_to_xlsx(&headers, &rows);

    // Extract xl/worksheets/sheet1.xml from the generated ZIP.
    let sheet_xml = extract_zip_entry(&xlsx, "xl/worksheets/sheet1.xml");
    assert!(
        !sheet_xml.contains('\u{fffe}') && !sheet_xml.contains('\u{ffff}'),
        "XML 1.0 non-characters must be stripped: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains("<t xml:space=\"preserve\">okmidend</t>"),
        "expected cleaned note cell in {sheet_xml}"
    );
    assert!(
        sheet_xml.contains("t=\"inlineStr\"><is><t xml:space=\"preserve\">1234567890123456</t></is>"),
        "16-digit numeric ID must stay string in Excel: {sheet_xml}"
    );
    assert!(
        sheet_xml.contains("<v>123456789012345</v>"),
        "15-digit number must remain numeric in Excel: {sheet_xml}"
    );

    // Entry name exceeding u16::MAX must panic rather than silently truncating.
    let huge_name = "a".repeat(usize::from(u16::MAX) + 1);
    let res = std::panic::catch_unwind(|| build_zip_archive(&[(huge_name.as_str(), b"x")]));
    assert!(res.is_err(), "oversized ZIP entry name must fail bounds check");
}

#[test]
fn f25_fadein_rejects_encrypted_zip_and_inflated_size_mismatch() {
    let xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><document><paragraphs><para><style basestyle=\"Action\"/><text>Hello.</text></para></paragraphs></document>";

    // 1. Central directory encrypted bit (bit 0 = 0x0001).
    let mut enc_cd = build_zip_archive(&[("document.xml", xml)]);
    let cd_pos = enc_cd
        .windows(4)
        .position(|w| w == [0x50, 0x4b, 0x01, 0x02])
        .expect("central dir header");
    enc_cd[cd_pos + 8] |= 0x01;
    let err_cd = import_fadein(&enc_cd).expect_err("encrypted CD entry must fail");
    assert!(
        err_cd.to_ascii_lowercase().contains("encrypt"),
        "expected encryption error, got: {err_cd}"
    );

    // 2. Local header encrypted bit (bit 0 = 0x0001).
    let mut enc_local = build_zip_archive(&[("document.xml", xml)]);
    enc_local[6] |= 0x01;
    let err_local = import_fadein(&enc_local).expect_err("encrypted local entry must fail");
    assert!(
        err_local.to_ascii_lowercase().contains("encrypt"),
        "expected encryption error, got: {err_local}"
    );

    // 3. Deflated entry with valid CRC-32 for inflated payload, but mismatched declared uncomp_size.
    let mut bad_size = build_custom_deflate_zip("document.xml", xml, (xml.len() + 7) as u32);
    let err_size = import_fadein(&bad_size).expect_err("inflated size mismatch must fail");
    assert!(
        err_size.to_ascii_lowercase().contains("size"),
        "expected size mismatch error, got: {err_size}"
    );
    // Sanity: setting exact uncomp_size makes it import cleanly.
    bad_size = build_custom_deflate_zip("document.xml", xml, xml.len() as u32);
    assert!(import_fadein(&bad_size).is_ok());
}

fn build_custom_deflate_zip(name: &str, plain: &[u8], declared_uncomp: u32) -> Vec<u8> {
    let mut crc = Crc::new();
    crc.update(plain);
    let crc32 = crc.sum();
    let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
    enc.write_all(plain).expect("deflate write");
    let comp = enc.finish().expect("deflate finish");

    let mut out = Vec::new();
    let name_b = name.as_bytes();
    let comp_len = comp.len() as u32;
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&declared_uncomp.to_le_bytes());
    out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(name_b);
    out.extend_from_slice(&comp);

    let cd_offset = out.len() as u32;
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&crc32.to_le_bytes());
    out.extend_from_slice(&comp_len.to_le_bytes());
    out.extend_from_slice(&declared_uncomp.to_le_bytes());
    out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(name_b);
    let cd_size = (out.len() as u32) - cd_offset;

    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn extract_zip_entry(bytes: &[u8], target: &str) -> String {
    let eocd_pos = bytes
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .expect("EOCD");
    let count = u16::from_le_bytes([bytes[eocd_pos + 10], bytes[eocd_pos + 11]]) as usize;
    let mut cur = u32::from_le_bytes([
        bytes[eocd_pos + 16],
        bytes[eocd_pos + 17],
        bytes[eocd_pos + 18],
        bytes[eocd_pos + 19],
    ]) as usize;
    for _ in 0..count {
        let comp_size = u32::from_le_bytes([
            bytes[cur + 20],
            bytes[cur + 21],
            bytes[cur + 22],
            bytes[cur + 23],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[cur + 28], bytes[cur + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cur + 30], bytes[cur + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cur + 32], bytes[cur + 33]]) as usize;
        let local_off = u32::from_le_bytes([
            bytes[cur + 42],
            bytes[cur + 43],
            bytes[cur + 44],
            bytes[cur + 45],
        ]) as usize;
        let name = std::str::from_utf8(&bytes[cur + 46..cur + 46 + name_len]).expect("utf8");
        cur += 46 + name_len + extra_len + comment_len;
        if name == target {
            let l_name = u16::from_le_bytes([bytes[local_off + 26], bytes[local_off + 27]]) as usize;
            let l_extra =
                u16::from_le_bytes([bytes[local_off + 28], bytes[local_off + 29]]) as usize;
            let data = &bytes[local_off + 30 + l_name + l_extra..local_off + 30 + l_name + l_extra + comp_size];
            let mut plain = String::new();
            DeflateDecoder::new(data)
                .read_to_string(&mut plain)
                .expect("inflate");
            return plain;
        }
    }
    panic!("entry {target} not found in zip");
}

// =============================================================================
// Level 2 Stateless PBTs
// =============================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 64),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn prop_f17_isearch_unicode_case_folding_returns_exact_char_boundary_matches(
        prefix in "[İẞßéa-zA-Z ]{0,16}",
        suffix in "[İẞßéa-zA-Z ]{0,16}",
        needle in prop_oneof![Just("hello"), Just("ß"), Just("abc"), Just("é")],
        reverse in any::<bool>(),
    ) {
        let text = format!("{prefix}{needle}{suffix}");
        let doc = DocumentBuffer::from_blocks(vec![BlockData::text(&text)]);
        let mut sess = EditorSession::new();
        if reverse {
            sess.cursor = doc.end_pos();
            let _ = sess.execute(&mut doc.clone(), EditorCommand::ISearchBackward);
        } else {
            let _ = sess.execute(&mut doc.clone(), EditorCommand::ISearchForward);
        }
        for ch in needle.chars() {
            sess.isearch_push_char(&doc, ch);
        }
        let m = sess
            .isearch
            .as_ref()
            .and_then(|s| s.matched_range.clone())
            .expect("needle present in text must be found");
        prop_assert!(text.is_char_boundary(m.start.offset));
        prop_assert!(text.is_char_boundary(m.end.offset));
        prop_assert!(m.start.offset < m.end.offset);
        let matched = &text[m.start.offset..m.end.offset];
        prop_assert!(
            matched.to_lowercase().contains(&needle.to_lowercase()),
            "matched {matched:?} did not fold-match {needle:?} in {text:?}"
        );
    }

    #[test]
    fn prop_f24_block_text_len_lines_matches_lf_count_in_compact_and_rope(
        body in "[a-z\n\r\x0B\x0C\u{0085}\u{2028}\u{2029}]{0,64}",
    ) {
        let expected = 1 + body.bytes().filter(|&b| b == b'\n').count();
        let compact = BlockText::from(body.as_str());
        prop_assert!(compact.is_compact());
        prop_assert_eq!(compact.len_lines(), expected);

        let rope = BlockText::from(format!("{body}{}", "a".repeat(2_500)));
        prop_assert!(!rope.is_compact());
        prop_assert_eq!(rope.len_lines(), expected);
    }
}
