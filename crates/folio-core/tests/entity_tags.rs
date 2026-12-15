use folio_core::{
    BlockData, BlockType, DocPos, DocumentBuffer, DocumentMetadata, EntityCategory, EntityEntry,
    EntityTagRange, EntityTagSpan, ScriptElementKind, parse_entity_tags, parse_yaml_frontmatter,
    project_block_data, write_yaml_frontmatter,
};
use proptest::prelude::*;

#[test]
fn entity_category_and_entry_serde_round_trip_and_defaults() {
    let cases = [
        (EntityCategory::Character, "\"character\""),
        (EntityCategory::Location, "\"location\""),
        (EntityCategory::Concept, "\"concept\""),
        (EntityCategory::Term, "\"term\""),
    ];
    for (cat, expected_json) in cases {
        let json = serde_json::to_string(&cat).expect("serialize category");
        assert_eq!(json, expected_json);
        let parsed: EntityCategory = serde_json::from_str(&json).expect("deserialize category");
        assert_eq!(parsed, cat);
    }

    // `case_sensitive` defaults to `false` and `aliases` defaults to empty when omitted.
    let minimal_json = r#"{"canonical_name":"Captain Mara","category":"character"}"#;
    let entry: EntityEntry = serde_json::from_str(minimal_json).expect("deserialize minimal entry");
    assert_eq!(
        entry,
        EntityEntry {
            canonical_name: "Captain Mara".into(),
            category: EntityCategory::Character,
            aliases: Vec::new(),
            case_sensitive: false,
        }
    );

    let full = EntityEntry {
        canonical_name: "Harbor Diner".into(),
        category: EntityCategory::Location,
        aliases: vec!["The Diner".into(), "Harbor".into()],
        case_sensitive: true,
    };
    let round = serde_json::from_str::<EntityEntry>(
        &serde_json::to_string(&full).expect("serialize full entry"),
    )
    .expect("deserialize full entry");
    assert_eq!(round, full);
}

#[test]
fn document_metadata_entities_yaml_round_trip() {
    let mut meta = DocumentMetadata::default();
    assert!(meta.is_empty());

    meta.entities = vec![
        EntityEntry {
            canonical_name: "Captain Mara".into(),
            category: EntityCategory::Character,
            aliases: vec!["Mara".into(), "The Captain".into()],
            case_sensitive: false,
        },
        EntityEntry {
            canonical_name: "Harbor Diner".into(),
            category: EntityCategory::Location,
            aliases: Vec::new(),
            case_sensitive: true,
        },
        EntityEntry {
            canonical_name: "Flux: [Core] \"Alpha\"".into(),
            category: EntityCategory::Concept,
            aliases: vec!["a, b".into(), "true".into(), "has # hash".into()],
            case_sensitive: false,
        },
        EntityEntry {
            canonical_name: "Knuth-Plass".into(),
            category: EntityCategory::Term,
            aliases: vec!["KP".into(), "O'Connor".into(), "A'".into()],
            case_sensitive: true,
        },
    ];
    assert!(!meta.is_empty(), "entities must make DocumentMetadata non-empty");

    let mut yaml = String::new();
    write_yaml_frontmatter(&meta, &mut yaml);
    assert!(yaml.contains("entities:\n"), "yaml:\n{yaml}");
    assert!(yaml.contains("  - name: Captain Mara\n"), "yaml:\n{yaml}");
    assert!(yaml.contains("    category: character\n"), "yaml:\n{yaml}");
    assert!(
        yaml.contains("    aliases: [Mara, The Captain]\n"),
        "yaml:\n{yaml}"
    );
    assert!(
        !yaml.contains("case_sensitive: false"),
        "default case_sensitive: false should be omitted:\n{yaml}"
    );
    assert!(yaml.contains("    case_sensitive: true\n"), "yaml:\n{yaml}");

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta.clone()),
        BlockData::text("Story body."),
    ]);
    let md = doc.to_markdown();
    let reloaded_md = DocumentBuffer::from_markdown(&md);
    reloaded_md.check_invariants();
    assert_eq!(reloaded_md.document_metadata(), Some(&meta));
}

