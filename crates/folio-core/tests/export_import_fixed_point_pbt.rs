//! Property-based round-trip tests for every bidirectional document export/import pair in Folio:
//!
//! 1. Native Folio JSON (`.folio`): 1-step lossless (`import_1 == doc` and `export_2 == export_1`)
//! 2. Markdown (`.md`): 1-step lossless (`import_1 == doc` and `export_2 == export_1`)
//! 3. Fountain (`.fountain`): 1-step fixed point (`export_2 == export_1` and `import_2 == import_1`)
//! 4. Final Draft (`.fdx`): 1-step fixed point (`export_2 == export_1` and `import_2 == import_1`)
//!    both with and without `<ScriptNote>` comments.
//!
//! No two-step convergence relaxation is allowed: lossless formats (`.folio`, `.md`) must preserve
//! every block, annotation, and metadata field on the very first round-trip, and lossy screenplay
//! formats (`.fountain`, `.fdx`) must reach an exact fixed point on the very first export/import
//! cycle even on adversarial inputs.

use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, BlockText, CalloutKind,
    DocumentBuffer, DocumentMetadata, EntityCategory, EntityEntry, ScriptElementKind, export_fdx,
    export_fountain, import_fdx, import_fountain,
};
use proptest::prelude::*;

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

#[derive(Debug, Clone, PartialEq)]
struct CanonicalDoc {
    blocks: Vec<(BlockData, bool, BlockAnnotations)>,
}

fn canonicalize(doc: &DocumentBuffer) -> CanonicalDoc {
    let blocks = (0..doc.block_count())
        .map(|i| {
            let b = doc.block(i);
            (
                b.data.clone(),
                b.omitted,
                doc.block_annotations_at(i).clone(),
            )
        })
        .collect();
    CanonicalDoc { blocks }
}

fn arb_inline_text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.;:?!'\"&<>\\-()_*/]{0,40}",
        prop_oneof![
            Just("Plain prose line.".to_owned()),
            Just("Rain lashes **neon** & *fog* past <u>glass</u>.".to_owned()),
            Just("A & B < C > \"D\" 'E'".to_owned()),
            Just("INT. NOT A SCENE - NIGHT".to_owned()),
            Just("CUT TO:".to_owned()),
            Just("FADE OUT.".to_owned()),
            Just("MARA (V.O.)".to_owned()),
            Just("[[Captain Mara|Mara]] checks [[Harbor Diner]].".to_owned()),
            Just("/* maybe boneyard */ and > arrow and = syn and @char".to_owned()),
            Just("/*/ and /**/ and [[[raw]]]".to_owned()),
            Just("First line\nSecond line".to_owned()),
            Just(">A".to_owned()),
            Just("[!NOTE] spoof".to_owned()),
            Just("---".to_owned()),
            Just("--".to_owned()),
            Just("# Not a heading".to_owned()),
            Just("- Not a bullet".to_owned()),
            Just("1. Not numbered".to_owned()),
            Just("$$not_math$$".to_owned()),
            Just("```rust".to_owned()),
            Just("<!-- folio:block action -->".to_owned()),
            Just("   leading and trailing spaces   ".to_owned()),
            Just("".to_owned()),
        ],
    ]
}

fn arb_single_line_scalar() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.:;\\-_'\"&<>/?@#]{0,24}",
        Just(String::new()),
    ]
}

fn arb_entity_category() -> impl Strategy<Value = EntityCategory> {
    prop_oneof![
        Just(EntityCategory::Character),
        Just(EntityCategory::Location),
        Just(EntityCategory::Concept),
        Just(EntityCategory::Term),
    ]
}

fn arb_entity_entry() -> impl Strategy<Value = EntityEntry> {
    (
        "[A-Za-z0-9 _\\-]{1,18}",
        arb_entity_category(),
        prop::collection::vec("[A-Za-z0-9 _\\-]{1,14}", 0..3),
        any::<bool>(),
    )
        .prop_filter("non-empty trimmed name", |(n, _, _, _)| !n.trim().is_empty())
        .prop_map(|(name, category, aliases, case_sensitive)| EntityEntry {
            canonical_name: name.trim().to_owned(),
            category,
            aliases: aliases
                .into_iter()
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty())
                .collect(),
            case_sensitive,
        })
}

