//! Property-based fixed-point tests for every bidirectional document export/import pair in Folio:
//!
//! 1. Native Folio JSON (`.folio`): `to_folio_json` <-> `from_folio_json`
//! 2. Markdown (`.md`): `to_markdown` <-> `from_markdown`
//! 3. Fountain (`.fountain`): `export_fountain` <-> `import_fountain`
//! 4. Final Draft (`.fdx`): `export_fdx` <-> `import_fdx` (with and without `<ScriptNote>`)
//!
//! For each target, generating arbitrary documents containing all relevant block types and
//! annotations must reach a fixed point on the first round-trip:
//!
//! - `export_1 == export_2` (where `doc_1 = import(export_1)` and `export_2 = export(doc_1)`)
//! - `canonical(doc_1) == canonical(doc_2)` (zero further block, metadata, or annotation loss)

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

fn arb_adversarial_inline_text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.;:?!'\"&<>\\-()_*/]{0,40}",
        prop_oneof![
            Just("Plain prose line.".to_owned()),
            Just("Rain lashes **neon** & *fog* past _glass_.".to_owned()),
            Just("A & B < C > \"D\" 'E'".to_owned()),
            Just("INT. NOT A SCENE - NIGHT".to_owned()),
            Just("CUT TO:".to_owned()),
            Just("FADE OUT.".to_owned()),
            Just("MARA (V.O.)".to_owned()),
            Just("[[Captain Mara|Mara]] checks [[Harbor Diner]].".to_owned()),
            Just("/* maybe boneyard */ and > arrow and = syn and @char".to_owned()),
            Just(">A".to_owned()),
            Just("---".to_owned()),
            Just("   leading and trailing spaces   ".to_owned()),
            Just("".to_owned()),
        ],
    ]
}

fn arb_clean_inline_text() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.;:?!'\"&<>\\-()_*]{0,40}".prop_filter(
            "no raw markdown/fountain structural spoofing at line start",
            |s| !starts_with_markdown_block_sigil(s)
        ),
        prop_oneof![
            Just("Plain prose line.".to_owned()),
            Just("Rain lashes **neon** & *fog* past <u>glass</u>.".to_owned()),
            Just("A & B < C > \"D\" 'E'".to_owned()),
            Just("INT. NOT A SCENE - NIGHT".to_owned()),
            Just("CUT TO:".to_owned()),
            Just("FADE OUT.".to_owned()),
            Just("MARA (V.O.)".to_owned()),
            Just("[[Captain Mara|Mara]] checks [[Harbor Diner]].".to_owned()),
            Just("Text with > arrow and = syn and @char inside.".to_owned()),
            Just("   leading and trailing spaces   ".to_owned()),
            Just("".to_owned()),
        ],
    ]
}

