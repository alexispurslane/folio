//! Property-based round-trip tests for Folio's native Markdown codec and screenplay exporters:
//!
//! 1. Canonical Markdown bijection (`D_canon <-> M_canon`):
//!    - Left inverse: `from_markdown(to_markdown(doc)) == doc` across all 15 block types,
//!      YAML frontmatter, entities, screenplay elements, bibliography entries, flags, and comments.
//!    - Independent right inverse: `to_markdown(from_markdown(md)) == md` on independently
//!      generated canonical Markdown strings.
//! 2. External Markdown semantic preservation:
//!    - Reading arbitrary non-canonical Markdown (`*`/`+` bullets, `***`/`___` dividers, `~~~`
//!      fences, arbitrary list numbers, lowercase callouts, wrapped paragraphs, extra blank lines,
//!      aligned tables, `![clip](a.mp4)` video links) preserves every semantic block and reaches
//!      a 1-step canonical fixed point.
//! 3. Markdown visibility partition:
//!    - Every visible block's text appears in exported Markdown as non-comment, non-alt-text
//!      rendered text (never inside HTML comments or alt-text), and every non-visible annotation
//!      (TODO, Critique, Synopsis, Omitted, Alt comments and authors) appears only inside HTML
//!      comments (never in visible text or alt-text).
//! 4. Fountain (`.fountain`): strict 1-step fixed point (`export_2 == export_1` and `import_2 == import_1`).
//! 5. Final Draft (`.fdx`): strict 1-step fixed point (`export_2 == export_1` and `import_2 == import_1`)
//!    both with and without `<ScriptNote>` comments.

use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, BlockText, CalloutKind,
    DocPos, DocumentBuffer, DocumentMetadata, EntityCategory, EntityEntry, ScriptElementKind,
    export_fdx, export_fountain, import_fdx, import_fountain, parse_markdown_to_annotated_blocks,
    parse_markdown_to_annotated_blocks_sequential,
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

fn arb_unicode_fragment() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.;:?!'\"&<>\\-()_*/]{0,40}",
        prop::collection::vec(
            prop::char::any().prop_filter("non-nul", |&c| c != '\0'),
            0..24,
        )
        .prop_map(|cs| cs.into_iter().collect()),
        prop_oneof![
            Just("東京の雨・日本語テスト 🦀✨".to_owned()),
            Just("مرحبا بالعالم — שלום עולם".to_owned()),
            Just("Cafe\u{0301} \u{00A0} # not heading".to_owned()),
            Just("“Smart quotes” & ‘apostrophes’ 👩‍🚀".to_owned()),
        ],
    ]
}

fn arb_inline_text() -> BoxedStrategy<String> {
    prop_oneof![
        3 => arb_unicode_fragment(),
        2 => prop_oneof![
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
            Just("First\r\nSecond\rThird".to_owned()),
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
            Just("<!-- folio:flags todo -->".to_owned()),
            Just("<!-- external html comment -->".to_owned()),
            Just("<!-- unclosed comment".to_owned()),
            Just("   leading and trailing spaces   ".to_owned()),
            Just("   ".to_owned()),
            Just(r"\>A".to_owned()),
            Just(r"\\>A".to_owned()),
            Just(r"1\. Not numbered".to_owned()),
            Just(r"1\\. Not numbered".to_owned()),
            Just(r"\[!NOTE] spoof".to_owned()),
            Just(r"\---".to_owned()),
            Just(r"\<!-- folio:block action -->".to_owned()),
            Just(r"\<!-- external html comment -->".to_owned()),
            Just("![alt](pic.png)".to_owned()),
            Just("<video src=\"clip.mp4\" controls></video>".to_owned()),
            Just("".to_owned()),
        ],
    ]
    .boxed()
}

fn arb_single_line_scalar() -> impl Strategy<Value = String> {
    prop_oneof![
        "[A-Za-z0-9 ,.:;\\-_'\"&<>/?@#]{0,24}",
        prop_oneof![
            Just(String::new()),
            Just("ON".to_owned()),
            Just("true".to_owned()),
            Just("null".to_owned()),
            Just("~".to_owned()),
            Just("Note: \"quoted\" & #hash".to_owned()),
            Just("東京: タイトル 🦀".to_owned()),
        ],
    ]
}

