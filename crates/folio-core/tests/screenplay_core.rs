//! Tier 1 (unit) + Level 2 (property-based) tests for Folio's composable screenplay
//! block model, extended flags, `BlockSummary` queries, editing transitions, `Alt` cycling,
//! and lossless `.folio` JSON / `.md` round-trip.

use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlagKind, BlockFlags,
    BlockType, DocPos, DocumentBuffer, DocumentMetadata, EditorSession, FolioDocumentFile,
    ScriptElementKind,
};
use proptest::prelude::*;
use std::collections::BTreeMap;

// =============================================================================
// 1. ScriptElementKind and BlockData::Script
// =============================================================================

#[test]
fn script_element_kind_metadata_and_serde_round_trip() {
    assert_eq!(ScriptElementKind::ALL.len(), 7);
    let expected = [
        (ScriptElementKind::SceneHeading, "scene_heading", "Scene Heading", true, true),
        (ScriptElementKind::Action, "action", "Action", false, false),
        (ScriptElementKind::Character, "character", "Character", true, true),
        (ScriptElementKind::Parenthetical, "parenthetical", "Parenthetical", false, true),
        (ScriptElementKind::Dialogue, "dialogue", "Dialogue", false, false),
        (ScriptElementKind::Transition, "transition", "Transition", true, false),
        (ScriptElementKind::Shot, "shot", "Shot", true, true),
    ];

    for (idx, (kind, name, label, uppercase, keep_with_next)) in expected.into_iter().enumerate() {
        assert_eq!(ScriptElementKind::ALL[idx], kind);
        assert_eq!(kind.as_str(), name);
        assert_eq!(ScriptElementKind::from_str_name(name), Some(kind));
        assert_eq!(
            ScriptElementKind::from_str_name(&name.to_ascii_uppercase()),
            Some(kind)
        );
        assert_eq!(kind.label(), label);
        assert_eq!(kind.is_uppercase(), uppercase);
        assert_eq!(kind.is_keep_with_next(), keep_with_next);

        let json = serde_json::to_string(&kind).expect("serialize ScriptElementKind");
        assert_eq!(json, format!("\"{name}\""));
        let decoded: ScriptElementKind =
            serde_json::from_str(&json).expect("deserialize ScriptElementKind");
        assert_eq!(decoded, kind);
    }
    assert_eq!(ScriptElementKind::from_str_name("unknown"), None);
}

#[test]
fn block_data_script_constructors_helpers_and_inline_markdown() {
    let sh = BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFE - DAY");
    assert!(sh.is_script());
    assert_eq!(sh.script_kind(), Some(ScriptElementKind::SceneHeading));
    assert!(!sh.is_dual_character());
    assert!(sh.is_text_bearing());
    assert!(sh.supports_inline_markdown());
    assert_eq!(sh.editable_text(), "INT. CAFE - DAY");
    assert_eq!(sh.block_type(), BlockType::SceneHeading);

    let dual_char = BlockData::script_dual_character("MARA");
    assert!(dual_char.is_script());
    assert_eq!(dual_char.script_kind(), Some(ScriptElementKind::Character));
    assert!(dual_char.is_dual_character());
    assert_eq!(dual_char.block_type(), BlockType::Character);

    let mut dlg = BlockData::script(ScriptElementKind::Dialogue, "I *really* mean it.");
    let proj = folio_core::project_block_data(&dlg, None, |_| None);
    assert_eq!(proj.display_text, "I really mean it.");
    let (removed, delta) = dlg.replace_editable_range_incremental(2..10, "**truly**");
    assert_eq!(removed, "*really*");
    assert_eq!(delta, Some(0));
    assert_eq!(dlg.editable_text(), "I **truly** mean it.");
}

#[test]
fn block_data_script_sanitizes_dual_on_conversion_and_deserialization() {
    let dual_char = BlockData::script_dual_character("MARA");
    let converted = dual_char.converted_to(BlockType::Action);
    assert_eq!(
        converted,
        BlockData::script(ScriptElementKind::Action, "MARA")
    );
    assert!(!converted.is_dual_character());

    let prose = BlockData::text("Hello");
    assert!(!prose.is_script());
    assert_eq!(prose.script_kind(), None);
    assert!(!prose.is_dual_character());
    assert!(prose.is_text_bearing());
    assert!(!BlockData::Divider.is_text_bearing());

    // Deserializing corrupted JSON with `"dual": true` on non-Character sanitizes dual to false.
    let bad_json = r#"{
        "format": "folio",
        "version": 1,
        "blocks": [
            {"id": 1, "type": "script", "kind": "action", "text": "He walks.", "dual": true},
            {"id": 2, "type": "script", "kind": "dialogue", "text": "Wait.", "dual": true},
            {"id": 3, "type": "script", "kind": "character", "text": "JONAH", "dual": true}
        ]
    }"#;
    let doc = DocumentBuffer::from_folio_json(bad_json).expect("sanitize on json load");
    doc.check_invariants();
    assert!(!doc.block(0).data.is_dual_character());
    assert_eq!(
        doc.block(0).data,
        BlockData::script(ScriptElementKind::Action, "He walks.")
    );
    assert_eq!(
        doc.block(1).data,
        BlockData::script(ScriptElementKind::Dialogue, "Wait.")
    );
    assert!(doc.block(2).data.is_dual_character());
}

// =============================================================================
// 2. Unified DocumentMetadata title-page fields and legacy v1 JSON migration
// =============================================================================

#[test]
fn unified_document_metadata_title_page_round_trips_json_and_markdown() {
    let doc_plain = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. STATION - NIGHT",
    )]);
    assert_eq!(doc_plain.document_metadata(), None);
    assert_eq!(doc_plain.snapshot().document_metadata(), None);
    assert!(!doc_plain.to_markdown().starts_with("---\n"));
    let json_no_meta = doc_plain.to_folio_json().expect("json");
    assert!(!json_no_meta.contains("\"title_page\""));

    let meta = DocumentMetadata {
        title: "THE LAST TRAIN".into(),
        subtitle: "A Short Film".into(),
        author: "Alexis Purslane".into(),
        credit: "Written by".into(),
        draft: "First Draft".into(),
        date: "2026-12-11".into(),
        contact: "Alexis Agency\nalexis@example.org".into(),
        ..DocumentMetadata::default()
    };
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STATION - NIGHT"),
    ]);
    assert_eq!(doc.document_metadata(), Some(&meta));
    assert_eq!(doc.snapshot().document_metadata(), Some(&meta));

    let json = doc.to_folio_json().expect("json with unified metadata");
    assert!(
        !json.contains("\"title_page\""),
        "newly saved .folio must not emit top-level title_page"
    );
    let reloaded_json = DocumentBuffer::from_folio_json(&json).expect("reload json");
    reloaded_json.check_invariants();
    assert_eq!(reloaded_json.document_metadata(), Some(&meta));
    assert_eq!(reloaded_json.block_count(), 2);

    let md = doc.to_markdown();
    assert!(md.starts_with("---\n"));
    assert!(md.contains("contact: |-\n  Alexis Agency\n  alexis@example.org\n"));
    let reloaded_md = DocumentBuffer::from_markdown(&md);
    reloaded_md.check_invariants();
    assert_eq!(reloaded_md.document_metadata(), Some(&meta));
    assert_eq!(reloaded_md.block_count(), 2);
    assert_eq!(reloaded_md.block(1).data, doc.block(1).data);
}

#[test]
fn legacy_v1_folio_json_title_page_migrates_into_singleton_document_metadata() {
    let legacy_v1 = r#"{
        "format": "folio",
        "version": 1,
        "blocks": [
            {"id": 1, "type": "text", "text": "Legacy prose."}
        ]
    }"#;
    let parsed_file: FolioDocumentFile = serde_json::from_str(legacy_v1).expect("legacy v1");
    assert_eq!(parsed_file.blocks.len(), 1);
    let legacy_doc = DocumentBuffer::from_folio_json(legacy_v1).expect("load legacy v1");
    legacy_doc.check_invariants();
    assert_eq!(legacy_doc.document_metadata(), None);
    assert_eq!(legacy_doc.block(0).data, BlockData::text("Legacy prose."));

    let legacy_with_tp = r#"{
        "format": "folio",
        "version": 1,
        "title_page": {
            "title": "MIGRATED SCRIPT",
            "credit": "Written by",
            "author": "Mara Vance",
            "draft": "Second Draft",
            "date": "2026-12-10",
            "contact": "desk@example.org"
        },
        "blocks": [
            {"id": 1, "type": "script", "kind": "scene_heading", "text": "INT. PIER - DAWN"}
        ]
    }"#;
    let migrated = DocumentBuffer::from_folio_json(legacy_with_tp).expect("migrate legacy title_page");
    migrated.check_invariants();
    assert_eq!(migrated.metadata_block_index(), Some(0));
    assert_eq!(migrated.block_count(), 2);
    assert_eq!(
        migrated.document_metadata(),
        Some(&DocumentMetadata {
            title: "MIGRATED SCRIPT".into(),
            credit: "Written by".into(),
            author: "Mara Vance".into(),
            draft: "Second Draft".into(),
            date: "2026-12-10".into(),
            contact: "desk@example.org".into(),
            ..DocumentMetadata::default()
        })
    );
    assert_eq!(
        migrated.block(1).data,
        BlockData::script(ScriptElementKind::SceneHeading, "INT. PIER - DAWN")
    );

    let legacy_both = r#"{
        "format": "folio",
        "version": 1,
        "title_page": {
            "title": "IGNORED OLD TITLE",
            "credit": "Written by",
            "draft": "Draft 3"
        },
        "blocks": [
            {"id": 2, "type": "document_metadata", "title": "EXISTING TITLE", "author": "Ada"},
            {"id": 3, "type": "text", "text": "Body."}
        ]
    }"#;
    let merged = DocumentBuffer::from_folio_json(legacy_both).expect("merge legacy title_page");
    merged.check_invariants();
    assert_eq!(merged.block_count(), 2);
    assert_eq!(merged.metadata_block_index(), Some(0));
    let merged_meta = merged.document_metadata().expect("merged metadata");
    assert_eq!(merged_meta.title, "EXISTING TITLE");
    assert_eq!(merged_meta.author, "Ada");
    assert_eq!(merged_meta.credit, "Written by");
    assert_eq!(merged_meta.draft, "Draft 3");
}