#[test]
fn yaml_frontmatter_parses_external_entities_block_lists_and_trailing_fields() {
    let raw = "\
title: Sea Story
entities:
  - name: Captain Mara
    category: character
    aliases:
      - Mara
      - 'The Captain'
  - canonical_name: Harbor Diner
    category: LOCATION
    case_sensitive: true
  - name: Unnamed Cat
abstract: |-
  Still parsed after entities.
";
    let parsed = parse_yaml_frontmatter(raw).expect("parse external yaml");
    assert_eq!(parsed.title, "Sea Story");
    assert_eq!(parsed.abstract_text, "Still parsed after entities.");
    assert_eq!(
        parsed.entities,
        vec![
            EntityEntry {
                canonical_name: "Captain Mara".into(),
                category: EntityCategory::Character,
                aliases: vec!["Mara".into(), "The Captain".into()],
                case_sensitive: false,
            },
            EntityEntry {
                canonical_name: "Harbor Diner".into(),
                category: EntityCategory::Location,
                aliases: Vec::new(),
                case_sensitive: true,
            },
            EntityEntry {
                canonical_name: "Unnamed Cat".into(),
                category: EntityCategory::Character,
                aliases: Vec::new(),
                case_sensitive: false,
            },
        ]
    );

    let empty_list = parse_yaml_frontmatter("title: Empty\nentities: []\nauthor: Alex")
        .expect("empty entities flow list");
    assert!(empty_list.entities.is_empty());
    assert_eq!(empty_list.author, "Alex");
}

#[test]
fn parse_entity_tags_handles_targets_displays_escapes_code_spans_and_malformed_inputs() {
    let s = "Meet [[Captain Mara]] at [[Harbor Diner|the diner]].";
    let tags = parse_entity_tags(s);
    assert_eq!(tags.len(), 2);
    assert_eq!(&s[tags[0].raw_range.clone()], "[[Captain Mara]]");
    assert_eq!(&s[tags[0].target_range.clone()], "Captain Mara");
    assert_eq!(&s[tags[0].display_range.clone()], "Captain Mara");
    assert_eq!(&s[tags[1].raw_range.clone()], "[[Harbor Diner|the diner]]");
    assert_eq!(&s[tags[1].target_range.clone()], "Harbor Diner");
    assert_eq!(&s[tags[1].display_range.clone()], "the diner");

    // Escapes and code spans are skipped, double backslash allows tag.
    let skipped = r"Escaped \[[Nope]], real \\[[Yep]], code `[[InCode]]` and ``[[AlsoCode]]`` then [[After]].";
    let skipped_tags: Vec<&str> = parse_entity_tags(skipped)
        .into_iter()
        .map(|t| &skipped[t.target_range])
        .collect();
    assert_eq!(skipped_tags, vec!["Yep", "After"]);

    // Rejects empty targets, empty displays, newlines, and unclosed brackets, while recovering later valid tags.
    let malformed = "[[]] [[   ]] [[|disp]] [[target|]] [[target|  ]] [[line\nbreak]] [[unclosed and [[Valid]] [[[Nested]]]";
    let recovered: Vec<(&str, &str)> = parse_entity_tags(malformed)
        .into_iter()
        .map(|t| (&malformed[t.target_range], &malformed[t.display_range]))
        .collect();
    assert_eq!(recovered, vec![("Valid", "Valid"), ("Nested", "Nested")]);

    // Multi-byte UTF-8 safety.
    let utf8 = "Café [[Élodie|Élo]] — 日本語 [[東京|Tokyo]] 🌊";
    let u_tags = parse_entity_tags(utf8);
    assert_eq!(u_tags.len(), 2);
    assert_eq!(&utf8[u_tags[0].target_range.clone()], "Élodie");
    assert_eq!(&utf8[u_tags[0].display_range.clone()], "Élo");
    assert_eq!(&utf8[u_tags[1].target_range.clone()], "東京");
    assert_eq!(&utf8[u_tags[1].display_range.clone()], "Tokyo");
}