fn arb_extra_yaml_entries() -> impl Strategy<Value = Vec<String>> {
    prop::collection::vec(
        prop_oneof![
            Just("layout: post".to_owned()),
            Just("published: true".to_owned()),
            Just("tags:\n  - rust\n  - typography".to_owned()),
            Just("custom_map:\n  nested: true\n  label: \"a: b\"".to_owned()),
            Just("long_note: |-\n  line one\n  ---\n  line two".to_owned()),
        ],
        0..3,
    )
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

fn arb_metadata(include_scholarly: bool) -> BoxedStrategy<DocumentMetadata> {
    let multiline_meta = prop_oneof![
        Just(String::new()),
        Just("First abstract line.\nSecond abstract line.".to_owned()),
        Just("Para one.\n\nPara two.".to_owned()),
        Just("Before rule\n---\nAfter rule".to_owned()),
        Just("Before dots\n...\nAfter dots".to_owned()),
        Just("  indented start\nsecond line".to_owned()),
        "[A-Za-z0-9 ,.]{0,28}",
    ];
    let base = (
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        if include_scholarly {
            multiline_meta.clone().boxed()
        } else {
            arb_single_line_scalar().boxed()
        },
    );
    let extra = (
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        arb_single_line_scalar(),
        multiline_meta,
        prop::collection::vec(arb_entity_entry(), 0..3),
        arb_extra_yaml_entries(),
    );
    (base, extra).prop_map(
        move |(
            (title, credit, author, draft, date, contact),
            (
                subtitle,
                affiliation,
                email,
                orcid,
                website,
                keywords,
                abstract_text,
                entities,
                extra_yaml,
            ),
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
                    extra_yaml,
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
    .boxed()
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

fn arb_block_annotations() -> BoxedStrategy<BlockAnnotations> {
    let flags_strat = prop::collection::vec(arb_flag_bit(), 0..3).prop_map(|fs| {
        fs.into_iter()
            .fold(BlockFlags::from_bits(0), |acc, f| acc.with(f))
    });

    let comment_strat = (
        arb_flag_bit(),
        prop::option::of(prop_oneof![
            "[A-Za-z]{2,10}",
            Just("Dr: A --> B".to_owned()),
            Just("Éditeur 桜".to_owned()),
        ]),
        prop_oneof![
            "[A-Za-z0-9 ,.:;\\-_'&<>]{1,30}",
            Just("First para.\n\nSecond para.".to_owned()),
            Just("Keep a --> b and --\\> safe.".to_owned()),
            Just("Windows\r\nline\rbreaks".to_owned()),
            Just("  padded single line  ".to_owned()),
            Just("日本語コメント 🦀\n\nSecond line.".to_owned()),
            Just(String::new()),
        ],
    )
        .prop_map(|(flag, author, text)| {
            BlockComment::with_author(flag, author.as_deref(), text)
        });

    (flags_strat, prop::collection::vec(comment_strat, 0..3))
        .prop_map(|(flags, comments)| BlockAnnotations::from_parts(flags, comments))
        .boxed()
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
        1 => prop_oneof![
            Just(String::new()),
            "[a-z0-9_\\-/]{1,18}\\.md",
            Just("chapters/part 1 - intro.md".to_owned()),
        ]
        .prop_map(BlockData::transclusion),
        1 => arb_table_block(),
        4 => arb_script_block_data(),
    ];
    if include_bib {
        prop_oneof![
            12 => core,
            1 => (
                prop_oneof![Just(String::new()), "[a-z0-9_\\-]{2,12}"],
                arb_inline_text(),
            )
                .prop_map(|(k, t)| BlockData::bibliography_entry(k, t)),
        ]
        .boxed()
    } else {
        core.boxed()
    }
}

fn build_doc_from_parts(
    meta: Option<(DocumentMetadata, BlockAnnotations)>,
    body: Vec<(BlockData, BlockAnnotations)>,
) -> DocumentBuffer {
    let mut blocks: Vec<AnnotatedBlock> = Vec::with_capacity(body.len() + usize::from(meta.is_some()));
    if let Some((m, ann)) = meta {
        blocks.push(AnnotatedBlock::annotated(
            BlockData::document_metadata(m),
            ann,
        ));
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

fn arb_markdown_doc() -> impl Strategy<Value = DocumentBuffer> {
    (
        prop::option::of((arb_metadata(true), arb_block_annotations())),
        prop::collection::vec(
            (arb_any_block_data(true), arb_block_annotations()),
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
        prop::option::of(arb_metadata(false).prop_map(|m| (m, BlockAnnotations::default()))),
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
        if in_comment {
            if trimmed == "-->" || trimmed.ends_with("-->") {
                in_comment = false;
            }
            continue;
        }
        if let Some(&first @ (b'`' | b'~')) = trimmed.as_bytes().first() {
            let run = trimmed.bytes().take_while(|&b| b == first).count();
            if run >= 3 && (first == b'~' || !trimmed[run..].contains('`')) {
                in_fence = Some((first, run));
                out.push_str(line);
                continue;
            }
        }
        if trimmed.starts_with("<!--") {
            if let Some(close_idx) = trimmed.find("-->") {
                out.push_str(trimmed[close_idx + 3..].trim());
            } else {
                in_comment = true;
            }
            continue;
        }
        out.push_str(line);
    }
    out
}

fn tail_after_first_char(s: &str) -> &str {
    let Some(ch) = s.chars().next() else {
        return s;
    };
    let rest = &s[ch.len_utf8()..];
    if rest.is_empty() { s } else { rest }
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
                let standalone_external_comment = trimmed.starts_with("<!--")
                    && trimmed.ends_with("-->")
                    && !trimmed.starts_with("<!-- folio:");
                if !trimmed.is_empty() && !standalone_external_comment {
                    let needle = tail_after_first_char(trimmed);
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
            BlockData::Script { text, .. } | BlockData::BibliographyEntry { text, .. } => {
                let cow = text.as_cow();
                let trimmed = cow.trim();
                if !trimmed.is_empty() {
                    let escaped = format!("\\{trimmed}");
                    assert!(
                        visible.contains(trimmed) || visible.contains(&escaped),
                        "block {i} ({trimmed:?}) was hidden in Markdown:\n{export_md}"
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
            BlockData::Transclusion { target } => {
                let needle = format!("![[{target}]]");
                assert!(
                    visible.contains(&needle),
                    "Transclusion block {i} ({needle:?}) was hidden in Markdown:\n{export_md}"
                );
            }
            BlockData::Divider | BlockData::DocumentMetadata(_) => {}
        }
    }
}

/// Independent syntactic partition of exported Markdown into four disjoint channels following
/// CommonMark rendering rules (without invoking Folio's Markdown parser).
struct MarkdownChannels {
    frontmatter: String,
    html_comments: String,
    media_alt_and_attrs: String,
    visible_body: String,
}

fn is_unescaped_image_line(trimmed: &str) -> bool {
    trimmed.starts_with("![") && trimmed.ends_with(')') && trimmed.contains("](")
}

fn is_unescaped_video_line(trimmed: &str) -> bool {
    trimmed.len() >= 7
        && trimmed[..6].eq_ignore_ascii_case("<video")
        && trimmed.ends_with('>')
}

fn partition_markdown_channels(md: &str) -> MarkdownChannels {
    let mut ch = MarkdownChannels {
        frontmatter: String::new(),
        html_comments: String::new(),
        media_alt_and_attrs: String::new(),
        visible_body: String::new(),
    };
    let lines: Vec<&str> = md.lines().collect();
    let mut i = 0usize;

    // Leading YAML frontmatter (`---\n...\n---`) when line 1 is not blank.
    if lines.first().is_some_and(|l| l.trim_end() == "---")
        && lines.get(1).is_some_and(|l| !l.trim().is_empty())
        && let Some(rel_close) = lines[1..]
            .iter()
            .position(|l| matches!(l.trim_end(), "---" | "..."))
    {
        let close_idx = 1 + rel_close;
        for line in &lines[..=close_idx] {
            ch.frontmatter.push_str(line);
            ch.frontmatter.push('\n');
        }
        i = close_idx + 1;
    }

    let mut in_fence: Option<(u8, usize)> = None;
    let mut in_comment = false;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        i += 1;

        if let Some((fc, flen)) = in_fence {
            ch.visible_body.push_str(line);
            ch.visible_body.push('\n');
            let run = trimmed.bytes().take_while(|&b| b == fc).count();
            if run >= flen && trimmed[run..].trim().is_empty() {
                in_fence = None;
            }
            continue;
        }
        if in_comment {
            ch.html_comments.push_str(line);
            ch.html_comments.push('\n');
            if trimmed == "-->" || trimmed.ends_with("-->") {
                in_comment = false;
            }
            continue;
        }
        if let Some(&first @ (b'`' | b'~')) = trimmed.as_bytes().first() {
            let run = trimmed.bytes().take_while(|&b| b == first).count();
            if run >= 3 && (first == b'~' || !trimmed[run..].contains('`')) {
                in_fence = Some((first, run));
                ch.visible_body.push_str(line);
                ch.visible_body.push('\n');
                continue;
            }
        }
        if trimmed.starts_with("<!--") {
            if let Some(close_idx) = trimmed.find("-->") {
                ch.html_comments.push_str(&trimmed[..close_idx + 3]);
                ch.html_comments.push('\n');
                let after = trimmed[close_idx + 3..].trim();
                if !after.is_empty() {
                    ch.visible_body.push_str(after);
                    ch.visible_body.push('\n');
                }
            } else {
                ch.html_comments.push_str(line);
                ch.html_comments.push('\n');
                in_comment = true;
            }
            continue;
        }
        if is_unescaped_image_line(trimmed) || is_unescaped_video_line(trimmed) {
            ch.media_alt_and_attrs.push_str(line);
            ch.media_alt_and_attrs.push('\n');
            continue;
        }
        ch.visible_body.push_str(line);
        ch.visible_body.push('\n');
    }

    ch
}

#[derive(Debug, Clone)]
enum CanonMdItem {
    PlainText(String),
    EscapedSigilText(String),
    Heading(u8, String),
    Bullet(String),
    DashBullet(String),
    Numbered(String),
    Quote(String),
    Callout(CalloutKind, String),
    Code(String, String),
    Latex(String),
    Table(Vec<String>, Vec<Vec<String>>),
    Image(String, String),
    Video(String, String),
    Divider,
    Script(ScriptElementKind, bool, String),
    Bib(String, String),
    EmptySpacer,
}

fn arb_canon_md_item() -> impl Strategy<Value = CanonMdItem> {
    let safe_word = "[A-Za-z][A-Za-z0-9 ,.:]{0,18}";
    prop_oneof![
        2 => safe_word.prop_map(CanonMdItem::PlainText),
        2 => prop_oneof![
            Just(r"\>Quoted text".to_owned()),
            Just(r"\\>Escaped quote".to_owned()),
            Just(r"\# Not a heading".to_owned()),
            Just(r"\- Not a bullet".to_owned()),
            Just(r"1\. Not numbered".to_owned()),
            Just(r"1\\. Already escaped".to_owned()),
            Just(r"\---".to_owned()),
            Just(r"\$$x+1$$".to_owned()),
            Just(r"\```rust".to_owned()),
            Just(r"\![alt](a.png)".to_owned()),
            Just(r"\<!-- folio:block action -->".to_owned()),
        ]
        .prop_map(CanonMdItem::EscapedSigilText),
        1 => (1u8..=6u8, safe_word).prop_map(|(l, t)| CanonMdItem::Heading(l, t)),
        1 => safe_word.prop_map(CanonMdItem::Bullet),
        1 => prop_oneof![Just("--".to_owned()), Just("---".to_owned()), Just("- -".to_owned())]
            .prop_map(CanonMdItem::DashBullet),
        2 => safe_word.prop_map(CanonMdItem::Numbered),
        1 => prop_oneof![safe_word, Just(r"\[!NOTE] literal".to_owned())]
            .prop_map(CanonMdItem::Quote),
        1 => (arb_callout_kind(), prop_oneof![Just(String::new()), safe_word])
            .prop_map(|(k, t)| CanonMdItem::Callout(k, t)),
        1 => (
            prop_oneof![Just(String::new()), Just("rust".to_owned())],
            prop_oneof![
                Just(String::new()),
                Just("let x = 1;".to_owned()),
                Just("let x = 1;\n".to_owned()),
                Just("```md\nhello\n```".to_owned()),
            ],
        )
            .prop_map(|(l, c)| CanonMdItem::Code(l, c)),
        1 => prop_oneof![
            Just(String::new()),
            Just("E = mc^2".to_owned()),
            Just("a\nb".to_owned()),
            Just(" x + y ".to_owned()),
        ]
        .prop_map(CanonMdItem::Latex),
        1 => Just(CanonMdItem::Table(
            vec!["Col A".into(), r"Col\|B".into()],
            vec![vec!["1".into(), r"path\\dir".into()]],
        )),
        1 => prop_oneof![
            Just(("Photo".to_owned(), "fig.png".to_owned())),
            Just((r"bad\]alt".to_owned(), "fig.png".to_owned())),
        ]
        .prop_map(|(a, p)| CanonMdItem::Image(a, p)),
        1 => Just(CanonMdItem::Video("Demo".into(), "clip.mp4".into())),
        1 => Just(CanonMdItem::Divider),
        2 => (
            arb_script_kind(),
            any::<bool>(),
            prop_oneof![
                Just(String::new()),
                safe_word,
                Just(r"\<!-- folio:flags todo -->".to_owned()),
            ],
        )
            .prop_map(|(k, d, t)| CanonMdItem::Script(k, d && k == ScriptElementKind::Character, t)),
        1 => (
            prop_oneof![Just(String::new()), "[a-z0-9_]{3,10}"],
            prop_oneof![
                Just(String::new()),
                safe_word,
                Just(r"\<!-- folio:block action -->".to_owned()),
            ],
        )
            .prop_map(|(k, t)| CanonMdItem::Bib(k, t)),
        1 => Just(CanonMdItem::EmptySpacer),
    ]
}

fn render_canonical_item(item: &CanonMdItem, ord: usize, out: &mut String) {
    match item {
        CanonMdItem::PlainText(s) | CanonMdItem::EscapedSigilText(s) => out.push_str(s),
        CanonMdItem::Heading(lvl, s) => {
            for _ in 0..*lvl {
                out.push('#');
            }
            out.push(' ');
            out.push_str(s);
        }
        CanonMdItem::Bullet(s) => {
            out.push_str("- ");
            out.push_str(s);
        }
        CanonMdItem::DashBullet(s) => {
            out.push_str("+ ");
            out.push_str(s);
        }
        CanonMdItem::Numbered(s) => {
            out.push_str(&format!("{ord}. {s}"));
        }
        CanonMdItem::Quote(s) => {
            out.push_str("> ");
            out.push_str(s);
        }
        CanonMdItem::Callout(k, s) => {
            out.push_str(&format!("> [!{}]", k.gfm_tag()));
            if !s.is_empty() {
                out.push_str("\n> ");
                out.push_str(s);
            }
        }
        CanonMdItem::Code(lang, code) => {
            let fence = if code.contains("```") { "````" } else { "```" };
            out.push_str(fence);
            out.push_str(lang);
            out.push('\n');
            if !code.is_empty() {
                out.push_str(code);
                out.push('\n');
            }
            out.push_str(fence);
        }
        CanonMdItem::Latex(tex) => {
            if tex.is_empty() {
                out.push_str("$$\n$$");
            } else if tex.contains('\n') || tex.trim() != tex {
                out.push_str("$$\n");
                out.push_str(tex);
                out.push_str("\n$$");
            } else {
                out.push_str("$$");
                out.push_str(tex);
                out.push_str("$$");
            }
        }
        CanonMdItem::Table(headers, rows) => {
            out.push_str(&format!("| {} |\n| --- | --- |", headers.join(" | ")));
            for r in rows {
                out.push_str(&format!("\n| {} |", r.join(" | ")));
            }
        }
        CanonMdItem::Image(alt, path) => out.push_str(&format!("![{alt}]({path})")),
        CanonMdItem::Video(cap, path) => {
            out.push_str(&format!("<video src=\"{path}\" title=\"{cap}\" controls></video>"));
        }
        CanonMdItem::Divider => out.push_str("---"),
        CanonMdItem::Script(k, dual, text) => {
            out.push_str("<!-- folio:block ");
            out.push_str(k.as_str());
            if *dual {
                out.push_str(" dual");
            }
            out.push_str(" -->");
            if !text.is_empty() {
                out.push('\n');
                out.push_str(text);
            }
        }
        CanonMdItem::Bib(key, text) => {
            if key.is_empty() {
                out.push_str("<!-- folio:block bib -->");
            } else {
                out.push_str(&format!("<!-- folio:block bib {key} -->"));
            }
            if !text.is_empty() {
                out.push('\n');
                out.push_str(text);
            }
        }
        CanonMdItem::EmptySpacer => out.push_str("<!-- folio:block text -->"),
    }
}

fn format_canon_yaml_scalar(raw: &str) -> String {
    let trimmed = raw.trim();
    let reserved = matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
    );
    if reserved || trimmed.contains(": ") || trimmed.ends_with(':') {
        format!("\"{trimmed}\"")
    } else {
        trimmed.to_owned()
    }
}

/// Independently generates canonical Markdown strings (`M_canon`) without invoking `to_markdown()`
/// so the right-inverse law `to_markdown(from_markdown(m)) == m` is verified non-tautologically.
fn arb_canonical_markdown() -> impl Strategy<Value = String> {
    let yaml_title = prop_oneof![
        "[A-Za-z][A-Za-z0-9 ]{1,16}",
        Just("ON".to_owned()),
        Just("true".to_owned()),
        Just("Note: Draft".to_owned()),
    ];
    (
        prop::option::of((yaml_title, "[A-Za-z][A-Za-z0-9 ]{1,14}")),
        prop::collection::vec(
            (
                arb_canon_md_item(),
                prop::option::of(prop_oneof![
                    Just("todo".to_owned()),
                    Just("critique".to_owned()),
                    Just("todo,critique".to_owned()),
                ]),
                prop::option::of("[A-Za-z][A-Za-z0-9 ]{2,18}"),
            ),
            1..10,
        ),
    )
        .prop_map(|(fm, items)| {
            let mut out = String::new();
            let mut emitted = 0usize;
            if let Some((title, author)) = fm {
                out.push_str(&format!(
                    "---\ntitle: {}\nauthor: {}\n---",
                    format_canon_yaml_scalar(&title),
                    format_canon_yaml_scalar(&author),
                ));
                emitted += 1;
            }
            let total_blocks = items.len() + usize::from(emitted > 0);
            let mut ord = 0usize;
            for (item, flag_tok, comment_text) in items {
                if matches!(item, CanonMdItem::Numbered(_)) {
                    ord += 1;
                } else {
                    ord = 0;
                }
                if emitted > 0 {
                    out.push_str("\n\n");
                }
                emitted += 1;
                let has_ann = flag_tok.is_some() || comment_text.is_some();
                if let Some(ref f) = flag_tok {
                    out.push_str(&format!("<!-- folio:flags {f} -->"));
                    if comment_text.is_some() || !matches!(item, CanonMdItem::EmptySpacer) {
                        out.push('\n');
                    }
                }
                if let Some(ref c) = comment_text {
                    let c_trim = c.trim();
                    let tag = flag_tok
                        .as_deref()
                        .and_then(|s| s.split(',').next())
                        .unwrap_or("todo");
                    if flag_tok.is_none() {
                        out.push_str(&format!("<!-- folio:flags {tag} -->\n"));
                    }
                    out.push_str(&format!("<!-- folio:comment {tag}: {c_trim} -->"));
                    if !matches!(item, CanonMdItem::EmptySpacer) {
                        out.push('\n');
                    }
                }
                if matches!(item, CanonMdItem::EmptySpacer) {
                    if total_blocks == 1 && !has_ann {
                        // Sole unannotated empty document is "".
                    } else if !has_ann {
                        render_canonical_item(&item, ord, &mut out);
                    }
                } else {
                    render_canonical_item(&item, ord, &mut out);
                }
            }
            out
        })
}

/// Generates realistic non-canonical external Markdown (`M_all`) alongside its exact expected
/// semantic `Vec<BlockData>` so we verify that surface-syntax normalization loses zero content.
fn arb_external_markdown_chunk() -> impl Strategy<Value = (String, BlockData)> {
    let word = "[A-Za-z][A-Za-z0-9 ,.]{1,18}";
    prop_oneof![
        (word, word).prop_map(|(a, b)| {
            (format!("{a}\n{b}"), BlockData::text(format!("{a} {b}")))
        }),
        (prop_oneof![Just("* "), Just("+ "), Just("- ")], word)
            .prop_map(|(marker, body)| (format!("{marker}{body}"), BlockData::bullet_item(body))),
        (2usize..99, word)
            .prop_map(|(n, body)| (format!("{n}. {body}"), BlockData::numbered_item(body))),
        prop_oneof![Just("***"), Just("___"), Just("- - -"), Just("---")]
            .prop_map(|rule| (rule.to_owned(), BlockData::Divider)),
        (1u8..=6u8, word).prop_map(|(lvl, body)| {
            let hashes = "#".repeat(usize::from(lvl));
            (format!("{hashes} {body}"), BlockData::heading(lvl, body))
        }),
        (word, word).prop_map(|(a, b)| (format!("> {a}\n> {b}"), BlockData::quote(format!("{a} {b}")))),
        (arb_callout_kind(), word, word).prop_map(|(k, a, b)| {
            let low = k.gfm_tag().to_ascii_lowercase();
            (
                format!("> [!{low}]\n> {a}\n> {b}"),
                BlockData::callout(k, format!("{a} {b}")),
            )
        }),
        (
            prop_oneof![Just("~~~"), Just("````")],
            prop_oneof![Just("python"), Just("rust"), Just("")],
            word,
        )
            .prop_map(|(fence, lang, body)| {
                (
                    format!("{fence}{lang}\n{body}\n{fence}"),
                    BlockData::code(lang, body),
                )
            }),
        (word, word).prop_map(|(a, b)| {
            let at = a.trim().to_owned();
            let bt = b.trim().to_owned();
            (
                format!("|{at}|{bt}|\n|:---|---:|\n|1|2|"),
                BlockData::Table {
                    headers: vec![at, bt],
                    rows: vec![vec!["1".into(), "2".into()]],
                    raw_edit: None,
                },
            )
        }),
        word.prop_map(|cap| {
            (
                format!("![{cap}](clip.mp4)"),
                BlockData::Video {
                    caption: cap,
                    path: "clip.mp4".into(),
                    raw_edit: None,
                },
            )
        }),
        word.prop_map(|cap| {
            (
                format!("<video src='loop.webm' alt='{cap}' />"),
                BlockData::Video {
                    caption: cap,
                    path: "loop.webm".into(),
                    raw_edit: None,
                },
            )
        }),
        word.prop_map(|tex| {
            let trimmed = tex.trim().to_owned();
            (format!("$$ {trimmed} $$"), BlockData::latex(trimmed))
        }),
        word.prop_map(|note| {
            let comment = format!("<!-- {note} -->");
            (comment.clone(), BlockData::text(comment))
        }),
    ]
}

fn arb_external_markdown() -> impl Strategy<Value = (String, Vec<BlockData>)> {
    (
        prop::option::of((
            "[A-Za-z]{3,12}",
            "[A-Za-z]{3,10}",
            "[A-Za-z]{3,10}",
            arb_extra_yaml_entries(),
        )),
        prop::collection::vec(
            (
                arb_external_markdown_chunk(),
                prop_oneof![Just("\n\n"), Just("\n\n\n"), Just("\r\n\r\n")],
            ),
            1..9,
        ),
    )
        .prop_map(|(fm, chunks)| {
            let mut md = String::new();
            let mut expected = Vec::new();
            if let Some((title, kw1, kw2, extra_yaml)) = fm {
                md.push_str(&format!(
                    "---\ntitle: {title}\nkeywords:\n  - {kw1}\n  - {kw2}\n"
                ));
                for entry in &extra_yaml {
                    md.push_str(entry);
                    md.push('\n');
                }
                md.push_str("...\n\n");
                expected.push(BlockData::document_metadata(DocumentMetadata {
                    title,
                    keywords: format!("{kw1}, {kw2}"),
                    extra_yaml,
                    ..DocumentMetadata::default()
                }));
            }
            for (idx, ((snippet, block), sep)) in chunks.into_iter().enumerate() {
                if idx > 0 {
                    md.push_str(sep);
                }
                md.push_str(&snippet);
                expected.push(block);
            }
            (md, expected)
        })
}

#[derive(Debug, Clone)]
struct VisibilityScenario {
    doc: DocumentBuffer,
    visible_tokens: Vec<String>,
    comment_tokens: Vec<String>,
    media_tokens: Vec<String>,
}

struct VisibilityBlockSpec<'a> {
    index: usize,
    tag: u8,
    prefix: &'a str,
    callout_kind: CalloutKind,
    script_kind: ScriptElementKind,
    dual: bool,
}

fn build_visibility_block_data(
    spec: &VisibilityBlockSpec<'_>,
    visible_tokens: &mut Vec<String>,
    media_tokens: &mut Vec<String>,
) -> BlockData {
    let i = spec.index;
    let vis = format!("VISB{i}X");
    let body = format!("{}{vis}", spec.prefix);
    match spec.tag {
        0 => {
            visible_tokens.push(vis);
            BlockData::text(body)
        }
        1 => {
            visible_tokens.push(vis);
            BlockData::heading(((i % 6) + 1) as u8, body)
        }
        2 => {
            visible_tokens.push(vis);
            BlockData::bullet_item(body)
        }
        3 => {
            visible_tokens.push(vis);
            BlockData::numbered_item(body)
        }
        4 => {
            visible_tokens.push(vis);
            BlockData::quote(body)
        }
        5 => {
            visible_tokens.push(vis);
            BlockData::callout(spec.callout_kind, body)
        }
        6 => {
            visible_tokens.push(vis);
            BlockData::code("rust", format!("```\n{body}\n```"))
        }
        7 => {
            let tex = format!("x + {vis}");
            visible_tokens.push(vis);
            BlockData::latex(tex)
        }
        8 => {
            let cell2 = format!("VISB{i}C2X");
            visible_tokens.push(vis.clone());
            visible_tokens.push(cell2.clone());
            BlockData::Table {
                headers: vec![format!("A|{vis}"), "H2".into()],
                rows: vec![vec![cell2, "v".into()]],
                raw_edit: None,
            }
        }
        9 => {
            let alt = format!("IMGALT{i}X");
            let path = format!("imgpath{i}x.png");
            media_tokens.push(alt.clone());
            media_tokens.push(path.clone());
            BlockData::Image {
                alt: format!("bad]{alt}"),
                path,
                raw_edit: None,
            }
        }
        10 => {
            let cap = format!("VIDCAP{i}X");
            let path = format!("vidpath{i}x.mp4");
            media_tokens.push(cap.clone());
            media_tokens.push(path.clone());
            BlockData::Video {
                caption: format!("clip \"{cap}\""),
                path,
                raw_edit: None,
            }
        }
        11 => {
            visible_tokens.push(vis);
            BlockData::Script {
                kind: spec.script_kind,
                text: BlockText::from(body),
                dual: spec.dual && spec.script_kind == ScriptElementKind::Character,
            }
        }
        _ => {
            visible_tokens.push(vis);
            BlockData::bibliography_entry(format!("key{i}"), body)
        }
    }
}

fn arb_visibility_scenario() -> impl Strategy<Value = VisibilityScenario> {
    let prefix_strat = prop_oneof![
        Just(""),
        Just(">"),
        Just("# "),
        Just("- "),
        Just("1. "),
        Just("--- "),
        Just("$$"),
        Just("```rust "),
        Just("[!NOTE] "),
        Just("<!-- folio:flags todo --> "),
        Just("<!-- arbitrary html comment --> "),
        Just("<!-- unclosed "),
        Just("![fake](x.png) "),
        Just("<video src=\"x.mp4\"></video> "),
    ];
    let kind_tag = 0u8..13u8;
    let comment_spec = (
        arb_flag_bit(),
        prop::bool::ANY,
        prop_oneof![Just(""), Just("alpha "), Just("first line\nsecond line ")],
    );
    (
        prop::option::of(arb_metadata(true)),
        prop::collection::vec(
            (
                kind_tag,
                prefix_strat,
                arb_callout_kind(),
                arb_script_kind(),
                any::<bool>(),
                prop::collection::vec(comment_spec, 0..3),
            ),
            1..10,
        ),
    )
        .prop_map(|(meta, specs)| {
            let mut blocks = Vec::new();
            let mut visible_tokens = Vec::new();
            let mut comment_tokens = Vec::new();
            let mut media_tokens = Vec::new();

            if let Some(m) = meta {
                let mut ann = BlockAnnotations::default();
                let tok = "CMTMETA0X".to_owned();
                ann.push_comment(BlockComment::with_author(
                    BlockFlags::CRITIQUE,
                    Some("AUTHMETA0X"),
                    format!("meta note {tok}"),
                ));
                comment_tokens.push(tok);
                comment_tokens.push("AUTHMETA0X".to_owned());
                blocks.push(AnnotatedBlock::annotated(
                    BlockData::document_metadata(m),
                    ann,
                ));
            }

            for (index, (tag, prefix, callout_kind, script_kind, dual, comments)) in
                specs.into_iter().enumerate()
            {
                let spec = VisibilityBlockSpec {
                    index,
                    tag,
                    prefix,
                    callout_kind,
                    script_kind,
                    dual,
                };
                let data =
                    build_visibility_block_data(&spec, &mut visible_tokens, &mut media_tokens);

                let mut ann = BlockAnnotations::default();
                for (j, (flag, has_author, c_prefix)) in comments.into_iter().enumerate() {
                    let c_tok = format!("CMTBODY{index}T{j}X");
                    let author = has_author.then(|| format!("CMTAUTH{index}T{j}X"));
                    comment_tokens.push(c_tok.clone());
                    if let Some(ref a) = author {
                        comment_tokens.push(a.clone());
                    }
                    ann.push_comment(BlockComment::with_author(
                        flag,
                        author.as_deref(),
                        format!("{c_prefix}{c_tok}"),
                    ));
                }
                blocks.push(AnnotatedBlock::annotated(data, ann));
            }

            let doc = DocumentBuffer::from_annotated_blocks(blocks);
            doc.check_invariants();
            VisibilityScenario {
                doc,
                visible_tokens,
                comment_tokens,
                media_tokens,
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 64),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Canonical Markdown bijection (`D_canon <-> M_canon`):
    /// - Left inverse: `from_markdown(to_markdown(doc)) == doc` across all 15 block types,
    ///   metadata fields, entities, screenplay elements, bibliography entries, flags, and comments.
    /// - Right inverse on `image(to_markdown)`: `to_markdown(from_markdown(export_1)) == export_1`.
    #[test]
    fn prop_markdown_canonical_bijection(doc in arb_markdown_doc()) {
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
            "Markdown left inverse failed: from_markdown(to_markdown(doc)) != doc"
        );
        prop_assert_eq!(
            export_2,
            export_1,
            "Markdown right inverse failed: to_markdown(from_markdown(md)) != md"
        );
        prop_assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "Markdown second import drifted"
        );
    }

    /// Independent right-inverse law on canonical Markdown (`M_canon`):
    /// for any independently constructed canonical Markdown string `canon_md`,
    /// `to_markdown(from_markdown(canon_md)) == canon_md`.
    #[test]
    fn prop_canonical_markdown_right_inverse(canon_md in arb_canonical_markdown()) {
        let doc = DocumentBuffer::from_markdown(&canon_md);
        doc.check_invariants();
        let re_exported = doc.to_markdown();
        prop_assert_eq!(
            re_exported.as_str(),
            canon_md.as_str(),
            "Canonical Markdown right inverse failed: to_markdown(from_markdown(canon_md)) != canon_md"
        );
        let re_imported = DocumentBuffer::from_markdown(&re_exported);
        re_imported.check_invariants();
        prop_assert_eq!(canonicalize(&re_imported), canonicalize(&doc));
    }

    /// External (non-canonical) Markdown preservation:
    /// importing arbitrary Markdown with many-to-one surface syntax (`*`/`+` bullets, `***`/`___`
    /// rules, `~~~` fences, arbitrary ordinals, lowercase callouts, wrapped paragraphs, extra
    /// blank lines, aligned tables, `![cap](a.mp4)` videos) preserves every semantic block and
    /// immediately settles to a 1-step canonical fixed point.
    #[test]
    fn prop_external_markdown_preserves_semantics_and_reaches_canonical_fixed_point(
        (raw_md, expected_blocks) in arb_external_markdown()
    ) {
        let doc_1 = DocumentBuffer::from_markdown(&raw_md);
        doc_1.check_invariants();
        let expected_doc = DocumentBuffer::from_blocks(expected_blocks);
        prop_assert_eq!(
            canonicalize(&doc_1),
            canonicalize(&expected_doc),
            "External Markdown import lost or altered semantic blocks:\n{}",
            raw_md
        );

        let export_1 = doc_1.to_markdown();
        prop_assert!(
            !export_1.contains(r"\<!-- "),
            "external closed non-Folio HTML comments must not be escaped:\n{}",
            export_1
        );
        let doc_2 = DocumentBuffer::from_markdown(&export_1);
        doc_2.check_invariants();
        let export_2 = doc_2.to_markdown();
        prop_assert_eq!(canonicalize(&doc_2), canonicalize(&doc_1));
        prop_assert_eq!(export_2, export_1);
    }

    /// Strict visibility partition (`Visible iff Non-Comment Non-Alt, Non-Visible iff Comment`):
    /// - Every visible block's text appears in exported Markdown as rendered non-comment,
    ///   non-alt-text body text, and never inside HTML comments or alt-text attributes.
    /// - Every non-visible annotation (`TODO`, `CRITIQUE`, `SYNOPSIS`, `OMITTED`, `ALT` comment
    ///   body and author) appears inside HTML comments, and never in visible body text, media
    ///   attributes, or frontmatter.
    #[test]
    fn prop_markdown_visibility_partition(scenario in arb_visibility_scenario()) {
        let export_md = scenario.doc.to_markdown();
        prop_assert!(!export_md.contains("<!-- folio:raw"));
        prop_assert!(!export_md.contains("<!-- folio:meta"));

        let channels = partition_markdown_channels(&export_md);

        for tok in &scenario.visible_tokens {
            prop_assert!(
                channels.visible_body.contains(tok),
                "visible document token {} missing from visible Markdown body:\n{}",
                tok,
                export_md
            );
            prop_assert!(
                !channels.html_comments.contains(tok),
                "visible document token {} leaked into HTML comments:\n{}",
                tok,
                export_md
            );
            prop_assert!(
                !channels.media_alt_and_attrs.contains(tok),
                "visible document token {} leaked into alt-text or media attributes:\n{}",
                tok,
                export_md
            );
        }

        for tok in &scenario.comment_tokens {
            prop_assert!(
                channels.html_comments.contains(tok),
                "non-visible comment token {} missing from HTML comments:\n{}",
                tok,
                export_md
            );
            prop_assert!(
                !channels.visible_body.contains(tok),
                "non-visible comment token {} leaked into visible Markdown body:\n{}",
                tok,
                export_md
            );
            prop_assert!(
                !channels.media_alt_and_attrs.contains(tok),
                "non-visible comment token {} leaked into media attributes:\n{}",
                tok,
                export_md
            );
            prop_assert!(
                !channels.frontmatter.contains(tok),
                "non-visible comment token {} leaked into YAML frontmatter:\n{}",
                tok,
                export_md
            );
        }

        for tok in &scenario.media_tokens {
            prop_assert!(
                channels.media_alt_and_attrs.contains(tok),
                "media alt/caption/path token {} missing from media syntax:\n{}",
                tok,
                export_md
            );
            prop_assert!(
                !channels.html_comments.contains(tok),
                "media token {} leaked into HTML comments:\n{}",
                tok,
                export_md
            );
        }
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
fn regression_fdx_illegal_xml_vertical_tab_reaches_one_step_fixed_point() {
    // Regression from proptest seed generating `*\u{b}¡*`: illegal XML 1.0 whitespace (`\u{b}`)
    // must be stripped before inline style parsing so round 1 and round 2 agree.
    let doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "*\u{b}¡*",
    )]);
    let export_1 = export_fdx(&doc, false);
    let import_1 = import_fdx(&export_1).expect("first FDX import");
    let export_2 = export_fdx(&import_1, false);
    assert_eq!(export_2, export_1);
}

#[test]
fn regression_fdx_adversarial_delimiter_and_nested_underline_fixed_point() {
    for sample in [
        "**_a_*",
        "_<u>*y*</u>_",
        "***a**",
        r"\*hello\*",
        r"\[\[Tag]] *ok*",
        "*a\\**",
    ] {
        let doc = DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::SceneHeading,
            sample,
        )]);
        let export_1 = export_fdx(&doc, false);
        let import_1 = import_fdx(&export_1).expect("first FDX import");
        let export_2 = export_fdx(&import_1, false);
        let import_2 = import_fdx(&export_2).expect("second FDX import");
        assert_eq!(
            export_2, export_1,
            "FDX export -> import -> export failed 1-step fixed point for {sample:?}"
        );
        assert_eq!(
            canonicalize(&import_2),
            canonicalize(&import_1),
            "FDX second import drifted for {sample:?}"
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

    // 4. BibliographyEntry canonicalizes cite_key (trim, collapse newlines, strip `-->`) and
    //    omits trailing newline when body text is empty.
    let bib_doc = DocumentBuffer::from_blocks(vec![BlockData::bibliography_entry(
        "  bad\n-->key  ",
        "",
    )]);
    bib_doc.check_invariants();
    assert_eq!(
        bib_doc.block(0).data,
        BlockData::bibliography_entry("bad key", "")
    );
    let bib_md = bib_doc.to_markdown();
    assert_eq!(bib_md, "<!-- folio:block bib bad key -->");
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&bib_md)),
        canonicalize(&bib_doc)
    );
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

    // Inserting bare `$$` line into Latex canonicalizes immediately and advances the cursor
    // past the escaped `\$\$`.
    let out = doc.replace_range(DocPos::new(2, 3)..DocPos::new(2, 3), "$$", DocPos::new(2, 3));
    doc.check_invariants();
    assert_eq!(doc.block(2).data, BlockData::latex("ab\n\\$\\$"));
    assert_eq!(out.new_cursor, DocPos::new(2, 7));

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

#[test]
fn script_block_starting_with_fence_escapes_so_following_comment_stays_hidden() {
    let mut ann = BlockAnnotations::default();
    ann.push_comment(BlockComment::new(BlockFlags::TODO, "CMTBODY1T0X"));
    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "```rust VISB0X",
        )),
        AnnotatedBlock::annotated(BlockData::text("VISB1X"), ann),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Action,
            "![VISIMG](pic.png)",
        )),
        AnnotatedBlock::plain(BlockData::bibliography_entry(
            "k1",
            "<video src=\"v.mp4\" title=\"VISVID\" controls></video>",
        )),
    ]);
    let md = doc.to_markdown();
    let channels = partition_markdown_channels(&md);
    assert!(channels.visible_body.contains("VISB0X"));
    assert!(channels.visible_body.contains("VISB1X"));
    assert!(channels.visible_body.contains("VISIMG"));
    assert!(channels.visible_body.contains("VISVID"));
    assert!(!channels.media_alt_and_attrs.contains("VISIMG"));
    assert!(!channels.media_alt_and_attrs.contains("VISVID"));
    assert!(channels.html_comments.contains("CMTBODY1T0X"));
    assert!(!channels.visible_body.contains("CMTBODY1T0X"));

    let reloaded = DocumentBuffer::from_markdown(&md);
    reloaded.check_invariants();
    assert_eq!(canonicalize(&reloaded), canonicalize(&doc));
}