// =============================================================================
// 3. Extended BlockFlagKind (Synopsis, Omitted, Alt)
// =============================================================================

#[test]
fn extended_block_flags_bits_names_and_markdown_round_trip() {
    assert_eq!(BlockFlagKind::ALL.len(), 5);
    assert_eq!(BlockFlags::TODO.bits(), 1 << 0);
    assert_eq!(BlockFlags::CRITIQUE.bits(), 1 << 1);
    assert_eq!(BlockFlags::SYNOPSIS.bits(), 1 << 2);
    assert_eq!(BlockFlags::OMITTED.bits(), 1 << 3);
    assert_eq!(BlockFlags::ALT.bits(), 1 << 4);

    let cases = [
        (BlockFlagKind::Todo, "todo", "Todo"),
        (BlockFlagKind::Critique, "critique", "Critique"),
        (BlockFlagKind::Synopsis, "synopsis", "Synopsis"),
        (BlockFlagKind::Omitted, "omitted", "Omitted"),
        (BlockFlagKind::Alt, "alt", "Alt"),
    ];
    for (kind, name, label) in cases {
        assert_eq!(kind.as_str(), name);
        assert_eq!(BlockFlagKind::from_str_name(name), Some(kind));
        assert_eq!(
            BlockFlagKind::from_str_name(&name.to_ascii_uppercase()),
            Some(kind)
        );
        assert_eq!(kind.label(), label);
    }

    let all_flags = BlockFlags::TODO
        .with(BlockFlags::CRITIQUE)
        .with(BlockFlags::SYNOPSIS)
        .with(BlockFlags::OMITTED)
        .with(BlockFlags::ALT);
    assert_eq!(
        all_flags.format_tokens(),
        "todo,critique,synopsis,omitted,alt"
    );
    assert_eq!(
        BlockFlags::parse_tokens("alt, omitted, synopsis, critique, todo"),
        Some(all_flags)
    );

    let mut ann = BlockAnnotations::default();
    ann.set_flag(BlockFlags::OMITTED);
    ann.push_comment(BlockComment::new(BlockFlags::SYNOPSIS, "Hero misses the train."));
    ann.push_comment(BlockComment::new(BlockFlags::ALT, "Alternate beat."));
    ann.check_invariants();

    let doc = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock::annotated(
        BlockData::script(ScriptElementKind::SceneHeading, "INT. PLATFORM - NIGHT"),
        ann.clone(),
    )]);
    doc.check_invariants();
    assert!(doc.block(0).omitted);

    let md = doc.to_markdown();
    let reloaded = DocumentBuffer::from_markdown(&md);
    reloaded.check_invariants();
    assert_eq!(reloaded.block(0).data, doc.block(0).data);
    assert_eq!(reloaded.block_annotations_at(0), &ann);
    assert!(reloaded.block(0).omitted);
}

// =============================================================================
// 4. BlockSummary O(log B) screenplay and omitted height queries
// =============================================================================

fn build_multileaf_script_doc() -> (DocumentBuffer, Vec<usize>, usize) {
    let mut blocks = Vec::new();
    let mut expected_scene_indices = Vec::new();
    let mut expected_script_count = 0usize;

    for i in 0..120usize {
        let data = match i % 10 {
            0 => BlockData::text(format!("Prose note {i}")),
            1 => {
                expected_scene_indices.push(i);
                expected_script_count += 1;
                BlockData::script(
                    ScriptElementKind::SceneHeading,
                    format!("INT. ROOM {i} - DAY"),
                )
            }
            2 | 3 => {
                expected_script_count += 1;
                BlockData::script(ScriptElementKind::Action, format!("Action beat {i}."))
            }
            4 => {
                expected_script_count += 1;
                BlockData::script(ScriptElementKind::Character, "MARA")
            }
            5 => {
                expected_script_count += 1;
                BlockData::script(ScriptElementKind::Dialogue, format!("Spoken line {i}."))
            }
            6 => BlockData::heading(2, format!("Act {i}")),
            7 => {
                expected_script_count += 1;
                BlockData::script(ScriptElementKind::Transition, "CUT TO:")
            }
            8 => {
                expected_script_count += 1;
                BlockData::script(ScriptElementKind::Shot, "CLOSE ON WATCH")
            }
            _ => {
                expected_script_count += 1;
                BlockData::script(ScriptElementKind::Parenthetical, "(softly)")
            }
        };
        blocks.push(data);
    }

    let mut doc = DocumentBuffer::from_blocks(blocks);
    for i in 0..doc.block_count() {
        let block_gen = doc.block(i).generation;
        let h = 20.0 + (i % 7) as f32 * 5.0;
        assert!(doc.apply_measured_height(i, block_gen, h));
    }
    (doc, expected_scene_indices, expected_script_count)
}

#[test]
fn block_summary_scene_heading_queries_across_multileaf_tree() {
    let (doc, expected_scene_indices, expected_script_count) = build_multileaf_script_doc();
    doc.check_invariants();
    assert_eq!(doc.script_block_count(), expected_script_count);
    assert_eq!(doc.scene_heading_count(), expected_scene_indices.len());
    assert_eq!(doc.omitted_height_px(), 0.0);

    let snap = doc.snapshot();
    assert_eq!(snap.script_block_count(), expected_script_count);
    assert_eq!(snap.scene_heading_count(), expected_scene_indices.len());

    for (n, &idx) in expected_scene_indices.iter().enumerate() {
        assert_eq!(doc.nth_scene_heading_index(n), Some(idx));
        assert_eq!(snap.nth_scene_heading_index(n), Some(idx));
    }
    assert_eq!(doc.nth_scene_heading_index(expected_scene_indices.len()), None);

    for i in 0..doc.block_count() {
        let expected_next = expected_scene_indices.iter().copied().find(|&s| s > i);
        assert_eq!(doc.next_scene_heading_after(i), expected_next);
        assert_eq!(snap.next_scene_heading_after(i), expected_next);
    }
}

#[test]
fn block_summary_omitted_height_queries_and_undo_sync() {
    let (mut doc, _, _) = build_multileaf_script_doc();
    for i in (0..doc.block_count()).step_by(3) {
        assert!(doc.set_block_flag(i, BlockFlags::OMITTED, DocPos::ZERO));
    }
    doc.check_invariants();
    let snap = doc.snapshot();

    let linear_omitted = |d: &DocumentBuffer, start: usize, end: usize| -> f64 {
        (start..end)
            .filter(|&i| d.block(i).omitted)
            .map(|i| f64::from(d.block(i).height()))
            .sum()
    };
    let linear_non_omitted = |d: &DocumentBuffer, start: usize, end: usize| -> f64 {
        (start..end)
            .filter(|&i| !d.block(i).omitted)
            .map(|i| f64::from(d.block(i).height()))
            .sum()
    };

    assert!((doc.omitted_height_px() - linear_omitted(&doc, 0, doc.block_count())).abs() < 1e-6);
    for idx in [0, 1, 15, 32, 33, 64, 99, 120, 150] {
        let clamped = idx.min(doc.block_count());
        let expected = linear_omitted(&doc, 0, clamped);
        assert!((doc.omitted_height_before(idx) - expected).abs() < 1e-6);
        assert!((snap.omitted_height_before(idx) - expected).abs() < 1e-6);
    }
    for (s, e) in [(0, 120), (1, 11), (11, 51), (32, 65), (50, 50), (80, 20)] {
        let expected = if s < e {
            linear_non_omitted(&doc, s, e)
        } else {
            0.0
        };
        assert!((doc.non_omitted_height_between(s, e) - expected).abs() < 1e-6);
        assert!((snap.non_omitted_height_between(s, e) - expected).abs() < 1e-6);
    }

    let last_omitted_idx = (0..doc.block_count())
        .step_by(3)
        .next_back()
        .expect("last");
    assert!(doc.block(last_omitted_idx).omitted);
    assert!(doc.undo().is_some());
    doc.check_invariants();
    assert!(!doc.block(last_omitted_idx).omitted);
    assert!((doc.omitted_height_px() - linear_omitted(&doc, 0, doc.block_count())).abs() < 1e-6);
}