fn arb_metadata(include_scholarly: bool) -> impl Strategy<Value = DocumentMetadata> {
    let base = (
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
    );
    let extra = (
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        prop_oneof![
            Just(String::new()),
            Just("First abstract line.\nSecond abstract line.".to_owned()),
            "[A-Za-z0-9 ,.]{0,28}",
        ],
        prop::collection::vec(arb_entity_entry(), 0..3),
    );
    (base, extra).prop_map(
        move |(
            (title, credit, author, draft, date, contact),
            (subtitle, affiliation, email, orcid, website, keywords, abstract_text, entities),
        )| {
            if include_scholarly {
                DocumentMetadata {
                    title,
                    subtitle,
                    author,
                    affiliation,
                    email,
                    orcid,
                    website,
                    date,
                    abstract_text,
                    keywords,
                    credit,
                    draft,
                    contact,
                    entities,
                }
            } else {
                DocumentMetadata {
                    title,
                    credit,
                    author,
                    draft,
                    date,
                    contact,
                    ..DocumentMetadata::default()
                }
            }
        },
    )
}

fn arb_script_kind() -> impl Strategy<Value = ScriptElementKind> {
    prop_oneof![
        Just(ScriptElementKind::SceneHeading),
        Just(ScriptElementKind::Action),
        Just(ScriptElementKind::Character),
        Just(ScriptElementKind::Parenthetical),
        Just(ScriptElementKind::Dialogue),
        Just(ScriptElementKind::Transition),
        Just(ScriptElementKind::Shot),
    ]
}

fn arb_callout_kind() -> impl Strategy<Value = CalloutKind> {
    prop_oneof![
        Just(CalloutKind::Note),
        Just(CalloutKind::Tip),
        Just(CalloutKind::Important),
        Just(CalloutKind::Warning),
        Just(CalloutKind::Caution),
    ]
}

fn arb_flag_bit() -> impl Strategy<Value = BlockFlags> {
    prop_oneof![
        Just(BlockFlags::TODO),
        Just(BlockFlags::CRITIQUE),
        Just(BlockFlags::SYNOPSIS),
        Just(BlockFlags::OMITTED),
        Just(BlockFlags::ALT),
    ]
}

fn arb_block_annotations() -> impl Strategy<Value = BlockAnnotations> {
    let flags_strat = prop::collection::vec(arb_flag_bit(), 0..3).prop_map(|fs| {
        fs.into_iter()
            .fold(BlockFlags::from_bits(0), |acc, f| acc.with(f))
    });

    let comment_strat = (
        arb_flag_bit(),
        prop::option::of("[A-Za-z]{2,10}"),
        "[A-Za-z0-9 ,.:;\\-_'&<>]{1,30}",
    )
        .prop_map(|(flag, author, text)| {
            BlockComment::with_author(flag, author.as_deref(), text)
        });

    (flags_strat, prop::collection::vec(comment_strat, 0..3))
        .prop_map(|(flags, comments)| BlockAnnotations::from_parts(flags, comments))
}

fn arb_script_block_data() -> impl Strategy<Value = BlockData> {
    (arb_script_kind(), arb_inline_text(), any::<bool>()).prop_map(|(kind, text, dual)| {
        let dual_allowed = dual && kind == ScriptElementKind::Character;
        BlockData::Script {
            kind,
            text: BlockText::from_str_slice(&text),
            dual: dual_allowed,
        }
    })
}

fn arb_table_block() -> impl Strategy<Value = BlockData> {
    (1usize..4, 0usize..3).prop_flat_map(|(cols, row_count)| {
        let headers = prop::collection::vec("[A-Za-z0-9 _\\-]{1,12}", cols..=cols);
        let rows = prop::collection::vec(
            prop::collection::vec("[A-Za-z0-9 _\\-]{0,12}", cols..=cols),
            row_count..=row_count,
        );
        (headers, rows).prop_map(|(headers, rows)| BlockData::Table {
            headers,
            rows,
            raw_edit: None,
        })
    })
}