#[test]
fn non_folio_html_comments_stay_unescaped_while_folio_directives_and_unclosed_comments_escape() {
    let external =
        "Opening.\n\n<!-- prettier-ignore -->\n\n<!---->\n\n<!-- reviewer note -->\n\nClosing.";
    let doc = DocumentBuffer::from_markdown(external);
    doc.check_invariants();
    let exported = doc.to_markdown();
    assert_eq!(exported, external);
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&exported)),
        canonicalize(&doc)
    );

    // Folio directives and unclosed HTML comments in prose stay backslash-escaped and lossless.
    let hostile = DocumentBuffer::from_blocks(vec![
        BlockData::text("<!-- folio:flags todo -->"),
        BlockData::text("<!-- unclosed comment"),
        BlockData::text("<!-->"),
        BlockData::text("<!-- a --> <!-- unclosed"),
        BlockData::text("Still visible prose."),
    ]);
    let hostile_md = hostile.to_markdown();
    assert!(hostile_md.contains(r"\<!-- folio:flags todo -->"));
    assert!(hostile_md.contains(r"\<!-- unclosed comment"));
    assert!(hostile_md.contains(r"\<!-->"));
    assert!(hostile_md.contains(r"\<!-- a --> <!-- unclosed"));
    let channels = partition_markdown_channels(&hostile_md);
    assert!(channels.visible_body.contains("Still visible prose."));
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&hostile_md)),
        canonicalize(&hostile)
    );
}