// =============================================================================
// 5. Prefix promotion, smart_enter, smart_backspace, smart_tab, paren shortcut
// =============================================================================

#[test]
fn text_prefix_shortcut_promotes_scene_heading_case_insensitively_preserving_id() {
    for (typed, expected_prefix) in [
        ("int. ", "INT. "),
        ("INT. ", "INT. "),
        ("ext. ", "EXT. "),
        ("ExT. ", "EXT. "),
        ("int./ext. ", "INT./EXT. "),
        ("Int./Ext. ", "INT./EXT. "),
        ("i/e. ", "I/E. "),
        ("I/E. ", "I/E. "),
    ] {
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(format!("{typed}coffee shop"))]);
        let id = doc.block(0).id;
        let out = doc
            .try_markdown_prefix_shortcut(DocPos::new(0, typed.len()))
            .expect("must promote to SceneHeading");
        doc.check_invariants();
        assert_eq!(doc.block(0).id, id, "BlockId must stay stable on promotion");
        assert_eq!(
            doc.block(0).data,
            BlockData::script(
                ScriptElementKind::SceneHeading,
                format!("{expected_prefix}coffee shop")
            )
        );
        assert_eq!(out.new_cursor, DocPos::new(0, expected_prefix.len()));

        // Undo restores the original Text block with the same BlockId.
        let _ = doc.undo();
        doc.check_invariants();
        assert_eq!(doc.block(0).id, id);
        assert_eq!(doc.block(0).data, BlockData::text(format!("{typed}coffee shop")));
    }

    // Non-matching prefixes do not promote.
    let mut prose = DocumentBuffer::from_blocks(vec![BlockData::text("into ")]);
    assert!(prose.try_markdown_prefix_shortcut(DocPos::new(0, 5)).is_none());
}

#[test]
fn smart_enter_transitions_scene_heading_action_transition_and_shot() {
    // 1. SceneHeading -> Action below
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. CAFE - DAY",
    )]);
    let sh_id = doc.block(0).id;
    let out = doc.smart_enter(DocPos::new(0, 15), None);
    doc.check_invariants();
    assert_eq!(doc.block(0).id, sh_id);
    assert_eq!(doc.block_count(), 2);
    assert_eq!(doc.block(1).data, BlockData::script(ScriptElementKind::Action, ""));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    // 2. Action (normal) -> splits/creates Action below
    let mut act = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "Rain falls. Thunder rolls.",
    )]);
    let out = act.smart_enter(DocPos::new(0, 11), None);
    act.check_invariants();
    assert_eq!(act.block(0).data, BlockData::script(ScriptElementKind::Action, "Rain falls."));
    assert_eq!(act.block(1).data, BlockData::script(ScriptElementKind::Action, " Thunder rolls."));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    // 3. Action uppercase ending with `TO:` -> promotes to Transition + creates SceneHeading below
    for cue in ["CUT TO:", "DISSOLVE TO:", "SMASH CUT TO:"] {
        let mut tr = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Action,
            cue,
        )]);
        let id = tr.block(0).id;
        let out = tr.smart_enter(DocPos::new(0, cue.len()), None);
        tr.check_invariants();
        assert_eq!(tr.block(0).id, id);
        assert_eq!(tr.block(0).data, BlockData::script(ScriptElementKind::Transition, cue));
        assert_eq!(tr.block(1).data, BlockData::script(ScriptElementKind::SceneHeading, ""));
        assert_eq!(out.new_cursor, DocPos::new(1, 0));
    }
    for non_cue in ["He took a shortcut to:", "He walks TO:", "   "] {
        let mut nc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Action,
            non_cue,
        )]);
        let _ = nc.smart_enter(DocPos::new(0, non_cue.len()), None);
        nc.check_invariants();
        assert_eq!(nc.block(0).data.script_kind(), Some(ScriptElementKind::Action));
        assert_eq!(nc.block(1).data.script_kind(), Some(ScriptElementKind::Action));
    }

    // 4. Transition -> SceneHeading below; Shot -> Action below
    let mut tr = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Transition,
        "FADE OUT.",
    )]);
    let out = tr.smart_enter(DocPos::new(0, 9), None);
    tr.check_invariants();
    assert_eq!(tr.block(1).data, BlockData::script(ScriptElementKind::SceneHeading, ""));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    let mut shot = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Shot,
        "CLOSE ON THE TICKETS",
    )]);
    let out = shot.smart_enter(DocPos::new(0, 20), None);
    shot.check_invariants();
    assert_eq!(shot.block(1).data, BlockData::script(ScriptElementKind::Action, ""));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));
}

#[test]
fn smart_enter_promotes_case_insensitive_cut_to_transitions_and_rejects_prose() {
    let positives = [
        ("cut to:", "CUT TO:"),
        ("Cut to:", "CUT TO:"),
        ("smash cut to:", "SMASH CUT TO:"),
        ("match cut to:", "MATCH CUT TO:"),
        ("jump cut to:", "JUMP CUT TO:"),
        ("hard cut to:", "HARD CUT TO:"),
        ("cut back to:", "CUT BACK TO:"),
        ("  Match Cut To:  ", "MATCH CUT TO:"),
        ("DISSOLVE TO:", "DISSOLVE TO:"),
    ];
    for (raw, expected_upper) in positives {
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Action,
            raw,
        )]);
        let orig_id = doc.block(0).id;
        let out = doc.smart_enter(DocPos::new(0, raw.len()), None);
        doc.check_invariants();
        assert_eq!(doc.block(0).id, orig_id, "BlockId must be preserved for {raw:?}");
        assert_eq!(
            doc.block(0).data,
            BlockData::script(ScriptElementKind::Transition, expected_upper),
            "expected uppercased Transition for {raw:?}"
        );
        assert_eq!(
            doc.block(1).data,
            BlockData::script(ScriptElementKind::SceneHeading, ""),
            "expected SceneHeading below promoted Transition for {raw:?}"
        );
        assert_eq!(out.new_cursor, DocPos::new(1, 0));

        // Single undo restores the exact original lowercase Action text and BlockId.
        let _ = doc.undo();
        doc.check_invariants();
        assert_eq!(doc.block_count(), 1);
        assert_eq!(doc.block(0).id, orig_id);
        assert_eq!(
            doc.block(0).data,
            BlockData::script(ScriptElementKind::Action, raw)
        );
    }

    let negatives = [
        "He took a shortcut to:",
        "They executed to:",
        "He cut the wire and walked over to:",
        "Wait. Cut to:",
        "Really? Cut to:",
        "Stop! Cut to:",
        "She pointed to:",
        "cutto:",
        "cutinto:",
        "He walks TO:",
    ];
    for raw in negatives {
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Action,
            raw,
        )]);
        let _ = doc.smart_enter(DocPos::new(0, raw.len()), None);
        doc.check_invariants();
        assert_eq!(
            doc.block(0).data.script_kind(),
            Some(ScriptElementKind::Action),
            "prose must NOT promote to Transition: {raw:?}"
        );
        assert_eq!(
            doc.block(1).data.script_kind(),
            Some(ScriptElementKind::Action),
            "prose must split into Action, not SceneHeading: {raw:?}"
        );
    }
}

#[test]
fn smart_enter_transitions_character_dialogue_and_parenthetical() {
    // Character non-empty -> Dialogue below; empty Character -> converts to Action
    let mut ch = DocumentBuffer::from_blocks(vec![BlockData::script_dual_character("MARA")]);
    let ch_id = ch.block(0).id;
    let out = ch.smart_enter(DocPos::new(0, 4), None);
    ch.check_invariants();
    assert_eq!(ch.block(0).id, ch_id);
    assert!(ch.block(0).data.is_dual_character());
    assert_eq!(ch.block(1).data, BlockData::script(ScriptElementKind::Dialogue, ""));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    // Non-dual Character keeps dual == false after smart_enter.
    let mut plain_ch = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Character,
        "JONAH",
    )]);
    let _ = plain_ch.smart_enter(DocPos::new(0, 5), None);
    plain_ch.check_invariants();
    assert!(!plain_ch.block(0).data.is_dual_character());
    assert_eq!(
        plain_ch.block(1).data,
        BlockData::script(ScriptElementKind::Dialogue, "")
    );

    let mut empty_ch = DocumentBuffer::from_blocks(vec![BlockData::script_dual_character("")]);
    let ech_id = empty_ch.block(0).id;
    let out = empty_ch.smart_enter(DocPos::new(0, 0), None);
    empty_ch.check_invariants();
    assert_eq!(empty_ch.block_count(), 1);
    assert_eq!(empty_ch.block(0).id, ech_id);
    assert_eq!(empty_ch.block(0).data, BlockData::script(ScriptElementKind::Action, ""));
    assert_eq!(out.new_cursor, DocPos::new(0, 0));

    // Dialogue at end -> Action below; mid-line -> splits into Dialogue below
    let mut dlg = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Hello world",
    )]);
    let out = dlg.smart_enter(DocPos::new(0, 11), None);
    dlg.check_invariants();
    assert_eq!(dlg.block(1).data, BlockData::script(ScriptElementKind::Action, ""));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    let mut dlg_mid = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Hello world",
    )]);
    let out = dlg_mid.smart_enter(DocPos::new(0, 5), None);
    dlg_mid.check_invariants();
    assert_eq!(dlg_mid.block(0).data, BlockData::script(ScriptElementKind::Dialogue, "Hello"));
    assert_eq!(dlg_mid.block(1).data, BlockData::script(ScriptElementKind::Dialogue, " world"));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));

    // Parenthetical -> creates Dialogue below without splitting trailing `)`
    let mut par = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Parenthetical,
        "(quietly)",
    )]);
    let par_id = par.block(0).id;
    let out = par.smart_enter(DocPos::new(0, 8), None);
    par.check_invariants();
    assert_eq!(par.block(0).id, par_id);
    assert_eq!(
        par.block(0).data,
        BlockData::script(ScriptElementKind::Parenthetical, "(quietly)")
    );
    assert_eq!(par.block(1).data, BlockData::script(ScriptElementKind::Dialogue, ""));
    assert_eq!(out.new_cursor, DocPos::new(1, 0));
}