fn arb_any_block_data(include_bib: bool) -> impl Strategy<Value = BlockData> {
    let core = prop_oneof![
        3 => arb_inline_text().prop_map(BlockData::text),
        2 => (1u8..=6u8, "[A-Za-z0-9 ,.:;\\-_]{1,24}").prop_map(|(l, t)| BlockData::heading(l, t)),
        2 => arb_inline_text().prop_map(BlockData::bullet_item),
        2 => arb_inline_text().prop_map(BlockData::numbered_item),
        2 => arb_inline_text().prop_map(BlockData::quote),
        2 => (arb_callout_kind(), arb_inline_text()).prop_map(|(k, t)| BlockData::callout(k, t)),
        1 => (
            prop_oneof![Just(String::new()), Just("rust".to_owned()), Just("python".to_owned())],
            "[A-Za-z0-9 _=();\\n]{0,36}",
        ).prop_map(|(lang, code)| BlockData::code(lang, code)),
        1 => "[a-z0-9 +\\-^_{}=\\\\]{1,28}".prop_map(BlockData::latex),
        1 => Just(BlockData::Divider),
        1 => ("[A-Za-z0-9 _\\-]{0,14}", "[a-z0-9_\\-/]{1,18}\\.png").prop_map(|(alt, path)| BlockData::Image {
            alt,
            path,
            raw_edit: None,
        }),
        1 => ("[A-Za-z0-9 _\\-]{0,14}", "[a-z0-9_\\-/]{1,18}\\.mp4").prop_map(|(caption, path)| BlockData::Video {
            caption,
            path,
            raw_edit: None,
        }),
        1 => arb_table_block(),
        4 => arb_script_block_data(),
    ];
    if include_bib {
        prop_oneof![
            12 => core,
            1 => ("[a-z0-9_]{2,12}", "[A-Za-z0-9 ,.()]{4,32}").prop_map(|(k, t)| BlockData::bibliography_entry(k, t)),
        ]
        .boxed()
    } else {
        core.boxed()
    }
}

fn build_doc_from_parts(
    meta: Option<DocumentMetadata>,
    body: Vec<(BlockData, BlockAnnotations)>,
) -> DocumentBuffer {
    let mut blocks: Vec<AnnotatedBlock> = Vec::with_capacity(body.len() + usize::from(meta.is_some()));
    if let Some(m) = meta {
        blocks.push(AnnotatedBlock::plain(BlockData::document_metadata(m)));
    }
    for (data, ann) in body {
        blocks.push(AnnotatedBlock::annotated(data, ann));
    }
    if blocks.is_empty() {
        blocks.push(AnnotatedBlock::plain(BlockData::text("")));
    }
    let doc = DocumentBuffer::from_annotated_blocks(blocks);
    doc.check_invariants();
    doc
}

fn arb_full_folio_doc() -> impl Strategy<Value = DocumentBuffer> {
    (
        prop::option::of(arb_metadata(true)),
        prop::collection::vec(
            (arb_any_block_data(true), arb_block_annotations()),
            1..12,
        ),
    )
        .prop_map(|(meta, body)| build_doc_from_parts(meta, body))
}

fn arb_markdown_doc() -> impl Strategy<Value = DocumentBuffer> {
    (
        prop::option::of(arb_metadata(true)),
        prop::collection::vec(
            (arb_any_block_data(false), arb_block_annotations()),
            1..12,
        ),
    )
        .prop_map(|(meta, body)| build_doc_from_parts(meta, body))
}