#[test]
fn block_summary_entity_tag_block_count_tracks_edits_types_and_undo() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Plain prose."),
        BlockData::text("Has [[Captain Mara]] tag."),
        BlockData::code("rust", "let x = arr[[0]];"),
    ]);
    doc.check_invariants();
    assert_eq!(
        doc.entity_tag_block_count(),
        1,
        "code blocks must not count toward entity_tag_block_count"
    );

    // Editing block 0 to add `[[` bumps count to 2.
    let _ = doc.insert_text(DocPos::new(0, 6), "[[Harbor]] ");
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 2);

    // Undo restores count to 1.
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1);

    // Converting block 1 to Code drops count to 0; undo restores it to 1.
    let _ = doc.convert_block_type(1, BlockType::Code, DocPos::new(1, 0));
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 0);
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1);

    // Deleting block 1 drops count to 0; undo restores it to 1.
    let _ = doc.delete_block(1, DocPos::new(1, 0));
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 0);
    let _ = doc.undo();
    doc.check_invariants();
    assert_eq!(doc.entity_tag_block_count(), 1);
}

#[test]
fn project_block_data_collapses_unfocused_entity_tags_and_reveals_when_focused() {
    let data = BlockData::text("Meet [[Captain Mara|Mara]] at [[Harbor Diner]].");

    // Unfocused: collapses `[[Captain Mara|`, `]]`, `[[`, `]]`.
    let unfocused = project_block_data(&data, None, |_| None);
    unfocused.check_invariants();
    assert_eq!(unfocused.display_text, "Meet Mara at Harbor Diner.");
    assert_eq!(
        unfocused.entity_tags,
        vec![
            EntityTagSpan {
                raw_range: 5..26,
                display_range: 5..9,
                target_name: "Captain Mara".into(),
            },
            EntityTagSpan {
                raw_range: 30..46,
                display_range: 13..25,
                target_name: "Harbor Diner".into(),
            },
        ]
    );
    assert!(
        unfocused
            .runs
            .iter()
            .any(|r| r.display_range == (5..9) && r.style.is_entity_tag())
    );
    assert!(
        unfocused
            .runs
            .iter()
            .any(|r| r.display_range == (13..25) && r.style.is_entity_tag())
    );

    // Focused inside first tag: reveals first tag verbatim with lossless mapping, second stays collapsed.
    let focused = project_block_data(&data, Some(10), |_| None);
    focused.check_invariants();
    assert_eq!(
        focused.display_text,
        "Meet [[Captain Mara|Mara]] at Harbor Diner."
    );
    assert_eq!(focused.raw_to_display(5), 5);
    assert_eq!(focused.raw_to_display(20), 20);
    assert_eq!(focused.raw_to_display(26), 26);
    assert_eq!(focused.display_to_raw(20), 20);
    assert_eq!(focused.entity_tags.len(), 1);
    assert_eq!(focused.entity_tags[0].target_name, "Harbor Diner");
    assert_eq!(
        &focused.display_text[focused.entity_tags[0].display_range.clone()],
        "Harbor Diner"
    );

    // Uppercase screenplay block with Unicode expansion preserves entity_tags bounds.
    let script_block = BlockData::script(
        ScriptElementKind::SceneHeading,
        "int. straße [[Harbor Diner|diner]] - night",
    );
    let script_proj = project_block_data(&script_block, None, |_| None);
    script_proj.check_invariants();
    assert_eq!(script_proj.display_text, "INT. STRASSE DINER - NIGHT");
    assert_eq!(script_proj.entity_tags.len(), 1);
    assert_eq!(script_proj.entity_tags[0].target_name, "Harbor Diner");
    assert_eq!(
        &script_proj.display_text[script_proj.entity_tags[0].display_range.clone()],
        "DINER"
    );
}