#[test]
fn smart_enter_inside_dual_dialogue_continues_column_and_double_enter_exits() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. BRIDGE - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hold course."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Turning now."),
    ]);

    // 1. End of non-empty left Dialogue inserts a fresh Dialogue inside the left column.
    let left_id = doc.block(2).id;
    let out_left = doc.smart_enter(DocPos::new(2, "Hold course.".len()), None);
    doc.check_invariants();
    assert_eq!(doc.block(2).id, left_id);
    assert_eq!(
        doc.block(3).data,
        BlockData::script(ScriptElementKind::Dialogue, "")
    );
    assert_eq!(out_left.new_cursor, DocPos::new(3, 0));
    assert!(doc.block(4).data.is_dual_character());

    // Tab on the new empty Dialogue cycles to Parenthetical("()") inside the left column.
    let tab_out = doc
        .smart_tab(DocPos::new(3, 0))
        .expect("Tab on empty Dialogue must cycle to Parenthetical");
    assert_eq!(
        doc.block(3).data,
        BlockData::script(ScriptElementKind::Parenthetical, "()")
    );
    assert_eq!(tab_out.new_cursor, DocPos::new(3, 1));

    // 2. End of non-empty right Dialogue inserts a fresh Dialogue inside the right column.
    let right_idx = 5;
    let out_right = doc.smart_enter(DocPos::new(right_idx, "Turning now.".len()), None);
    doc.check_invariants();
    assert_eq!(
        doc.block(6).data,
        BlockData::script(ScriptElementKind::Dialogue, "")
    );
    assert_eq!(out_right.new_cursor, DocPos::new(6, 0));

    // 3. Second Enter on the trailing empty right Dialogue replaces it in place with Action.
    let exit_id = doc.block(6).id;
    let out_exit = doc.smart_enter(DocPos::new(6, 0), None);
    doc.check_invariants();
    assert_eq!(doc.block(6).id, exit_id);
    assert_eq!(
        doc.block(6).data,
        BlockData::script(ScriptElementKind::Action, "")
    );
    assert_eq!(out_exit.new_cursor, DocPos::new(6, 0));

    // 4. Undo restores the empty Dialogue inside the right turn cleanly.
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.block(6).id, exit_id);
    assert_eq!(
        doc.block(6).data,
        BlockData::script(ScriptElementKind::Dialogue, "")
    );

    // 5. Mid-line cursor inside Dual Dialogue still splits into two Dialogue blocks.
    let out_mid = doc.smart_enter(DocPos::new(2, 4), None);
    doc.check_invariants();
    assert_eq!(
        doc.block(2).data,
        BlockData::script(ScriptElementKind::Dialogue, "Hold")
    );
    assert_eq!(
        doc.block(3).data,
        BlockData::script(ScriptElementKind::Dialogue, " course.")
    );
    assert_eq!(out_mid.new_cursor, DocPos::new(3, 0));
}

#[test]
fn smart_enter_on_empty_dual_dialogue_preserves_pair_and_never_injects_action_divider() {
    // A. Left turn with 2 body blocks: Enter on empty second Dialogue removes it and moves to right turn.
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "First line."),
        BlockData::script(ScriptElementKind::Dialogue, ""),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Right line."),
    ]);
    let out = doc.smart_enter(DocPos::new(2, 0), None);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 4);
    assert!(doc.block(2).data.is_dual_character());
    assert_eq!(out.new_cursor, DocPos::new(3, 0));
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.block_count(), 5);
    assert_eq!(
        doc.block(2).data,
        BlockData::script(ScriptElementKind::Dialogue, "")
    );

    // B. Left turn with only 1 body block (empty Dialogue): leave as Dialogue and jump to right turn.
    let mut single_left = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, ""),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Right line."),
    ]);
    let left_id = single_left.block(1).id;
    let out_single = single_left.smart_enter(DocPos::new(1, 0), None);
    single_left.check_invariants();
    assert_eq!(single_left.block_count(), 4);
    assert_eq!(single_left.block(1).id, left_id);
    assert_eq!(
        single_left.block(1).data,
        BlockData::script(ScriptElementKind::Dialogue, "")
    );
    assert!(single_left.block(2).data.is_dual_character());
    assert_eq!(out_single.new_cursor, DocPos::new(3, 0));

    // C. Right turn with an empty Dialogue BEFORE another body block: remove empty Dialogue, no Action divider.
    let mut mid_right = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Left."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, ""),
        BlockData::script(ScriptElementKind::Dialogue, "Second right."),
    ]);
    let out_mr = mid_right.smart_enter(DocPos::new(3, 0), None);
    mid_right.check_invariants();
    assert_eq!(mid_right.block_count(), 4);
    assert!(mid_right.block(2).data.is_dual_character());
    assert_eq!(
        mid_right.block(3).data,
        BlockData::script(ScriptElementKind::Dialogue, "Second right.")
    );
    assert_eq!(out_mr.new_cursor, DocPos::new(3, 0));
}

#[test]
fn smart_backspace_downgrades_empty_script_blocks_preserving_id_and_undo() {
    // Full chain: Parenthetical -> Dialogue -> Character -> Action -> Text
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Parenthetical,
        "",
    )]);
    let id = doc.block(0).id;

    let steps = [
        BlockData::script(ScriptElementKind::Dialogue, ""),
        BlockData::script(ScriptElementKind::Character, ""),
        BlockData::script(ScriptElementKind::Action, ""),
        BlockData::text(""),
    ];
    for expected in &steps {
        let out = doc.smart_backspace(DocPos::ZERO, None);
        doc.check_invariants();
        assert_eq!(doc.block(0).id, id);
        assert_eq!(&doc.block(0).data, expected);
        assert_eq!(out.new_cursor, DocPos::ZERO);
    }

    // Undo walks back up the chain cleanly.
    for expected in [
        BlockData::script(ScriptElementKind::Action, ""),
        BlockData::script(ScriptElementKind::Character, ""),
        BlockData::script(ScriptElementKind::Dialogue, ""),
        BlockData::script(ScriptElementKind::Parenthetical, ""),
    ] {
        assert!(doc.undo().is_some());
        doc.check_invariants();
        assert_eq!(doc.block(0).id, id);
        assert_eq!(doc.block(0).data, expected);
    }

    // SceneHeading -> Text, Transition -> Action, Shot -> Action
    for (start_kind, expected_data) in [
        (ScriptElementKind::SceneHeading, BlockData::text("")),
        (
            ScriptElementKind::Transition,
            BlockData::script(ScriptElementKind::Action, ""),
        ),
        (
            ScriptElementKind::Shot,
            BlockData::script(ScriptElementKind::Action, ""),
        ),
    ] {
        let mut d = DocumentBuffer::from_blocks(vec![BlockData::script(start_kind, "")]);
        let bid = d.block(0).id;
        let _ = d.smart_backspace(DocPos::ZERO, None);
        d.check_invariants();
        assert_eq!(d.block(0).id, bid);
        assert_eq!(d.block(0).data, expected_data);
    }
}