fn arb_screenplay_or_hybrid_doc() -> impl Strategy<Value = DocumentBuffer> {
    let block_strat = prop_oneof![
        6 => arb_script_block_data(),
        1 => arb_any_block_data(false),
    ];
    (
        prop::option::of(arb_metadata(false)),
        prop::collection::vec((block_strat, arb_block_annotations()), 1..14),
    )
        .prop_map(|(meta, body)| build_doc_from_parts(meta, body))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 64),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Native `.folio` JSON must be a lossless 1-step fixed point across all 15 block types,
    /// metadata fields, entities, flags, and comment chains.
    #[test]
    fn prop_folio_json_export_import_fixed_point(doc in arb_full_folio_doc()) {
        let export_1 = doc.to_folio_json().expect("first .folio export");
        let import_1 = DocumentBuffer::from_folio_json(&export_1).expect("first .folio import");
        import_1.check_invariants();

        let export_2 = import_1.to_folio_json().expect("second .folio export");
        let import_2 = DocumentBuffer::from_folio_json(&export_2).expect("second .folio import");
        import_2.check_invariants();

        prop_assert_eq!(export_2, export_1, ".folio export must reach fixed point");
        prop_assert_eq!(canonicalize(&import_1), canonicalize(&doc), ".folio round-trip must be lossless");
        prop_assert_eq!(canonicalize(&import_2), canonicalize(&import_1));
    }

    /// Markdown (`.md`) must be 1-step lossless (`import_1 == doc` and `export_2 == export_1`)
    /// across all Markdown-representable block types, YAML frontmatter, entities, script blocks,
    /// annotations, and arbitrary text content (including syntax-like strings).
    #[test]
    fn prop_markdown_export_import_lossless(doc in arb_markdown_doc()) {
        let export_1 = doc.to_markdown();
        let import_1 = DocumentBuffer::from_markdown(&export_1);
        import_1.check_invariants();

        let export_2 = import_1.to_markdown();
        let import_2 = DocumentBuffer::from_markdown(&export_2);
        import_2.check_invariants();

        prop_assert_eq!(
            canonicalize(&import_1),
            canonicalize(&doc),
            "Markdown first round-trip must be 1-step lossless"
        );
        prop_assert_eq!(
            export_2,
            export_1,
            "Markdown export -> import -> export failed fixed point"
        );
        prop_assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "Markdown second import drifted"
        );
    }

    /// Fountain (`.fountain`) export -> import -> export must reach an exact 1-step fixed point
    /// (`export_2 == export_1` and `import_2 == import_1`) across all screenplay elements, dual
    /// dialogue, omitted blocks, synopses, notes, title pages, hybrid prose blocks, and arbitrary
    /// adversarial text content (including `/* ... */` and `[[...]]`).
    #[test]
    fn prop_fountain_export_import_fixed_point(doc in arb_screenplay_or_hybrid_doc()) {
        let export_1 = export_fountain(&doc);
        let import_1 = import_fountain(&export_1);
        import_1.check_invariants();

        let export_2 = export_fountain(&import_1);
        let import_2 = import_fountain(&export_2);
        import_2.check_invariants();

        prop_assert_eq!(
            export_2,
            export_1,
            "Fountain export -> import -> export failed 1-step fixed point"
        );
        prop_assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "Fountain second import lost additional information"
        );
    }

    /// Final Draft (`.fdx`) export -> import -> export must reach an exact 1-step fixed point
    /// (`export_2 == export_1` and `import_2 == import_1`) both with and without `<ScriptNote>`
    /// comments across all screenplay elements, dual dialogue, inline styles, XML special
    /// characters, title pages, and hybrid prose blocks, even on adversarial inputs.
    #[test]
    fn prop_fdx_export_import_fixed_point(
        doc in arb_screenplay_or_hybrid_doc(),
        include_notes in any::<bool>(),
    ) {
        let export_1 = export_fdx(&doc, include_notes);
        let import_1 = import_fdx(&export_1).expect("first FDX import must succeed");
        import_1.check_invariants();

        let export_2 = export_fdx(&import_1, include_notes);
        let import_2 = import_fdx(&export_2).expect("second FDX import must succeed");
        import_2.check_invariants();

        prop_assert_eq!(
            export_2,
            export_1,
            "FDX export -> import -> export failed fixed point (include_notes={})",
            include_notes
        );
        prop_assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "FDX second import lost additional information (include_notes={})",
            include_notes
        );
    }
}