fn starts_with_markdown_block_sigil(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() {
        return false;
    }
    let b = t.as_bytes()[0];
    if matches!(b, b'>' | b'#' | b'-' | b'*' | b'+' | b'`' | b'~' | b'$' | b'_') {
        return true;
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && t[digits..].starts_with(". ") {
        return true;
    }
    t.starts_with("![") || t.starts_with("<!--")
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

fn arb_script_block_data(adversarial: bool) -> impl Strategy<Value = BlockData> {
    let text_strat = if adversarial {
        arb_adversarial_inline_text().boxed()
    } else {
        arb_clean_inline_text().boxed()
    };
    (arb_script_kind(), text_strat, any::<bool>()).prop_map(|(kind, text, dual)| {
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

fn arb_any_block_data(include_bib: bool, adversarial: bool) -> impl Strategy<Value = BlockData> {
    let text_strat = if adversarial {
        arb_adversarial_inline_text().boxed()
    } else {
        arb_clean_inline_text().boxed()
    };
    let core = prop_oneof![
        3 => text_strat.clone().prop_map(BlockData::text),
        2 => (1u8..=6u8, "[A-Za-z0-9 ,.:;\\-_]{1,24}").prop_map(|(l, t)| BlockData::heading(l, t)),
        2 => text_strat.clone().prop_map(BlockData::bullet_item),
        2 => text_strat.clone().prop_map(BlockData::numbered_item),
        2 => text_strat.clone().prop_map(BlockData::quote),
        2 => (arb_callout_kind(), text_strat).prop_map(|(k, t)| BlockData::callout(k, t)),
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
        4 => arb_script_block_data(adversarial),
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
            (arb_any_block_data(true, true), arb_block_annotations()),
            1..12,
        ),
    )
        .prop_map(|(meta, body)| build_doc_from_parts(meta, body))
}

fn arb_markdown_doc(adversarial: bool) -> impl Strategy<Value = DocumentBuffer> {
    (
        prop::option::of(arb_metadata(true)),
        prop::collection::vec(
            (arb_any_block_data(false, adversarial), arb_block_annotations()),
            1..12,
        ),
    )
        .prop_map(|(meta, body)| build_doc_from_parts(meta, body))
}

fn arb_screenplay_or_hybrid_doc(adversarial: bool) -> impl Strategy<Value = DocumentBuffer> {
    let block_strat = prop_oneof![
        6 => arb_script_block_data(adversarial),
        1 => arb_any_block_data(false, adversarial),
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

    /// Markdown (`.md`) export -> import -> export must reach an exact 1-step fixed point
    /// (`export_1 == export_2`) across all Markdown-representable block types, YAML frontmatter,
    /// entities, script blocks, and annotations.
    #[test]
    fn prop_markdown_export_import_fixed_point(doc in arb_markdown_doc(false)) {
        let export_1 = doc.to_markdown();
        let import_1 = DocumentBuffer::from_markdown(&export_1);
        import_1.check_invariants();

        let export_2 = import_1.to_markdown();
        let import_2 = DocumentBuffer::from_markdown(&export_2);
        import_2.check_invariants();

        prop_assert_eq!(
            export_2,
            export_1,
            "Markdown export -> import -> export failed fixed point"
        );
        prop_assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "Markdown second import lost additional information"
        );
    }

    /// Even with adversarial raw Markdown syntax inside plain Text blocks (such as `>A` or `---`),
    /// Markdown export/import must converge cleanly (`export_2 == export_3`) with zero ongoing drift.
    #[test]
    fn prop_markdown_adversarial_syntax_converges(doc in arb_markdown_doc(true)) {
        let export_1 = doc.to_markdown();
        let import_1 = DocumentBuffer::from_markdown(&export_1);
        import_1.check_invariants();

        let export_2 = import_1.to_markdown();
        let import_2 = DocumentBuffer::from_markdown(&export_2);
        import_2.check_invariants();

        let export_3 = import_2.to_markdown();
        let import_3 = DocumentBuffer::from_markdown(&export_3);
        import_3.check_invariants();
        prop_assert_eq!(export_3, export_2, "adversarial Markdown failed to converge");
        prop_assert_eq!(canonicalize(&import_3), canonicalize(&import_2));
    }

    /// Fountain (`.fountain`) export -> import -> export must reach an exact 1-step fixed point
    /// (`export_1 == export_2`) across all screenplay elements, dual dialogue, omitted blocks,
    /// synopses, notes, title pages, and hybrid prose blocks.
    #[test]
    fn prop_fountain_export_import_fixed_point(doc in arb_screenplay_or_hybrid_doc(false)) {
        let export_1 = export_fountain(&doc);
        let import_1 = import_fountain(&export_1);
        import_1.check_invariants();

        let export_2 = export_fountain(&import_1);
        let import_2 = import_fountain(&export_2);
        import_2.check_invariants();

        prop_assert_eq!(
            export_2,
            export_1,
            "Fountain export -> import -> export failed fixed point"
        );
        prop_assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "Fountain second import lost additional information"
        );
    }

    /// Even with adversarial raw Fountain boneyard delimiters (`/* ... */`) inside non-omitted
    /// text, Fountain export/import must converge cleanly (`export_2 == export_3`) with zero drift.
    #[test]
    fn prop_fountain_adversarial_syntax_converges(doc in arb_screenplay_or_hybrid_doc(true)) {
        let export_1 = export_fountain(&doc);
        let import_1 = import_fountain(&export_1);
        import_1.check_invariants();

        let export_2 = export_fountain(&import_1);
        let import_2 = import_fountain(&export_2);
        import_2.check_invariants();

        let export_3 = export_fountain(&import_2);
        let import_3 = import_fountain(&export_3);
        import_3.check_invariants();
        prop_assert_eq!(export_3, export_2, "adversarial Fountain failed to converge");
        prop_assert_eq!(canonicalize(&import_3), canonicalize(&import_2));
    }

    /// Final Draft (`.fdx`) export -> import -> export must reach an exact 1-step fixed point
    /// (`export_1 == export_2`) both with and without `<ScriptNote>` comments across all
    /// screenplay elements, dual dialogue, inline styles, XML special characters, title pages,
    /// and hybrid prose blocks, even with adversarial input strings.
    #[test]
    fn prop_fdx_export_import_fixed_point(
        doc in arb_screenplay_or_hybrid_doc(true),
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
