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
    DocPos, DocumentBuffer, DocumentMetadata, EntityCategory, EntityEntry, ScriptElementKind,
    export_fdx, export_fountain, import_fdx, import_fountain,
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
            Just("   ".to_owned()),
            Just(r"\>A".to_owned()),
            Just(r"\\>A".to_owned()),
            Just(r"1\. Not numbered".to_owned()),
            Just(r"1\\. Not numbered".to_owned()),
            Just(r"\[!NOTE] spoof".to_owned()),
            Just(r"\---".to_owned()),
            Just(r"\<!-- folio:block action -->".to_owned()),
            Just("![alt](pic.png)".to_owned()),
            Just("<video src=\"clip.mp4\" controls></video>".to_owned()),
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
        let cell_strat = prop_oneof![
            "[A-Za-z0-9 _\\-]{0,12}",
            Just("A|B".to_owned()),
            Just(r"A\|B".to_owned()),
            Just(r"path\dir".to_owned()),
            Just("  padded  ".to_owned()),
        ];
        let headers = prop::collection::vec(cell_strat.clone(), cols..=cols);
        let rows = prop::collection::vec(
            prop::collection::vec(cell_strat, cols..=cols),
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
        2 => (0u8..=8u8, arb_inline_text()).prop_map(|(l, t)| BlockData::Heading {
            level: l,
            text: BlockText::from_str_slice(&t),
        }),
        2 => arb_inline_text().prop_map(BlockData::bullet_item),
        2 => arb_inline_text().prop_map(BlockData::numbered_item),
        2 => arb_inline_text().prop_map(BlockData::quote),
        2 => (arb_callout_kind(), arb_inline_text()).prop_map(|(k, t)| BlockData::callout(k, t)),
        1 => (
            prop_oneof![
                Just(String::new()),
                Just("rust".to_owned()),
                Just("python".to_owned()),
                Just(" rust ".to_owned()),
                Just("r`s".to_owned()),
            ],
            prop_oneof![
                "[A-Za-z0-9 _=();\\n]{0,36}",
                Just("let x = 1;\n".to_owned()),
                Just("\n".to_owned()),
                Just("```rust\nlet x = 1;\n```".to_owned()),
                Just("````\nnested\n````".to_owned()),
                Just("a\r\nb".to_owned()),
            ],
        ).prop_map(|(lang, code)| BlockData::code(lang, code)),
        1 => prop_oneof![
            "[a-z0-9 +\\-^_{}=\\\\]{0,28}",
            Just(" x + y ".to_owned()),
            Just("a\n".to_owned()),
            Just("a$$b".to_owned()),
            Just("a\n$$\nb".to_owned()),
            Just("a\r\nb".to_owned()),
        ].prop_map(BlockData::latex),
        1 => Just(BlockData::Divider),
        1 => (
            prop_oneof![
                "[A-Za-z0-9 _\\-]{0,14}",
                Just("bad]alt".to_owned()),
                Just("a](b".to_owned()),
                Just(r"end\".to_owned()),
            ],
            "[a-z0-9_\\-/]{1,18}\\.png",
        ).prop_map(|(alt, path)| BlockData::Image {
            alt,
            path,
            raw_edit: None,
        }),
        1 => (
            prop_oneof![
                "[A-Za-z0-9 _\\-]{0,14}",
                Just("Demo & \"Reel\" <1>".to_owned()),
            ],
            "[a-z0-9_\\-/]{1,18}\\.mp4",
        ).prop_map(|(caption, path)| BlockData::Video {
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

/// Removes unescaped HTML comments (`<!-- ... -->`) outside fenced code blocks, leaving only
/// the text that external Markdown viewers (GitHub, Obsidian, Pandoc, VS Code) render visibly.
fn strip_visible_markdown_comments(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut in_fence: Option<(u8, usize)> = None;
    let mut in_comment = false;

    for (line_idx, line) in md.lines().enumerate() {
        if line_idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim();
        if let Some((ch, len)) = in_fence {
            out.push_str(line);
            let run = trimmed.bytes().take_while(|&b| b == ch).count();
            if run >= len && trimmed[run..].trim().is_empty() {
                in_fence = None;
            }
            continue;
        }
        if !in_comment {
            if let Some(&first @ (b'`' | b'~')) = trimmed.as_bytes().first() {
                let run = trimmed.bytes().take_while(|&b| b == first).count();
                if run >= 3 && (first == b'~' || !trimmed[run..].contains('`')) {
                    in_fence = Some((first, run));
                    out.push_str(line);
                    continue;
                }
            }
            if trimmed.starts_with("<!--") {
                if !trimmed.ends_with("-->") {
                    in_comment = true;
                }
                continue;
            }
            out.push_str(line);
        } else if trimmed == "-->" || trimmed.ends_with("-->") {
            in_comment = false;
        }
    }
    out
}

/// Checks that every non-empty visible block in `doc` still has its visible content present in
/// `export_md` outside unescaped HTML comments, and that zero `folio:raw` or `folio:meta`
/// directives were emitted.
fn assert_markdown_fully_visible(doc: &DocumentBuffer, export_md: &str) {
    assert!(
        !export_md.contains("<!-- folio:raw"),
        "exported Markdown must never emit <!-- folio:raw ... -->:\n{export_md}"
    );
    assert!(
        !export_md.contains("<!-- folio:meta"),
        "exported Markdown must never emit <!-- folio:meta ... -->:\n{export_md}"
    );
    let visible = strip_visible_markdown_comments(export_md);
    for i in 0..doc.block_count() {
        let data = &doc.block(i).data;
        match data {
            BlockData::Text { text } => {
                let cow = text.as_cow();
                let trimmed = cow.trim();
                if !trimmed.is_empty() {
                    let needle = if trimmed.len() > 2 {
                        &trimmed[1..]
                    } else {
                        trimmed
                    };
                    let dot_escaped = trimmed.replacen(". ", r"\. ", 1);
                    assert!(
                        visible.contains(trimmed)
                            || visible.contains(needle)
                            || visible.contains(&dot_escaped),
                        "visible Text block {i} ({trimmed:?}) was hidden in Markdown:\n{export_md}"
                    );
                }
            }
            BlockData::Heading { text, .. }
            | BlockData::BulletItem { text }
            | BlockData::NumberedItem { text }
            | BlockData::Callout { text, .. } => {
                let cow = text.as_cow();
                if !cow.trim().is_empty() {
                    assert!(
                        visible.contains(cow.as_ref()),
                        "block {i} ({cow:?}) was hidden in Markdown:\n{export_md}"
                    );
                }
            }
            BlockData::Quote { text } => {
                let cow = text.as_cow();
                let trimmed = cow.trim();
                if !trimmed.is_empty() {
                    let escaped = trimmed.replacen("[!", r"\[!", 1);
                    assert!(
                        visible.contains(trimmed) || visible.contains(&escaped),
                        "Quote block {i} ({trimmed:?}) was hidden in Markdown:\n{export_md}"
                    );
                }
            }
            BlockData::Script { text, .. } => {
                let cow = text.as_cow();
                let trimmed = cow.trim();
                if !trimmed.is_empty() {
                    let escaped = format!("\\{trimmed}");
                    assert!(
                        visible.contains(trimmed) || visible.contains(&escaped),
                        "Script block {i} ({trimmed:?}) was hidden in Markdown:\n{export_md}"
                    );
                }
            }
            BlockData::Code { code, .. } => {
                let cow = code.as_cow();
                if !cow.trim().is_empty() {
                    assert!(
                        visible.contains(cow.as_ref()),
                        "Code block {i} was hidden in Markdown:\n{export_md}"
                    );
                }
            }
            BlockData::Latex { tex } => {
                let cow = tex.as_cow();
                if !cow.trim().is_empty() {
                    assert!(
                        visible.contains(cow.as_ref()),
                        "Latex block {i} was hidden in Markdown:\n{export_md}"
                    );
                }
            }
            BlockData::Table { headers, rows, .. } => {
                for cell in headers.iter().chain(rows.iter().flat_map(|r| r.iter())) {
                    if !cell.is_empty() {
                        let escaped = cell.replace('\\', r"\\").replace('|', r"\|");
                        assert!(
                            visible.contains(&escaped),
                            "Table cell ({cell:?}) in block {i} was hidden in Markdown:\n{export_md}"
                        );
                    }
                }
            }
            BlockData::Image { alt, path, .. } => {
                let esc_alt = alt.replace('\\', r"\\").replace(']', r"\]");
                assert!(
                    visible.contains(&format!("![{esc_alt}]({path})")),
                    "Image block {i} was hidden in Markdown:\n{export_md}"
                );
            }
            BlockData::Video { path, .. } => {
                assert!(
                    visible.contains("<video ") && visible.contains(path),
                    "Video block {i} was hidden in Markdown:\n{export_md}"
                );
            }
            BlockData::Divider
            | BlockData::DocumentMetadata(_)
            | BlockData::BibliographyEntry { .. } => {}
        }
    }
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
        assert_markdown_fully_visible(&doc, &export_1);
        let import_1 = DocumentBuffer::from_markdown(&export_1);
        import_1.check_invariants();

        let export_2 = import_1.to_markdown();
        assert_markdown_fully_visible(&import_1, &export_2);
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
fn markdown_uses_visible_commonmark_escaping_for_sigils() {
    // 1. Normal portable blocks emit standard Markdown with zero escaping and zero raw comments.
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
    assert_markdown_fully_visible(&clean_doc, &clean_md);
    assert!(
        !clean_md.contains("<!-- folio:block text -->"),
        "normal non-empty document must not emit text block directives:\n{clean_md}"
    );
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&clean_md)),
        canonicalize(&clean_doc)
    );

    // 2. Adversarial visible syntax uses standard CommonMark backslash escaping, `+ ` bullets,
    //    variable-length code fences, GFM `\|` table escapes, and `\[!` quote escapes — never
    //    hiding visible content in `<!-- folio:raw ... -->` or `<!-- folio:meta ... -->`.
    let sigil_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text(">A"),
        BlockData::text(r"\>A"),
        BlockData::text("# Not a heading"),
        BlockData::text("- Not a bullet"),
        BlockData::text("1. Not numbered"),
        BlockData::text(r"1\. Already escaped"),
        BlockData::text("---"),
        BlockData::text("$$"),
        BlockData::text("$$x$$"),
        BlockData::text("```rust"),
        BlockData::text("![alt](a.png)"),
        BlockData::text("<video src=\"clip.mp4\" controls></video>"),
        BlockData::text("<!-- folio:flags todo -->"),
        BlockData::text("<!-- folio:block action -->"),
        BlockData::text("<!-- folio:bibliography:start -->"),
        BlockData::bullet_item("--"),
        BlockData::bullet_item("- -"),
        BlockData::quote("[!NOTE] spoof"),
        BlockData::quote(r"\[!NOTE] literal"),
        BlockData::code("rust", "trailing\n"),
        BlockData::code("md", "```rust\nlet x = 1;\n```"),
        BlockData::latex(" x + y "),
        BlockData::latex("a$$b"),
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
            headers: vec!["A|B".into(), r"path\dir".into()],
            rows: vec![vec![r"x\|y".into(), r"end\".into()]],
            raw_edit: None,
        },
        BlockData::script(ScriptElementKind::Action, "<!-- folio:flags todo -->"),
        BlockData::script(ScriptElementKind::Action, r"\<!-- folio:block action -->"),
    ]);
    let sigil_md = sigil_doc.to_markdown();
    assert_markdown_fully_visible(&sigil_doc, &sigil_md);
    for expected in [
        r"\>A",
        r"\\>A",
        r"\# Not a heading",
        r"\- Not a bullet",
        r"1\. Not numbered",
        r"1\\. Already escaped",
        r"\---",
        r"\$$x$$",
        r"\```rust",
        r"\![alt](a.png)",
        r"\<!-- folio:flags todo -->",
        r"\<!-- folio:bibliography:start -->",
        "+ --",
        "+ - -",
        r"> \[!NOTE] spoof",
        r"> \\[!NOTE] literal",
        "````md\n```rust\nlet x = 1;\n```\n````",
        "![bad\\]alt](pic.png)",
        r"| A\|B | path\\dir |",
        "<!-- folio:block action -->\n\\<!-- folio:flags todo -->",
    ] {
        assert!(
            sigil_md.contains(expected),
            "expected {expected:?} in exported Markdown:\n{sigil_md}"
        );
    }

    let sigil_re = DocumentBuffer::from_markdown(&sigil_md);
    sigil_re.check_invariants();
    assert_eq!(canonicalize(&sigil_re), canonicalize(&sigil_doc));
    assert_eq!(sigil_re.to_markdown(), sigil_md);
}

#[test]
fn markdown_canonicalizes_block_invariants_and_preserves_empty_spacers() {
    // 1. Empty and whitespace-only Text blocks round-trip cleanly without hiding any visible text.
    assert_eq!(DocumentBuffer::from_blocks(vec![BlockData::text("")]).to_markdown(), "");
    let mut ann_empty = AnnotatedBlock::plain(BlockData::text(""));
    ann_empty.annotations.set_flag(BlockFlags::TODO);
    let ann_empty_doc = DocumentBuffer::from_annotated_blocks(vec![ann_empty]);
    let ann_empty_md = ann_empty_doc.to_markdown();
    assert_markdown_fully_visible(&ann_empty_doc, &ann_empty_md);
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&ann_empty_md)),
        canonicalize(&ann_empty_doc)
    );
    let spacer_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Before"),
        BlockData::text(""),
        BlockData::text("   "),
        BlockData::text("After"),
    ]);
    let spacer_md = spacer_doc.to_markdown();
    assert_markdown_fully_visible(&spacer_doc, &spacer_md);
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&spacer_md)),
        canonicalize(&spacer_doc)
    );

    // 2. Non-canonical block inputs are normalized on entry to `DocumentBuffer` so every valid
    //    `DocumentBuffer` satisfies `check_invariants()` and round-trips losslessly in clean Markdown.
    let norm_doc = DocumentBuffer::from_blocks(vec![
        BlockData::Heading {
            level: 0,
            text: BlockText::from_str_slice("Zero\nLine"),
        },
        BlockData::Heading {
            level: 9,
            text: BlockText::from_str_slice("Nine\r\nLine"),
        },
        BlockData::text("Single\r\nLine"),
        BlockData::quote("Quote 1\nQuote 2"),
        BlockData::code(" rust` ", "a\r\nb"),
        BlockData::latex("a\r\n$$\r\nb"),
        BlockData::Table {
            headers: vec![" A ".into(), "B\n2".into()],
            rows: vec![vec!["only_one".into()]],
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec![],
            rows: vec![vec!["extra".into(), "drop".into()]],
            raw_edit: None,
        },
        BlockData::Image {
            alt: "Clip".into(),
            path: "movie.mp4".into(),
            raw_edit: None,
        },
        BlockData::Video {
            caption: "Orphan video".into(),
            path: "   ".into(),
            raw_edit: None,
        },
    ]);
    norm_doc.check_invariants();
    let expected_blocks = [
        BlockData::heading(1, "Zero Line"),
        BlockData::heading(6, "Nine Line"),
        BlockData::text("Single Line"),
        BlockData::quote("Quote 1 Quote 2"),
        BlockData::code("rust", "a\nb"),
        BlockData::latex("a\n\\$\\$\nb"),
        BlockData::Table {
            headers: vec!["A".into(), "B 2".into()],
            rows: vec![vec!["only_one".into(), String::new()]],
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec![String::new()],
            rows: vec![vec!["extra".into()]],
            raw_edit: None,
        },
        BlockData::Video {
            caption: "Clip".into(),
            path: "movie.mp4".into(),
            raw_edit: None,
        },
        BlockData::text("Orphan video"),
    ];
    for (idx, exp) in expected_blocks.iter().enumerate() {
        assert_eq!(&norm_doc.block(idx).data, exp, "canonical block {idx}");
    }

    let norm_md = norm_doc.to_markdown();
    assert_markdown_fully_visible(&norm_doc, &norm_md);
    let norm_re = DocumentBuffer::from_markdown(&norm_md);
    norm_re.check_invariants();
    assert_eq!(canonicalize(&norm_re), canonicalize(&norm_doc));
    assert_eq!(norm_re.to_markdown(), norm_md);

    // 3. CRLF blank line between two `---` dividers must not be misread as YAML frontmatter.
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

    // Unclosed `<U>` before `_A_` must not capture the imported `<u>A</u>` on export_2.
    let nested_u = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "<U>_A_,",
    )]);
    let n1 = export_fountain(&nested_u);
    assert_eq!(n1, ".<U>_A_,\n");
    let n_imp = import_fountain(&n1);
    assert_eq!(export_fountain(&n_imp), n1);
}