#[test]
fn markdown_keeps_clean_syntax_for_normal_blocks_and_uses_raw_directive_for_edge_cases() {
    // 1. Normal portable blocks must NOT emit `<!-- folio:raw ... -->`.
    let clean_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Normal paragraph."),
        BlockData::text("$$open only"),
        BlockData::text("close only$$"),
        BlockData::heading(2, "Normal heading"),
        BlockData::bullet_item("Normal bullet"),
        BlockData::bullet_item("- single dash"),
        BlockData::numbered_item("Normal item"),
        BlockData::quote("Normal quote"),
        BlockData::callout(CalloutKind::Note, "Normal callout"),
        BlockData::code("rust", "let x = 1;"),
        BlockData::latex("E = mc^2"),
        BlockData::Image {
            alt: "Photo".into(),
            path: "pic.png".into(),
            raw_edit: None,
        },
        BlockData::Video {
            caption: "Clip".into(),
            path: "clip.mp4".into(),
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec!["A".into(), "B".into()],
            rows: vec![vec!["1".into(), "2".into()]],
            raw_edit: None,
        },
        BlockData::Divider,
        BlockData::script(ScriptElementKind::Action, "Normal action."),
    ]);
    let clean_md = clean_doc.to_markdown();
    assert!(
        !clean_md.contains("<!-- folio:raw"),
        "normal portable blocks must not emit folio:raw directives:\n{clean_md}"
    );
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&clean_md)),
        canonicalize(&clean_doc)
    );

    // Sole unannotated empty Text emits "", while annotated empty Text or multi-block empty Text preserves losslessly.
    assert_eq!(DocumentBuffer::from_blocks(vec![BlockData::text("")]).to_markdown(), "");
    let mut ann_empty = AnnotatedBlock::plain(BlockData::text(""));
    ann_empty.annotations.set_flag(BlockFlags::TODO);
    let ann_empty_doc = DocumentBuffer::from_annotated_blocks(vec![ann_empty]);
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&ann_empty_doc.to_markdown())),
        canonicalize(&ann_empty_doc)
    );
    let non_empty_single = DocumentBuffer::from_blocks(vec![BlockData::text("solo")]);
    assert_eq!(non_empty_single.to_markdown(), "solo");
    let single_sigil = DocumentBuffer::from_blocks(vec![BlockData::text(">A")]);
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&single_sigil.to_markdown())),
        canonicalize(&single_sigil)
    );

    // 2. Edge-case blocks that would drift or re-type in plain Markdown must round-trip losslessly via `folio:raw`.
    let edge_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("$$"),
        BlockData::text("$$x$$"),
        BlockData::text("![alt](a.png)"),
        BlockData::text("<video src=\"clip.mp4\" controls></video>"),
        BlockData::text("<!-- folio:flags todo -->"),
        BlockData::text("<!-- folio:block action -->"),
        BlockData::text("<!-- folio:raw {\"type\":\"divider\"} -->"),
        BlockData::text("<!-- folio-bibliography-start -->"),
        BlockData::bullet_item("--"),
        BlockData::bullet_item("- -"),
        BlockData::code(" rust ", "a"),
        BlockData::code("r\ns", "a"),
        BlockData::code("r`s", "a"),
        BlockData::code("rust", "a\r\nb"),
        BlockData::code("rust", "trailing\n"),
        BlockData::code("rust", "```\ncode"),
        BlockData::latex("a$$b"),
        BlockData::latex("a\r\nb"),
        BlockData::Image {
            alt: "bad]alt".into(),
            path: "pic.png".into(),
            raw_edit: None,
        },
        BlockData::Video {
            caption: "bad\"cap".into(),
            path: "clip.mp4".into(),
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec![" A ".into(), "B".into()],
            rows: vec![vec!["1".into(), "2".into()]],
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec!["A|B".into()],
            rows: vec![],
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec!["A".into(), "B".into()],
            rows: vec![vec!["only_one".into()]],
            raw_edit: None,
        },
        BlockData::script(ScriptElementKind::Action, "<!-- folio:flags todo -->"),
        BlockData::script(ScriptElementKind::Action, "<!-- folio:raw {\"type\":\"divider\"} -->"),
        BlockData::Heading {
            level: 0,
            text: BlockText::from_str_slice("Zero"),
        },
    ]);
    let edge_md = edge_doc.to_markdown();
    let edge_re = DocumentBuffer::from_markdown(&edge_md);
    assert_eq!(canonicalize(&edge_re), canonicalize(&edge_doc));
    assert_eq!(edge_re.to_markdown(), edge_md);

    // 3. Adjacent `<!-- folio:raw ... -->` and `<!-- folio:block ... -->` without blank lines cleanly terminate paragraphs and script blocks.
    let tight = "Para line\n<!-- folio:raw {\"type\":\"divider\"} -->\n<!-- folio:block action -->\n<!-- folio:raw {\"type\":\"divider\"} -->\n<!-- folio:block action -->\nScript line\n<!-- folio:block dialogue -->\nNext line\n<!-- folio:raw {\"type\":\"divider\"} -->\n";
    let tight_doc = DocumentBuffer::from_markdown(tight);
    assert_eq!(tight_doc.block_count(), 7);
    assert_eq!(tight_doc.block(0).data, BlockData::text("Para line"));
    assert_eq!(tight_doc.block(1).data, BlockData::Divider);
    assert_eq!(
        tight_doc.block(2).data,
        BlockData::script(ScriptElementKind::Action, "")
    );
    assert_eq!(tight_doc.block(3).data, BlockData::Divider);
    assert_eq!(
        tight_doc.block(4).data,
        BlockData::script(ScriptElementKind::Action, "Script line")
    );
    assert_eq!(
        tight_doc.block(5).data,
        BlockData::script(ScriptElementKind::Dialogue, "Next line")
    );
    assert_eq!(tight_doc.block(6).data, BlockData::Divider);

    // 4. CRLF blank line between two `---` dividers must not be misread as YAML frontmatter.
    let crlf_dividers = DocumentBuffer::from_markdown("---\r\n\r\n---");
    assert_eq!(crlf_dividers.block_count(), 2);
    assert_eq!(crlf_dividers.block(0).data, BlockData::Divider);
    assert_eq!(crlf_dividers.block(1).data, BlockData::Divider);
}