#[test]
fn parallel_parser_preserves_whitespace_only_directive_blocks_above_128kb() {
    let mut blocks = vec![AnnotatedBlock::plain(BlockData::document_metadata(
        DocumentMetadata {
            title: "Parallel Whitespace Test".into(),
            extra_yaml: vec!["layout: post".into()],
            ..DocumentMetadata::default()
        },
    ))];
    for i in 0..1_200 {
        blocks.push(AnnotatedBlock::plain(BlockData::text(format!(
            "Paragraph {i} with enough ordinary text to cross the 128 KiB parallel markdown splitter threshold cleanly."
        ))));
        if i % 50 == 0 {
            blocks.push(AnnotatedBlock::plain(BlockData::text("   ")));
            blocks.push(AnnotatedBlock::plain(BlockData::script(
                ScriptElementKind::Action,
                "  ",
            )));
        }
    }
    let doc = DocumentBuffer::from_annotated_blocks(blocks);
    let md = doc.to_markdown();
    assert!(md.len() > 128 * 1024);

    let seq = parse_markdown_to_annotated_blocks_sequential(&md);
    let par = parse_markdown_to_annotated_blocks(&md);
    assert_eq!(par, seq, "parallel and sequential parsers must match identically");
    assert_eq!(canonicalize(&DocumentBuffer::from_markdown(&md)), canonicalize(&doc));
}