fn arb_yaml_name() -> impl Strategy<Value = String> {
    prop::string::string_regex("[A-Za-z0-9 _:\\-\\'\",\\[\\]\\{\\}#]{1,24}")
        .unwrap()
        .prop_filter("non-blank", |s| !s.trim().is_empty())
        .prop_map(|s| s.trim().to_owned())
}

fn arb_entity_entry() -> impl Strategy<Value = EntityEntry> {
    (
        arb_yaml_name(),
        prop_oneof![
            Just(EntityCategory::Character),
            Just(EntityCategory::Location),
            Just(EntityCategory::Concept),
            Just(EntityCategory::Term),
        ],
        prop::collection::vec(arb_yaml_name(), 0..4),
        any::<bool>(),
    )
        .prop_map(|(canonical_name, category, aliases, case_sensitive)| EntityEntry {
            canonical_name,
            category,
            aliases,
            case_sensitive,
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn prop_yaml_frontmatter_entities_round_trip(
        entries in prop::collection::vec(arb_entity_entry(), 0..8),
        title in prop::string::string_regex("[A-Za-z0-9 :\\-]{0,20}").unwrap(),
    ) {
        let meta = DocumentMetadata {
            title: title.trim().to_owned(),
            entities: entries,
            ..DocumentMetadata::default()
        };
        let mut yaml = String::new();
        write_yaml_frontmatter(&meta, &mut yaml);
        let body = yaml
            .strip_prefix("---\n")
            .and_then(|s| s.strip_suffix("---"))
            .expect("valid yaml fences");
        let parsed = parse_yaml_frontmatter(body).expect("round-trip parse");
        prop_assert_eq!(parsed, meta);
    }

    #[test]
    fn prop_parse_entity_tags_invariants(raw in "[a-zA-Z0-9 \\[\\]|`\\\\\né🦀]{0,96}") {
        let tags: Vec<EntityTagRange> = parse_entity_tags(&raw);
        let mut prev_end = 0usize;
        for tag in &tags {
            prop_assert!(tag.raw_range.start >= prev_end);
            prop_assert!(tag.raw_range.start < tag.raw_range.end);
            prop_assert!(tag.raw_range.end <= raw.len());
            prop_assert!(raw.is_char_boundary(tag.raw_range.start));
            prop_assert!(raw.is_char_boundary(tag.raw_range.end));
            prop_assert!(raw.is_char_boundary(tag.target_range.start));
            prop_assert!(raw.is_char_boundary(tag.target_range.end));
            prop_assert!(raw.is_char_boundary(tag.display_range.start));
            prop_assert!(raw.is_char_boundary(tag.display_range.end));
            prop_assert!(tag.raw_range.start + 2 <= tag.target_range.start);
            prop_assert!(tag.target_range.start < tag.target_range.end);
            prop_assert!(tag.target_range.end <= tag.raw_range.end - 2);
            prop_assert!(tag.raw_range.start + 2 <= tag.display_range.start);
            prop_assert!(tag.display_range.start < tag.display_range.end);
            prop_assert!(tag.display_range.end <= tag.raw_range.end - 2);
            let raw_slice = &raw[tag.raw_range.clone()];
            prop_assert!(raw_slice.starts_with("[["));
            prop_assert!(raw_slice.ends_with("]]"));
            prop_assert!(!raw_slice.contains('\n'));
            prop_assert!(!raw_slice.contains('\r'));
            prop_assert!(!raw[tag.target_range.clone()].trim().is_empty());
            prop_assert!(!raw[tag.display_range.clone()].trim().is_empty());
            prev_end = tag.raw_range.end;
        }
    }

    #[test]
    fn prop_project_entity_tags_preserves_invariants_at_every_cursor(
        raw in "[a-zA-Z0-9 \\[\\]|`\\\\é]{0,48}"
    ) {
        let data = BlockData::text(raw.clone());
        let unf = project_block_data(&data, None, |_| None);
        unf.check_invariants();
        for (idx, _) in raw.char_indices() {
            let proj = project_block_data(&data, Some(idx), |_| None);
            proj.check_invariants();
        }
        let at_end = project_block_data(&data, Some(raw.len()), |_| None);
        at_end.check_invariants();
    }
}

#[test]
fn detect_active_entity_trigger_handles_escapes_code_invalid_chars_and_autoclose() {
    use folio_core::{EntityTrigger, detect_active_entity_trigger};

    // Non-char-boundary inside multi-byte UTF-8 returns None safely.
    assert!(detect_active_entity_trigger("é[[Ma", 1).is_none());

    // Odd vs even preceding backslashes.
    assert!(detect_active_entity_trigger(r"\[[Ma", 5).is_none());
    assert!(detect_active_entity_trigger(r"\\\[[Ma", 7).is_none());
    assert_eq!(
        detect_active_entity_trigger(r"\\[[Ma", 6),
        Some(EntityTrigger {
            block_idx: 0,
            replace_range: 2..6,
            query: "Ma".into(),
        })
    );

    // Odd vs even backticks before `[[`.
    assert!(detect_active_entity_trigger("`code [[Ma", 10).is_none());
    assert_eq!(
        detect_active_entity_trigger("`code` [[Ma", 11),
        Some(EntityTrigger {
            block_idx: 0,
            replace_range: 7..11,
            query: "Ma".into(),
        })
    );

    // Forbidden query chars and exact 80-byte boundary.
    for bad in [
        "[[a]b",
        "[[a[b",
        "[[a|b",
        "[[a`b",
        "[[a\nb",
        "[[a\rb",
    ] {
        assert!(
            detect_active_entity_trigger(bad, bad.len()).is_none(),
            "must reject {bad:?}"
        );
    }
    let exact80 = format!("[[{}", "a".repeat(80));
    assert_eq!(
        detect_active_entity_trigger(&exact80, exact80.len()).map(|t| t.query.len()),
        Some(80)
    );
    let over80 = format!("[[{}", "a".repeat(81));
    assert!(detect_active_entity_trigger(&over80, over80.len()).is_none());

    // Immediately-following auto-closed `]]` is consumed in replace_range.
    assert_eq!(
        detect_active_entity_trigger("See [[Ma]] rest", 8),
        Some(EntityTrigger {
            block_idx: 0,
            replace_range: 4..10,
            query: "Ma".into(),
        })
    );
}

#[test]
fn parse_entity_tags_handles_escapes_multitick_code_single_bracket_and_offsets() {
    use folio_core::{EntityTagRange, parse_entity_tags, try_parse_entity_tag_at};

    // Single `[` or non-`[[` start rejected by try_parse_entity_tag_at.
    assert!(try_parse_entity_tag_at("[Solo]]", 0).is_none());
    assert!(try_parse_entity_tag_at("x[[A]]", 0).is_none());
    // Single `]` inside tag body rejected.
    assert!(try_parse_entity_tag_at("[[A]B]]", 0).is_none());
    // Non-zero start offset with padded target and display preserves exact byte offsets.
    let s = "xx[[  Mara  |  Boss  ]]yy";
    assert_eq!(
        try_parse_entity_tag_at(s, 2),
        Some(EntityTagRange {
            raw_range: 2..23,
            target_range: 6..10,
            display_range: 15..19,
        })
    );

    // Escapes, trailing backslash, unclosed backtick, multi-tick code span, and single `[` before `[[`.
    let raw = r"\[[Esc]] ``[[Code]]`` `unclosed [prefix [[Real|Disp]] end\";
    let tags = parse_entity_tags(raw);
    assert_eq!(tags.len(), 1);
    assert_eq!(&raw[tags[0].target_range.clone()], "Real");
    assert_eq!(&raw[tags[0].display_range.clone()], "Disp");

    // Trailing single `]` at EOF, code span starting at byte 0, and adjacent multi-tick spans.
    assert!(try_parse_entity_tag_at("[[a]", 0).is_none());
    let zero_start = "`[[No]]`[[Yes]]";
    let zero_tags = parse_entity_tags(zero_start);
    assert_eq!(zero_tags.len(), 1);
    assert_eq!(&zero_start[zero_tags[0].target_range.clone()], "Yes");

    let adjacent_ticks = "``[[No1]]`` [[Yes2]] ``[[No2]]``";
    let adj_tags = parse_entity_tags(adjacent_ticks);
    assert_eq!(adj_tags.len(), 1);
    assert_eq!(&adjacent_ticks[adj_tags[0].target_range.clone()], "Yes2");
}

#[test]
fn regression_parse_entity_tags_and_strip_align_with_parse_inlines_across_math_links_and_cites() {
    use folio_core::{InlineKind, markdown::strip_entity_tags_to_display, parse_inlines};

    let raw = "Math $[[Alice]]$, link [bio](https://x.io/[[Alice]]), image ![pic](https://x.io/[[Alice]].png), cite [@key, p. [[Alice]]], angle <https://x.io/[[Alice]]>, bare https://x.io/[[Alice]], real [[Bob|Bobby]].";
    let tags = parse_entity_tags(raw);
    assert_eq!(tags.len(), 1, "only [[Bob|Bobby]] is a real entity tag: {tags:?}");
    assert_eq!(&raw[tags[0].target_range.clone()], "Bob");
    assert_eq!(&raw[tags[0].display_range.clone()], "Bobby");

    let inline_tags: Vec<_> = parse_inlines(raw, 0)
        .into_iter()
        .filter(|s| matches!(s.kind, InlineKind::EntityTag { .. }))
        .collect();
    assert_eq!(inline_tags.len(), 1);
    assert_eq!(inline_tags[0].raw_range, tags[0].raw_range);

    let stripped = strip_entity_tags_to_display(raw);
    assert_eq!(
        stripped,
        "Math $[[Alice]]$, link [bio](https://x.io/[[Alice]]), image ![pic](https://x.io/[[Alice]].png), cite [@key, p. [[Alice]]], angle <https://x.io/[[Alice]]>, bare https://x.io/[[Alice]], real Bobby."
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 96,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn prop_parse_entity_tags_always_matches_parse_inlines(
        tokens in prop::collection::vec(
            prop_oneof![
                Just("[[Alice]]"),
                Just("[[Alice|Al]]"),
                Just("$"),
                Just("`"),
                Just("``"),
                Just("\\"),
                Just("["),
                Just("]("),
                Just(")"),
                Just("!["),
                Just("[@k, "),
                Just("]"),
                Just("*"),
                Just("**"),
                Just("<https://x.io/"),
                Just(">"),
                Just("https://x.io/"),
                Just(" "),
                Just("word"),
            ],
            1..12,
        )
    ) {
        use folio_core::{InlineKind, parse_inlines};

        let raw: String = tokens.concat();
        let tags = parse_entity_tags(&raw);
        let inline_tags: Vec<(std::ops::Range<usize>, std::ops::Range<usize>, String)> =
            parse_inlines(&raw, 0)
                .into_iter()
                .filter_map(|span| match span.kind {
                    InlineKind::EntityTag { target_name } => {
                        Some((span.raw_range, span.content_range, target_name))
                    }
                    _ => None,
                })
                .collect();
        let parsed_tuples: Vec<(std::ops::Range<usize>, std::ops::Range<usize>, String)> = tags
            .into_iter()
            .map(|t| {
                (
                    t.raw_range,
                    t.display_range,
                    raw[t.target_range].to_owned(),
                )
            })
            .collect();
        prop_assert_eq!(parsed_tuples, inline_tags);
    }
}