#[test]
fn smart_tab_and_dialogue_paren_shortcut_transitions() {
    // Prose blocks always return None for smart_tab.
    let mut prose = DocumentBuffer::from_blocks(vec![BlockData::text(""), BlockData::quote("")]);
    assert!(prose.smart_tab(DocPos::ZERO).is_none());
    assert!(prose.smart_tab(DocPos::new(1, 0)).is_none());

    // Action <-> Character
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "",
    )]);
    let id = doc.block(0).id;
    let out = doc.smart_tab(DocPos::ZERO).expect("Action -> Character");
    doc.check_invariants();
    assert_eq!(doc.block(0).id, id);
    assert_eq!(doc.block(0).data, BlockData::script(ScriptElementKind::Character, ""));
    assert_eq!(out.new_cursor, DocPos::ZERO);

    let out = doc.smart_tab(DocPos::ZERO).expect("Character -> Action");
    doc.check_invariants();
    assert_eq!(doc.block(0).id, id);
    assert_eq!(doc.block(0).data, BlockData::script(ScriptElementKind::Action, ""));
    assert_eq!(out.new_cursor, DocPos::ZERO);

    // Dialogue -> Parenthetical("()", offset 1) -> Dialogue("", offset 0)
    let mut dlg = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "",
    )]);
    let did = dlg.block(0).id;
    let out = dlg.smart_tab(DocPos::ZERO).expect("Dialogue -> Parenthetical");
    dlg.check_invariants();
    assert_eq!(dlg.block(0).id, did);
    assert_eq!(
        dlg.block(0).data,
        BlockData::script(ScriptElementKind::Parenthetical, "()")
    );
    assert_eq!(out.new_cursor, DocPos::new(0, 1));

    let out = dlg
        .smart_tab(DocPos::new(0, 1))
        .expect("Parenthetical('()') -> Dialogue");
    dlg.check_invariants();
    assert_eq!(dlg.block(0).id, did);
    assert_eq!(dlg.block(0).data, BlockData::script(ScriptElementKind::Dialogue, ""));
    assert_eq!(out.new_cursor, DocPos::ZERO);

    // Empty Parenthetical -> Dialogue
    let mut empty_par = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Parenthetical,
        "",
    )]);
    let out = empty_par.smart_tab(DocPos::ZERO).expect("empty Parenthetical -> Dialogue");
    assert_eq!(empty_par.block(0).data, BlockData::script(ScriptElementKind::Dialogue, ""));
    assert_eq!(out.new_cursor, DocPos::ZERO);

    // Non-empty Action/Character/Dialogue/Parenthetical return None.
    let mut non_empty = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "Walks."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Hi."),
        BlockData::script(ScriptElementKind::Parenthetical, "(beat)"),
    ]);
    assert!(non_empty.smart_tab(DocPos::new(0, 6)).is_none());
    assert!(non_empty.smart_tab(DocPos::new(1, 4)).is_none());
    assert!(non_empty.smart_tab(DocPos::new(2, 3)).is_none());
    assert!(non_empty.smart_tab(DocPos::new(3, 6)).is_none());
}

#[test]
fn dialogue_paren_shortcut_transitions() {
    // `(` shortcut at col 0 of empty Dialogue (both direct and through EditorSession::insert_text).
    let mut paren_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "",
    )]);
    let pid = paren_doc.block(0).id;
    let mut sess = EditorSession::default();
    sess.insert_text(&mut paren_doc, "(");
    paren_doc.check_invariants();
    assert_eq!(paren_doc.block(0).id, pid);
    assert_eq!(
        paren_doc.block(0).data,
        BlockData::script(ScriptElementKind::Parenthetical, "()")
    );
    assert_eq!(sess.cursor, DocPos::new(0, 1));

    // `(` inside non-empty Dialogue or prose Text does NOT convert.
    let mut non_empty_dlg = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Dialogue, "Hi "),
        BlockData::text(""),
    ]);
    let _ = non_empty_dlg.insert_text(DocPos::new(0, 3), "(");
    assert!(non_empty_dlg.try_dialogue_paren_shortcut(DocPos::new(0, 4)).is_none());
    let _ = non_empty_dlg.insert_text(DocPos::new(1, 0), "(");
    assert!(non_empty_dlg.try_dialogue_paren_shortcut(DocPos::new(1, 1)).is_none());
}

// =============================================================================
// 6. convert_script_kind and toggle_dual_dialogue
// =============================================================================

#[test]
fn convert_script_kind_clears_dual_and_toggle_dual_walks_back_to_owning_character() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "Two people talk."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Parenthetical, "(excited)"),
        BlockData::script(ScriptElementKind::Dialogue, "First line."),
        BlockData::script(ScriptElementKind::Dialogue, "Second line."),
        BlockData::script(ScriptElementKind::Action, "Break."),
        BlockData::script(ScriptElementKind::Dialogue, "Orphan line."),
    ]);
    let char_id = doc.block(1).id;

    // Toggle from Dialogue walks back through Dialogue + Parenthetical to Character.
    let out = doc
        .toggle_dual_dialogue(4, DocPos::new(4, 3))
        .expect("toggle from second Dialogue");
    doc.check_invariants();
    assert_eq!(doc.block(1).id, char_id);
    assert!(doc.block(1).data.is_dual_character());
    assert_eq!(out.dirty_blocks, 1..2);

    // Toggle from Parenthetical turns dual back off.
    let _ = doc
        .toggle_dual_dialogue(2, DocPos::new(2, 1))
        .expect("toggle from Parenthetical");
    doc.check_invariants();
    assert!(!doc.block(1).data.is_dual_character());

    // Toggle directly on Character turns dual on.
    let _ = doc
        .toggle_dual_dialogue(1, DocPos::new(1, 0))
        .expect("toggle on Character");
    assert!(doc.block(1).data.is_dual_character());

    // Converting a dual Character to Character is a no-op that preserves dual == true,
    // and converting Action to Action is also a no-op.
    assert!(doc
        .convert_script_kind(1, ScriptElementKind::Character, DocPos::new(1, 0))
        .is_none());
    assert!(doc.block(1).data.is_dual_character());
    assert!(doc
        .convert_script_kind(0, ScriptElementKind::Action, DocPos::ZERO)
        .is_none());

    // Toggle on Action or orphan Dialogue (preceded by Action) returns None.
    assert!(doc.toggle_dual_dialogue(0, DocPos::ZERO).is_none());
    assert!(doc.toggle_dual_dialogue(6, DocPos::new(6, 0)).is_none());

    // convert_script_kind on dual Character -> Action clears dual = false and preserves BlockId.
    let _ = doc
        .convert_script_kind(1, ScriptElementKind::Action, DocPos::new(1, 2))
        .expect("convert Character to Action");
    doc.check_invariants();
    assert_eq!(doc.block(1).id, char_id);
    assert_eq!(
        doc.block(1).data,
        BlockData::script(ScriptElementKind::Action, "MARA")
    );
    assert!(!doc.block(1).data.is_dual_character());

    // Undo restores dual Character cleanly.
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.block(1).id, char_id);
    assert!(doc.block(1).data.is_dual_character());
}

// =============================================================================
// 7. Alt line operations (add_alt, cycle_alt, delete_alt)
// =============================================================================

#[test]
fn alt_line_add_and_cycle_work_on_prose_and_reject_non_text_blocks() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Prose draft one."),
        BlockData::Divider,
    ]);
    let prose_id = doc.block(0).id;

    assert!(doc.add_alt(1, DocPos::new(1, 0)).is_none());
    assert!(doc.cycle_alt(1, true, DocPos::new(1, 0)).is_none());
    assert!(doc.cycle_alt(99, true, DocPos::ZERO).is_none());

    let add_out = doc.add_alt(0, DocPos::new(0, 0)).expect("add_alt on prose");
    assert_eq!(add_out.dirty_blocks, 0..1);
    assert_eq!(doc.block(0).id, prose_id);
    assert!(doc.block_flags_at(0).contains(BlockFlags::ALT));
    let _ = doc.replace_range(
        DocPos::new(0, 0)..DocPos::new(0, 16),
        "Prose draft two.",
        DocPos::new(0, 0),
    );
    assert!(doc.cycle_alt(0, true, DocPos::new(0, 0)).is_some());
    assert_eq!(doc.block_text(0), "Prose draft one.");
    assert_eq!(doc.block_annotations_at(0).comments()[0].text, "Prose draft two.");
}

#[test]
fn alt_line_cycle_on_screenplay_dialogue_uses_one_undo_entry_and_preserves_other_comments() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Line A.",
    )]);
    let dlg_id = doc.block(0).id;

    assert!(doc.add_block_comment(0, BlockFlags::TODO, "Keep this todo", DocPos::ZERO));
    assert!(doc.add_alt(0, DocPos::ZERO).is_some());
    let _ = doc.replace_range(DocPos::ZERO..DocPos::new(0, 7), "Line B.", DocPos::ZERO);
    assert!(doc.add_alt(0, DocPos::ZERO).is_some());
    let _ = doc.replace_range(DocPos::ZERO..DocPos::new(0, 7), "Line C.", DocPos::ZERO);
    doc.check_invariants();

    let undo_before = doc.undo_log_len();
    assert!(doc.cycle_alt(0, true, DocPos::ZERO).is_some());
    assert_eq!(doc.undo_log_len(), undo_before + 1, "cycle_alt must be ONE undo entry");
    assert_eq!(doc.block(0).id, dlg_id);
    assert_eq!(doc.block_text(0), "Line A.");
    assert_eq!(doc.block_annotations_at(0).comments()[0].text, "Keep this todo");
    assert!(doc.cycle_alt(0, true, DocPos::ZERO).is_some());
    assert_eq!(doc.block_text(0), "Line B.");
    assert!(doc.cycle_alt(0, true, DocPos::ZERO).is_some());
    assert_eq!(doc.block_text(0), "Line C.");

    assert!(doc.cycle_alt(0, false, DocPos::ZERO).is_some());
    assert_eq!(doc.block_text(0), "Line B.");
    assert!(doc.undo().is_some());
    assert_eq!(doc.block_text(0), "Line C.");
    assert!(doc.redo().is_some());
    assert_eq!(doc.block_text(0), "Line B.");
}