#[test]
fn unicode_whitespace_four_byte_fdx_and_leading_bom_fountain_regressions() {
    // 1. Vertical tab `\u{000b}` in Text and non-breaking space in `--\u{00A0}` BulletItem
    //    must round-trip losslessly (matching Unicode `char::is_whitespace`).
    let ws_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("\u{000b}"),
        BlockData::bullet_item("--\u{00A0}"),
    ]);
    let ws_md = ws_doc.to_markdown();
    assert_eq!(
        canonicalize(&DocumentBuffer::from_markdown(&ws_md)),
        canonicalize(&ws_doc)
    );

    // 2. 4-byte UTF-8 characters (`𐀀`) must not panic inside FDX `<u>` scanner.
    let fdx_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "𐀀",
    )]);
    let fdx_1 = export_fdx(&fdx_doc, false);
    let fdx_re = import_fdx(&fdx_1).expect("import 4-byte unicode fdx");
    assert_eq!(export_fdx(&fdx_re, false), fdx_1);

    // 3. Leading UTF-8 BOM `\u{feff}` and caret-only Character cue `^` in Fountain reach 1-step fixed points.
    let bom_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Shot,
        "\u{feff}a",
    )]);
    let ftn_1 = export_fountain(&bom_doc);
    let ftn_re = import_fountain(&ftn_1);
    assert_eq!(export_fountain(&ftn_re), ftn_1);

    let bom_char_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "\u{feff}MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Ready."),
    ]);
    let bc_1 = export_fountain(&bom_char_doc);
    assert!(bc_1.starts_with("@\u{feff}MARA\n"));
    assert_eq!(export_fountain(&import_fountain(&bc_1)), bc_1);

    let caret_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Character,
        "^",
    )]);
    let c_1 = export_fountain(&caret_doc);
    assert_eq!(export_fountain(&import_fountain(&c_1)), c_1);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_pbt_u32("FOLIO_PBT_PARALLEL_CASES", 8),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 64),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Dedicated parallel processor PBT: chains randomized tortured blocks past both parallel
    /// thresholds (`> 128 KiB` for `parse_markdown_to_annotated_blocks` and `>= 4,096` blocks for
    /// `DocumentBuffer::to_markdown`), proving parallel export and parallel parse match their
    /// sequential reference paths and round-trip losslessly.
    #[test]
    fn prop_parallel_markdown_matches_sequential_and_round_trips(
        meta in prop::option::of((arb_metadata(true), arb_block_annotations())),
        seed_blocks in prop::collection::vec(
            (arb_any_block_data(true), arb_block_annotations()),
            4..14,
        ),
        include_ws_spacers in any::<bool>(),
    ) {
        let mut all_blocks: Vec<AnnotatedBlock> = Vec::with_capacity(4_200);
        if let Some((m, ann)) = meta {
            all_blocks.push(AnnotatedBlock::annotated(
                BlockData::document_metadata(m),
                ann,
            ));
        }
        let filler = "Filler prose line to push parallel chunk boundaries cleanly across 128 KiB.";
        let mut cycle = 0usize;
        while all_blocks.len() < 4_120 {
            for (data, ann) in &seed_blocks {
                all_blocks.push(AnnotatedBlock::annotated(data.clone(), ann.clone()));
            }
            if include_ws_spacers {
                all_blocks.push(AnnotatedBlock::plain(BlockData::text("   ")));
                all_blocks.push(AnnotatedBlock::plain(BlockData::script(
                    ScriptElementKind::Action,
                    "  ",
                )));
            }
            all_blocks.push(AnnotatedBlock::plain(BlockData::text(format!(
                "{filler} #{cycle}"
            ))));
            cycle += 1;
        }
        let doc = DocumentBuffer::from_annotated_blocks(all_blocks);
        doc.check_invariants();

        let par_md = doc.to_markdown();
        let seq_md = doc.to_markdown_sequential();
        prop_assert!(par_md.len() > 128 * 1024);
        prop_assert!(doc.block_count() >= 4_096);
        prop_assert_eq!(par_md.as_str(), seq_md.as_str());

        let par_parsed = parse_markdown_to_annotated_blocks(&par_md);
        let seq_parsed = parse_markdown_to_annotated_blocks_sequential(&par_md);
        prop_assert_eq!(&par_parsed, &seq_parsed);

        let reloaded = DocumentBuffer::from_annotated_blocks(par_parsed);
        reloaded.check_invariants();
        prop_assert_eq!(canonicalize(&reloaded), canonicalize(&doc));
    }
}