#[test]
fn markdown_escape_parser_boundaries_and_directives_stay_exact() {
    // Normal Markdown emits plain syntax (no unnecessary `+ `, extra backticks, or backslashes).
    let plain_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text(". dot"),
        BlockData::text(r"\. Foo"),
        BlockData::text(r"1\foo"),
        BlockData::text("$$open only"),
        BlockData::text("close only$$"),
        BlockData::text("1.5 meters"),
        BlockData::bullet_item("Normal bullet"),
        BlockData::code("rust", "let x = 1;"),
        BlockData::script(ScriptElementKind::Action, "Normal action."),
        BlockData::script(ScriptElementKind::Action, "<!-- folio:bibliography:start -->"),
    ]);
    let plain_md = plain_doc.to_markdown();
    assert_eq!(
        plain_md,
        ". dot\n\n\\. Foo\n\n1\\foo\n\n$$open only\n\nclose only$$\n\n1.5 meters\n\n- Normal bullet\n\n```rust\nlet x = 1;\n```\n\n<!-- folio:block action -->\nNormal action.\n\n<!-- folio:block action -->\n\\<!-- folio:bibliography:start -->"
    );
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&plain_md)),
        canonicalize(&plain_doc)
    );

    // Empty spacer vs annotated empty vs annotated whitespace-only Text.
    let spacer = DocumentBuffer::from_blocks(vec![
        BlockData::text("Before"),
        BlockData::text(""),
        BlockData::text("After"),
    ]);
    assert_eq!(
        spacer.to_markdown(),
        "Before\n\n<!-- folio:block text -->\n\nAfter"
    );
    let mut ann_empty = AnnotatedBlock::plain(BlockData::text(""));
    ann_empty.annotations.set_flag(BlockFlags::TODO);
    let mut ann_ws = AnnotatedBlock::plain(BlockData::text("   "));
    ann_ws.annotations.set_flag(BlockFlags::CRITIQUE);
    let ann_doc = DocumentBuffer::from_annotated_blocks(vec![ann_empty, ann_ws]);
    let ann_md = ann_doc.to_markdown();
    assert_eq!(
        ann_md,
        "<!-- folio:flags todo -->\n\n<!-- folio:flags critique -->\n<!-- folio:block text -->\n   "
    );
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&ann_md)),
        canonicalize(&ann_doc)
    );

    // Multi-line blockquote unescaping, paragraph boundaries before directives and tables, and
    // adjacent/multi-line script directives.
    let raw_md = "> \\[!NOTE] line 1\n> line 2\n\nPara before script\n<!-- folio:block action -->\n<!-- folio:block dialogue -->\nFirst line\nSecond line\n<!-- folio:block shot -->\nClose\n\nPara before table\n| a\\|| b\\\\ | c\\é |\n| --- | --- | --- |\n| x\\| | y\\ | z\\|\n\nPara no pipe\nno pipe line\n| --- |\n\nPara eof\nlast | line";
    let parsed = DocumentBuffer::from_markdown(raw_md);
    assert_eq!(parsed.block(0).data, BlockData::quote("[!NOTE] line 1 line 2"));
    assert_eq!(parsed.block(1).data, BlockData::text("Para before script"));
    assert_eq!(
        parsed.block(2).data,
        BlockData::script(ScriptElementKind::Action, "")
    );
    assert_eq!(
        parsed.block(3).data,
        BlockData::script(ScriptElementKind::Dialogue, "First line Second line")
    );
    assert_eq!(
        parsed.block(4).data,
        BlockData::script(ScriptElementKind::Shot, "Close")
    );
    assert_eq!(parsed.block(5).data, BlockData::text("Para before table"));
    assert_eq!(
        parsed.block(6).data,
        BlockData::Table {
            headers: vec!["a|".into(), r"b\".into(), r"c\é".into()],
            rows: vec![vec!["x|".into(), r"y\".into(), "z|".into()]],
            raw_edit: None,
        }
    );
    assert_eq!(
        parsed.block(7).data,
        BlockData::text("Para no pipe no pipe line | --- |")
    );
    assert_eq!(parsed.block(8).data, BlockData::text("Para eof last | line"));

    // Image escape boundaries: unescaped `]` without `(`, escaped `](`, UTF-8 after `\`, trailing `\`.
    let img_cases = DocumentBuffer::from_markdown(
        "![a\\](b](pic.png)\n\n![a\\é](pic.png)\n\n![has]bracket](pic.png)\n\n![unclosed\\",
    );
    assert_eq!(
        img_cases.block(0).data,
        BlockData::Image {
            alt: "a](b".into(),
            path: "pic.png".into(),
            raw_edit: None,
        }
    );
    assert_eq!(
        img_cases.block(1).data,
        BlockData::Image {
            alt: r"a\é".into(),
            path: "pic.png".into(),
            raw_edit: None,
        }
    );
    assert_eq!(
        img_cases.block(2).data,
        BlockData::Image {
            alt: "has]bracket".into(),
            path: "pic.png".into(),
            raw_edit: None,
        }
    );
    assert_eq!(img_cases.block(3).data, BlockData::text("![unclosed\\"));
}

#[test]
fn image_video_latex_live_edits_and_block_invariants_hold() {
    // Image editable projections escape `]` and preserve exact byte length.
    let img = BlockData::Image {
        alt: "bad]alt".into(),
        path: "pic.png".into(),
        raw_edit: None,
    };
    let expected_raw = r"![bad\]alt](pic.png)";
    assert_eq!(img.editable_text(), expected_raw);
    assert_eq!(img.editable_block_text().to_string(), expected_raw);
    assert_eq!(img.editable_rope().to_string(), expected_raw);
    assert_eq!(img.editable_len(), expected_raw.len());

    // Live edits on Image and Video reject invalid video-path / empty-src mid-edit and commit cleanly.
    let mut doc = DocumentBuffer::from_blocks(vec![
        img,
        BlockData::Video {
            caption: "Intro".into(),
            path: "clip.mp4".into(),
            raw_edit: None,
        },
        BlockData::latex("ab\n"),
    ]);
    let img_len = doc.block_text_len(0);
    doc.replace_range(DocPos::ZERO..DocPos::new(0, img_len), "![ok](next.png)", DocPos::ZERO);
    assert_eq!(
        doc.block(0).data.editable_text(),
        "![ok](next.png)"
    );
    doc.commit_transient_edit(0);
    assert_eq!(
        doc.block(0).data,
        BlockData::Image {
            alt: "ok".into(),
            path: "next.png".into(),
            raw_edit: None,
        }
    );
    let ok_len = doc.block_text_len(0);
    doc.replace_range(DocPos::ZERO..DocPos::new(0, ok_len), "![clip](bad.mp4)", DocPos::ZERO);
    doc.check_invariants();
    // Mid-edit, Image keeps its last non-video path until commit promotes it.
    assert!(matches!(doc.block(0).data, BlockData::Image { ref path, .. } if path == "next.png"));
    doc.commit_transient_edit(0);
    assert_eq!(
        doc.block(0).data,
        BlockData::Video {
            caption: "clip".into(),
            path: "bad.mp4".into(),
            raw_edit: None,
        }
    );

    let vid_len = doc.block_text_len(1);
    doc.replace_range(
        DocPos::new(1, 0)..DocPos::new(1, vid_len),
        "<video src=\"updated.mp4\" title=\"Next\" controls></video>",
        DocPos::new(1, 0),
    );
    doc.commit_transient_edit(1);
    assert_eq!(
        doc.block(1).data,
        BlockData::Video {
            caption: "Next".into(),
            path: "updated.mp4".into(),
            raw_edit: None,
        }
    );
    let vid_len2 = doc.block_text_len(1);
    doc.replace_range(
        DocPos::new(1, 0)..DocPos::new(1, vid_len2),
        "<video src=\"\" controls></video>",
        DocPos::new(1, 0),
    );
    doc.check_invariants();
    assert!(matches!(doc.block(1).data, BlockData::Video { ref path, .. } if path == "updated.mp4"));

    // Inserting bare `$$` line into Latex canonicalizes immediately and keeps cursor on that line.
    let out = doc.replace_range(DocPos::new(2, 3)..DocPos::new(2, 3), "$$", DocPos::new(2, 3));
    doc.check_invariants();
    assert_eq!(doc.block(2).data, BlockData::latex("ab\n\\$\\$"));
    assert_eq!(out.new_cursor, DocPos::new(2, 5));

    // BlockData::check_invariants panics on non-canonical payloads.
    assert!(std::panic::catch_unwind(|| {
        BlockData::Heading {
            level: 0,
            text: BlockText::from_str_slice("Bad"),
        }
        .check_invariants();
    })
    .is_err());
    assert!(std::panic::catch_unwind(|| {
        BlockData::text("line1\nline2").check_invariants();
    })
    .is_err());
}