#[test]
fn delete_alt_clears_alt_flag_only_when_last_alt_comment_is_removed() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Dialogue,
        "Active.",
    )]);
    assert!(doc.add_block_comment(0, BlockFlags::TODO, "Keep todo", DocPos::ZERO));
    assert!(doc.add_block_comment(0, BlockFlags::ALT, "Alt 1", DocPos::ZERO));
    assert!(doc.add_block_comment(0, BlockFlags::ALT, "Alt 2", DocPos::ZERO));
    doc.check_invariants();

    assert!(doc.delete_alt(0, 0, DocPos::ZERO).is_none());
    let del1 = doc
        .delete_alt(0, 1, DocPos::ZERO)
        .expect("delete first alt");
    assert_eq!(del1.dirty_blocks, 0..1);
    doc.check_invariants();
    assert!(doc.block_flags_at(0).contains(BlockFlags::ALT));

    let del2 = doc
        .delete_alt(0, 1, DocPos::ZERO)
        .expect("delete last alt");
    assert_eq!(del2.dirty_blocks, 0..1);
    doc.check_invariants();
    assert!(!doc.block_flags_at(0).contains(BlockFlags::ALT));
    assert!(doc.block_flags_at(0).contains(BlockFlags::TODO));

    assert!(doc.undo().is_some());
    doc.check_invariants();
    assert!(doc.block_flags_at(0).contains(BlockFlags::ALT));
}

// =============================================================================
// 8. Lossless Markdown round-trip edge cases
// =============================================================================

#[test]
fn markdown_round_trip_handles_empty_script_blocks_special_prefixes_and_dual_characters() {
    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::document_metadata(DocumentMetadata {
            title: "THE ARCHIVE: PART 1".into(),
            author: "Alexis".into(),
            draft: "v2".into(),
            ..DocumentMetadata::default()
        })),
        AnnotatedBlock::plain(BlockData::heading(1, "Act One")),
        AnnotatedBlock::annotated(
            BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - NIGHT"),
            BlockAnnotations::from_parts(
                BlockFlags::SYNOPSIS,
                vec![BlockComment::new(BlockFlags::SYNOPSIS, "Mara finds the letter.")],
            ),
        ),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "---")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, "# Not a heading")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Character, "MARA")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Parenthetical, "(whispering)")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Dialogue, "Look here.")),
        AnnotatedBlock::plain(BlockData::script_dual_character("JONAH")),
        AnnotatedBlock::annotated(
            BlockData::script(ScriptElementKind::Dialogue, "I saw it first."),
            BlockAnnotations::from_parts(
                BlockFlags::OMITTED.with(BlockFlags::ALT),
                vec![BlockComment::new(BlockFlags::ALT, "I found it first.")],
            ),
        ),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Transition, "CUT TO:")),
        AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Shot, "CLOSE ON LETTER")),
        AnnotatedBlock::plain(BlockData::text("Closing prose note.")),
    ]);
    doc.check_invariants();

    let md = doc.to_markdown();
    assert_eq!(md, doc.to_markdown_sequential());
    assert!(md.contains("<!-- folio:block scene_heading -->"));
    assert!(md.contains("<!-- folio:block character dual -->"));

    let reloaded = DocumentBuffer::from_markdown(&md);
    reloaded.check_invariants();
    assert_eq!(reloaded.document_metadata(), doc.document_metadata());
    assert_eq!(reloaded.block_count(), doc.block_count());
    for i in 0..doc.block_count() {
        assert_eq!(reloaded.block(i).data, doc.block(i).data, "block {i} data mismatch");
        assert_eq!(
            reloaded.block_annotations_at(i),
            doc.block_annotations_at(i),
            "block {i} annotations mismatch"
        );
    }
}

// =============================================================================
// 9. Level 2 Proptest suites
// =============================================================================

fn arb_script_kind() -> impl Strategy<Value = ScriptElementKind> {
    prop::sample::select(ScriptElementKind::ALL.to_vec())
}

fn arb_single_line_text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        "[A-Za-z0-9 .,?!'\"()\\-:/]{1,40}",
        Just("# Heading-like".to_owned()),
        Just("- Bullet-like".to_owned()),
        Just("---".to_owned()),
        Just("(quietly)".to_owned()),
        Just("CUT TO:".to_owned()),
    ]
}

fn arb_plain_prose_text() -> impl Strategy<Value = String> {
    // Prose text safe for standard CommonMark paragraph/heading/quote round-trip.
    "[A-Za-z]([A-Za-z0-9 ,.?!']{0,28}[A-Za-z0-9.?!'])?"
}

fn arb_flag_bits() -> impl Strategy<Value = BlockFlags> {
    (0u32..32u32).prop_map(BlockFlags::from_bits)
}

fn arb_annotations() -> impl Strategy<Value = BlockAnnotations> {
    (
        arb_flag_bits(),
        prop::collection::vec(
            (
                prop::sample::select(BlockFlagKind::ALL.to_vec()),
                "[A-Za-z0-9 .,?!'\\-]{1,24}",
            ),
            0..3,
        ),
    )
        .prop_map(|(mut flags, raw_comments)| {
            let mut comments = Vec::new();
            for (kind, text) in raw_comments {
                let f = BlockFlags::from_kind(kind);
                flags.insert(f);
                comments.push(BlockComment::new(f, text));
            }
            BlockAnnotations::from_parts(flags, comments)
        })
}

fn arb_metadata_field() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        "[A-Za-z0-9 :.,'\"\\-@#]{1,24}",
    ]
}

fn arb_document_metadata() -> impl Strategy<Value = Option<DocumentMetadata>> {
    prop_oneof![
        Just(None),
        (
            arb_metadata_field(),
            arb_metadata_field(),
            arb_metadata_field(),
            arb_metadata_field(),
            arb_metadata_field(),
            arb_metadata_field(),
            arb_metadata_field(),
        )
            .prop_map(|(title, subtitle, author, credit, draft, date, contact)| {
                let meta = DocumentMetadata {
                    title,
                    subtitle,
                    author,
                    credit,
                    draft,
                    date,
                    contact,
                    ..DocumentMetadata::default()
                };
                (!meta.is_empty()).then_some(meta)
            }),
    ]
}