#[test]
fn fountain_strict_single_step_regressions_cover_directive_dialogue_and_crlf() {
    // Dialogue starting with `#` or `=` must break out of the dialogue turn on export_1 so export_1 == export_2.
    let dir_dlg = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "ELIOT"),
        BlockData::script(ScriptElementKind::Dialogue, "# Not a heading"),
    ]);
    let e1 = export_fountain(&dir_dlg);
    assert_eq!(e1, "@ELIOT\n\n!# Not a heading\n");
    let i1 = import_fountain(&e1);
    assert_eq!(export_fountain(&i1), e1);

    // Single LF and CRLF inside a single-line screenplay block both collapse to a single space.
    let lf_script = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "First\nSecond",
    )]);
    assert_eq!(export_fountain(&lf_script), "First Second\n");
    let crlf_script = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "First\r\nSecond",
    )]);
    let c1 = export_fountain(&crlf_script);
    assert_eq!(c1, "First Second\n");
    assert_eq!(export_fountain(&import_fountain(&c1)), c1);

    // Fountain underline inside Character cues and Transitions must not inject lowercase `<u>` before classification.
    let ul_char = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "_0_>A"),
        BlockData::script(ScriptElementKind::Parenthetical, "(a)"),
        BlockData::script(ScriptElementKind::Transition, "_CUT_ TO:"),
    ]);
    let u1 = export_fountain(&ul_char);
    let u_imp = import_fountain(&u1);
    assert_eq!(
        u_imp.block(0).data,
        BlockData::script(ScriptElementKind::Character, "<u>0</u>>A")
    );
    assert_eq!(
        u_imp.block(2).data,
        BlockData::script(ScriptElementKind::Transition, "<u>CUT</u> TO:")
    );
    assert_eq!(export_fountain(&u_imp), u1);
}