fn arb_mixed_annotated_block() -> impl Strategy<Value = AnnotatedBlock> {
    let data_strat = prop_oneof![
        3 => (arb_script_kind(), arb_single_line_text(), any::<bool>()).prop_map(
            |(kind, text, dual)| {
                if kind == ScriptElementKind::Character && dual {
                    BlockData::script_dual_character(text)
                } else {
                    BlockData::script(kind, text)
                }
            }
        ),
        1 => arb_plain_prose_text().prop_map(BlockData::text),
        1 => (1u8..=4u8, arb_plain_prose_text()).prop_map(|(lvl, t)| BlockData::heading(lvl, t)),
        1 => arb_plain_prose_text().prop_map(BlockData::quote),
    ];
    (data_strat, arb_annotations())
        .prop_map(|(data, ann)| AnnotatedBlock::annotated(data, ann))
}

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 64),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn proptest_folio_json_and_markdown_round_trip_mixed_documents(
        mut blocks in prop::collection::vec(arb_mixed_annotated_block(), 1..20),
        doc_meta in arb_document_metadata(),
    ) {
        if let Some(meta) = doc_meta {
            blocks.insert(0, AnnotatedBlock::plain(BlockData::document_metadata(meta)));
        }
        let doc = DocumentBuffer::from_annotated_blocks(blocks);
        doc.check_invariants();

        // 1. Native .folio JSON round-trip
        let json = doc.to_folio_json().expect("to_folio_json");
        let from_json = DocumentBuffer::from_folio_json(&json).expect("from_folio_json");
        from_json.check_invariants();
        prop_assert_eq!(from_json.document_metadata(), doc.document_metadata());
        prop_assert_eq!(from_json.block_count(), doc.block_count());
        for i in 0..doc.block_count() {
            prop_assert_eq!(from_json.block(i).id, doc.block(i).id);
            prop_assert_eq!(&from_json.block(i).data, &doc.block(i).data);
            prop_assert_eq!(from_json.block_annotations_at(i), doc.block_annotations_at(i));
        }

        // 2. Lossless Markdown .md round-trip
        let md = doc.to_markdown();
        prop_assert_eq!(&md, &doc.to_markdown_sequential());
        let from_md = DocumentBuffer::from_markdown(&md);
        from_md.check_invariants();
        prop_assert_eq!(from_md.document_metadata(), doc.document_metadata());
        prop_assert_eq!(from_md.block_count(), doc.block_count());
        for i in 0..doc.block_count() {
            prop_assert_eq!(&from_md.block(i).data, &doc.block(i).data);
            prop_assert_eq!(from_md.block_annotations_at(i), doc.block_annotations_at(i));
        }
    }

    #[test]
    fn proptest_cycle_alt_conserves_text_multiset_and_block_id_across_undo_redo(
        initial_active in "[A-Za-z0-9 ]{0,20}",
        extra_alts in prop::collection::vec("[A-Za-z0-9 ]{1,20}", 1..5),
        ops in prop::collection::vec(0u8..4u8, 1..40),
    ) {
        let mut ann = BlockAnnotations::default();
        for a in &extra_alts {
            ann.push_comment(BlockComment::new(BlockFlags::ALT, a.as_str()));
        }
        let mut doc = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock::annotated(
            BlockData::script(ScriptElementKind::Dialogue, &initial_active),
            ann,
        )]);
        let block_id = doc.block(0).id;

        let multiset_of = |d: &DocumentBuffer| -> BTreeMap<String, usize> {
            let mut m = BTreeMap::new();
            *m.entry(d.block_text(0).into_owned()).or_insert(0) += 1;
            for c in d.block_annotations_at(0).comments() {
                if c.flags.contains(BlockFlags::ALT) {
                    *m.entry(c.text.to_string()).or_insert(0) += 1;
                }
            }
            m
        };
        let expected_multiset = multiset_of(&doc);

        for op in ops {
            match op {
                0 => {
                    prop_assert!(doc.cycle_alt(0, true, DocPos::ZERO).is_some());
                }
                1 => {
                    prop_assert!(doc.cycle_alt(0, false, DocPos::ZERO).is_some());
                }
                2 => {
                    let _ = doc.undo();
                }
                _ => {
                    let _ = doc.redo();
                }
            }
            doc.check_invariants();
            prop_assert_eq!(doc.block(0).id, block_id);
            prop_assert_eq!(multiset_of(&doc), expected_multiset.clone());
        }
    }

    #[test]
    fn proptest_randomized_script_edits_omitted_toggles_and_undo_preserve_summary_invariants(
        initial in prop::collection::vec(arb_mixed_annotated_block(), 1..15),
        steps in prop::collection::vec((0u8..8u8, 0usize..20usize, 0u8..7u8), 1..40),
    ) {
        let mut doc = DocumentBuffer::from_annotated_blocks(initial);
        doc.check_invariants();

        for (op, raw_idx, kind_idx) in steps {
            let idx = raw_idx % doc.block_count();
            let len = doc.block_text_len(idx);
            let pos = DocPos::new(idx, len);
            let kind = ScriptElementKind::ALL[(kind_idx as usize) % ScriptElementKind::ALL.len()];

            match op {
                0 => {
                    let _ = doc.toggle_block_flag(idx, BlockFlags::OMITTED, pos);
                }
                1 => {
                    let _ = doc.convert_script_kind(idx, kind, pos);
                }
                2 => {
                    let _ = doc.toggle_dual_dialogue(idx, pos);
                }
                3 => {
                    let _ = doc.smart_enter(pos, None);
                }
                4 => {
                    let _ = doc.smart_backspace(DocPos::new(idx, 0), None);
                }
                5 => {
                    let _ = doc.smart_tab(DocPos::new(idx, 0));
                }
                6 => {
                    let block_gen = doc.block(idx).generation;
                    let h = 18.0 + (kind_idx as f32) * 7.5;
                    let _ = doc.apply_measured_height(idx, block_gen, h);
                }
                _ => {
                    if raw_idx.is_multiple_of(2) {
                        let _ = doc.undo();
                    } else {
                        let _ = doc.redo();
                    }
                }
            }

            doc.check_invariants();

            // Differential recalculation oracle for BlockSummary O(log B) queries.
            let n = doc.block_count();
            let mut lin_script = 0usize;
            let mut lin_scenes = Vec::new();
            let mut lin_omitted_h = 0.0f64;
            for i in 0..n {
                let b = doc.block(i);
                if b.data.is_script() {
                    lin_script += 1;
                }
                if b.data.script_kind() == Some(ScriptElementKind::SceneHeading) {
                    lin_scenes.push(i);
                }
                if b.omitted {
                    lin_omitted_h += f64::from(b.height());
                }
            }
            prop_assert_eq!(doc.script_block_count(), lin_script);
            prop_assert_eq!(doc.scene_heading_count(), lin_scenes.len());
            prop_assert!((doc.omitted_height_px() - lin_omitted_h).abs() < 1e-4);
            for (k, &s_idx) in lin_scenes.iter().enumerate() {
                prop_assert_eq!(doc.nth_scene_heading_index(k), Some(s_idx));
            }
            prop_assert_eq!(doc.nth_scene_heading_index(lin_scenes.len()), None);
            let probe = raw_idx % n;
            let exp_next = lin_scenes.iter().copied().find(|&s| s > probe);
            prop_assert_eq!(doc.next_scene_heading_after(probe), exp_next);

            let range_end = (probe + 3).min(n);
            let lin_non_omitted: f64 = (probe..range_end)
                .filter(|&i| !doc.block(i).omitted)
                .map(|i| f64::from(doc.block(i).height()))
                .sum();
            prop_assert!(
                (doc.non_omitted_height_between(probe, range_end) - lin_non_omitted).abs() < 1e-4
            );
        }
    }

    #[test]
    fn proptest_dual_dialogue_enter_preserves_pair_invariants_and_undo(
        left_lines in prop::collection::vec(prop_oneof![Just(String::new()), "[a-zA-Z ]{1,16}"], 1..4),
        right_lines in prop::collection::vec(prop_oneof![Just(String::new()), "[a-zA-Z ]{1,16}"], 1..4),
        steps in prop::collection::vec((0usize..12, 0usize..24, 0u8..5), 1..24),
    ) {
        let mut initial = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
        for l in left_lines {
            initial.push(BlockData::script(ScriptElementKind::Dialogue, l));
        }
        initial.push(BlockData::script_dual_character("ELIAS"));
        for r in right_lines {
            initial.push(BlockData::script(ScriptElementKind::Dialogue, r));
        }
        let mut doc = DocumentBuffer::from_blocks(initial);
        doc.check_invariants();

        for (raw_idx, raw_off, op) in steps {
            if op == 3 {
                let _ = doc.undo();
                doc.check_invariants();
                continue;
            }
            if op == 4 {
                let _ = doc.redo();
                doc.check_invariants();
                continue;
            }
            let idx = raw_idx % doc.block_count();
            let pair_before = doc.dual_dialogue_pair_at(idx);
            let is_dlg = doc.block(idx).data.script_kind() == Some(ScriptElementKind::Dialogue);
            let len = doc.block_text_len(idx);
            let off = if raw_off % 3 == 0 { len } else { raw_off % (len + 1) };
            let snapshot_before: Vec<(u64, BlockData)> = (0..doc.block_count())
                .map(|i| (doc.block(i).id, doc.block(i).data.clone()))
                .collect();
            let ver_before = doc.version();

            let out = doc.smart_enter(DocPos::new(idx, off), None);
            doc.check_invariants();
            prop_assert!(out.new_cursor.block < doc.block_count());

            if let Some(ref pair) = pair_before && is_dlg {
                // Entering inside left turn must never inject an Action divider between left and right turns.
                if pair.is_left(idx) {
                    let right_char = (0..doc.block_count())
                        .find(|&i| doc.block(i).data.is_dual_character());
                    prop_assert!(right_char.is_some());
                    let after_pair = doc.dual_dialogue_pair_at(0);
                    prop_assert!(
                        after_pair.is_some(),
                        "Enter in left Dual Dialogue column must keep the pair intact"
                    );
                }
                // Entering at end of non-empty Dialogue inside either column must append Dialogue, not Action.
                if len > 0 && off >= len {
                    prop_assert_eq!(
                        doc.block(idx + 1).data.script_kind(),
                        Some(ScriptElementKind::Dialogue)
                    );
                }
            }

            // If the document mutated, one undo must restore exact prior blocks and BlockIds.
            if doc.version() != ver_before {
                let _ = doc.undo();
                doc.check_invariants();
                let restored: Vec<(u64, BlockData)> = (0..doc.block_count())
                    .map(|i| (doc.block(i).id, doc.block(i).data.clone()))
                    .collect();
                prop_assert_eq!(restored, snapshot_before);
                let _ = doc.redo();
                doc.check_invariants();
            }
        }
    }

    #[test]
    fn proptest_auto_transition_case_insensitive_cut_rules_and_undo(
        before_words in prop::collection::vec("[a-zA-Z]{2,7}", 0..2),
        after_words in prop::collection::vec("[a-zA-Z]{2,7}", 0..2),
        cut_case in prop_oneof![Just("cut"), Just("Cut"), Just("CUT"), Just("cUt")],
        to_case in prop_oneof![Just("to:"), Just("To:"), Just("TO:"), Just("tO:")],
        punct in prop_oneof![Just("."), Just("!"), Just("?")],
        extra_long in prop::collection::vec("[a-z]{2,6}", 4..7),
        false_word in prop_oneof![Just("shortcut"), Just("executed"), Just("haircut"), Just("acutely")],
    ) {
        // 1. Short phrase with whole-word `cut` (<= 4 words before `to:`, no sentence punct) promotes.
        let mut parts: Vec<String> = before_words;
        parts.push(cut_case.to_owned());
        parts.extend(after_words);
        let phrase = format!("{} {to_case}", parts.join(" "));
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Action,
            phrase.as_str(),
        )]);
        let id = doc.block(0).id;
        let out = doc.smart_enter(DocPos::new(0, phrase.len()), None);
        doc.check_invariants();
        prop_assert_eq!(doc.block(0).id, id);
        prop_assert_eq!(
            doc.block(0).data.clone(),
            BlockData::script(ScriptElementKind::Transition, phrase.trim().to_uppercase())
        );
        prop_assert_eq!(
            doc.block(1).data.clone(),
            BlockData::script(ScriptElementKind::SceneHeading, "")
        );
        prop_assert_eq!(out.new_cursor, DocPos::new(1, 0));
        let _ = doc.undo();
        doc.check_invariants();
        prop_assert_eq!(doc.block_count(), 1);
        prop_assert_eq!(doc.block(0).data.clone(), BlockData::script(ScriptElementKind::Action, phrase.as_str()));

        // 2. False positives (sentence punct, > 4 words, or substring like `shortcut`) stay Action.
        let with_punct = format!("Wait{punct} {cut_case} {to_case}");
        let too_long = format!("{} {cut_case} {to_case}", extra_long.join(" "));
        let substring_only = format!("a {false_word} {to_case}");
        for bad in [with_punct, too_long, substring_only] {
            let mut neg = DocumentBuffer::from_blocks(vec![BlockData::script(
                ScriptElementKind::Action,
                bad.as_str(),
            )]);
            let _ = neg.smart_enter(DocPos::new(0, bad.len()), None);
            neg.check_invariants();
            prop_assert_eq!(neg.block(0).data.script_kind(), Some(ScriptElementKind::Action));
            prop_assert_eq!(neg.block(1).data.script_kind(), Some(ScriptElementKind::Action));
        }
    }
}

#[test]
fn script_projection_bolds_scene_heading_and_uppercases_preserving_inlines() {
    let sh = BlockData::script(
        ScriptElementKind::SceneHeading,
        "int. café straße ﬁnal **bold** *italic* [map](https://example.com/path) [@smith2020] [^fn1] $x+y$",
    );
    let proj = folio_core::project_block_data(&sh, None, |_| Some("(Smith, 2020)".to_owned()));
    proj.check_invariants();

    assert!(
        proj.display_text.starts_with("INT. CAFÉ STRASSE FINAL BOLD ITALIC MAP "),
        "unexpected display_text: {:?}",
        proj.display_text
    );
    assert!(
        proj.display_text.contains("(Smith, 2020)"),
        "citation label must stay verbatim: {:?}",
        proj.display_text
    );
    assert!(
        proj.display_text.contains("fn1"),
        "footnote ref must stay verbatim: {:?}",
        proj.display_text
    );
    assert_eq!(proj.links.len(), 1);
    assert_eq!(proj.links[0].target, "https://example.com/path");
    assert_eq!(&proj.display_text[proj.links[0].display_range.clone()], "MAP");
    assert_eq!(proj.citations.len(), 1);
    assert_eq!(
        &proj.display_text[proj.citations[0].display_range.clone()],
        "(Smith, 2020)"
    );
    for run in &proj.runs {
        if !run.style.is_syntax_marker() {
            assert!(
                run.style.is_bold(),
                "non-syntax run in SceneHeading must be bold: {:?}",
                run
            );
        }
    }

    // Cursor inside link must preserve link URL verbatim (lowercase) while uppercasing label.
    let raw = sh.editable_text();
    let link_start = raw.find("[map]").expect("link present");
    let proj_cur = folio_core::project_block_data(&sh, Some(link_start + 2), |_| None);
    proj_cur.check_invariants();
    assert!(
        proj_cur.display_text.contains("[MAP](https://example.com/path)"),
        "cursor inside link must keep URL lowercase: {:?}",
        proj_cur.display_text
    );

    // Cursor inside inline math must keep math expression verbatim.
    let math_start = raw.find("$x+y$").expect("math present");
    let proj_math = folio_core::project_block_data(&sh, Some(math_start + 2), |_| None);
    proj_math.check_invariants();
    assert!(
        proj_math.display_text.contains("$x+y$"),
        "cursor inside math must keep TeX lowercase: {:?}",
        proj_math.display_text
    );

    // Non-uppercase screenplay elements keep original case and non-bold default.
    let action = BlockData::script(ScriptElementKind::Action, "Mara walks in.");
    let act_proj = folio_core::project_block_data(&action, None, |_| None);
    act_proj.check_invariants();
    assert_eq!(act_proj.display_text, "Mara walks in.");
    assert!(act_proj.runs.iter().all(|r| !r.style.is_bold()));
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 256),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn script_projection_invariants_hold_for_arbitrary_unicode_and_cursors(
        kind_idx in 0usize..7,
        prefix in "[a-zA-Z0-9 ßﬁﬀİıéü]{0,16}",
        middle in "[a-zA-Z ßﬁé]{0,12}",
        suffix in "[a-zA-Z0-9 ßﬁ]{0,12}",
        cursor_frac in 0usize..64,
    ) {
        let kinds = [
            ScriptElementKind::SceneHeading,
            ScriptElementKind::Action,
            ScriptElementKind::Character,
            ScriptElementKind::Parenthetical,
            ScriptElementKind::Dialogue,
            ScriptElementKind::Transition,
            ScriptElementKind::Shot,
        ];
        let kind = kinds[kind_idx];
        let raw = format!("{prefix} *{middle}* [ref](https://ex.io/a) [@key1] {suffix}");
        let boundaries: Vec<usize> = raw
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(raw.len()))
            .collect();
        let cursor = if cursor_frac == 0 {
            None
        } else {
            Some(boundaries[cursor_frac % boundaries.len()])
        };
        let block = BlockData::script(kind, raw.as_str());
        let proj = folio_core::project_block_data(&block, cursor, |_| Some("(Author, 2024)".to_owned()));
        proj.check_invariants();
        for &b in &boundaries {
            let d = proj.raw_to_display(b);
            prop_assert!(proj.display_text.is_char_boundary(d));
        }
        if kind == ScriptElementKind::SceneHeading {
            for run in &proj.runs {
                if !run.style.is_syntax_marker() {
                    prop_assert!(run.style.is_bold());
                }
            }
        }
    }
}

#[test]
fn dual_dialogue_span_boundaries_auto_transition_edges_and_left_empty_cursor() {
    use folio_core::{detect_dual_dialogue_pair, is_auto_transition};
    use std::sync::Arc;

    // 1. DualDialogueSpan predicates (is_left, is_right, contains) and detect_dual_dialogue_pair.
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "Before."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "First."),
        BlockData::script(ScriptElementKind::Dialogue, ""),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Reply."),
        BlockData::script(ScriptElementKind::Action, "After."),
    ]);
    let blocks: Vec<Arc<folio_core::Block>> = (0..doc.block_count())
        .map(|i| Arc::new(doc.block(i).clone()))
        .collect();
    let span = detect_dual_dialogue_pair(&blocks, 2).expect("dual dialogue pair");
    assert_eq!(span.left_range, 1..4);
    assert_eq!(span.right_range, 4..6);
    assert!(span.is_left(1) && !span.is_right(1));
    assert!(span.is_right(4) && !span.is_left(4));
    assert!(!span.contains(0));
    assert!(span.contains(1));
    assert!(span.contains(5));
    assert!(!span.contains(6));
    assert!(detect_dual_dialogue_pair(&blocks, 0).is_none());
    assert!(detect_dual_dialogue_pair(&blocks, 6).is_none());

    // Single-column Character+Dialogue at end of document must return None without OOB panic.
    let solo = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Solo."),
    ]);
    assert!(solo.dual_dialogue_pair_at(0).is_none());
    assert!(solo.dual_dialogue_pair_at(1).is_none());

    // 2. Pressing Enter on an empty 2nd left Dialogue removes it and lands on right Dialogue (index 4).
    let out = doc.smart_enter(DocPos::new(3, 0), None);
    assert_eq!(
        out.new_cursor,
        DocPos::new(4, 0),
        "removing empty left dialogue at index 3 shifts right turn to 3..5 and moves caret to right dialogue at 4"
    );

    // 3. is_auto_transition boundary cases: 4-word prefix allowed, 5-word rejected, multi-byte UTF-8 safe.
    assert!(is_auto_transition("quick smash match cut to:"));
    assert!(!is_auto_transition("very quick smash match cut to:"));
    assert!(!is_auto_transition("a\u{1F600}"));
    assert!(!is_auto_transition("to:"));
}
