//! Cross-format stateless property-based tests verifying that all six thin publishing drivers
//! over `CommonPublishDoc` (Leaflet, Offprint, Pckt, GreenGale, Markpub, and Substack ProseMirror)
//! preserve every piece of document information permitted by each format's schema without silent
//! loss, reordering, omitted-block leakage, formatting loss, or wire-schema corruption.

use folio_core::{
    BlockData, CalloutKind, DocPos, DocumentBuffer, DocumentMetadata, ScriptElementKind,
};
use folio_integrations::atproto::types::BlobLink;
use folio_integrations::atproto::{
    BlobRef, GreenGaleDocumentBuildArgs, PublicationFormat, StandardContentTarget,
    StandardDocumentBuildArgs, UploadedBlobInfo, UploadedBlobMap, build_greengale_document_record,
    build_standard_document_record, encode_content_for_format,
};
use folio_integrations::publish::{
    CommonPublishDoc, LoadedLocalImage, LoadedLocalImageMap, extract_common_publish_doc,
};
use folio_integrations::substack::{
    InlineMathFallback, RasterizedBlockImage, SUBSTACK_LATEX_MAX_CHARS,
    analyze_substack_conversions, convert_inline_math_for_substack, encode_substack_prosemirror,
    substack_blocks_requiring_rasterization,
};
use proptest::prelude::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const CODE_LITERAL_IMAGE_TEXT: &str = "![not_an_image](img_0.png)";

#[derive(Debug, Clone)]
enum InlineFlavor {
    Plain,
    YamlLikeColon,
    Bold,
    Italic,
    Strike,
    Underline,
    Code,
    Link,
    NestedBoldItalicLink,
    MultibytePrefixedBold,
    UnicodeMath,
    ComplexMath,
    EmojiAndCjk,
}

#[derive(Debug, Clone)]
enum GenBlock {
    Heading {
        level: u8,
        flavor: InlineFlavor,
    },
    Paragraph {
        flavor: InlineFlavor,
    },
    Quote {
        extra_para: bool,
    },
    Callout {
        kind: CalloutKind,
        has_body: bool,
    },
    Bullet {
        is_task: bool,
        checked: bool,
    },
    Numbered,
    Code {
        lang: Option<String>,
        with_backticks: bool,
        with_double_blank: bool,
        with_literal_image: bool,
        empty: bool,
    },
    Latex {
        over_limit: bool,
    },
    Table {
        cols: usize,
        rows: usize,
    },
    Divider,
    LocalImage {
        slot: u8,
        has_alt: bool,
    },
    RemoteImage {
        has_alt: bool,
    },
    Video {
        has_caption: bool,
    },
    Script {
        kind: ScriptElementKind,
    },
    BibEntry,
}

#[derive(Debug, Clone)]
struct GenBlockItem {
    block: GenBlock,
    omitted: bool,
}

#[derive(Debug, Clone, Copy)]
enum OrphanFootnoteMode {
    None,
    Visible,
    Omitted,
}

#[derive(Debug, Clone)]
struct GenPublishDoc {
    has_metadata: bool,
    meta_title: Option<String>,
    meta_desc: Option<String>,
    meta_tags: Vec<String>,
    blocks: Vec<GenBlockItem>,
    referenced_footnotes: usize,
    nested_footnote: bool,
    orphan_mode: OrphanFootnoteMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ExpectedFormatKind {
    Bold,
    Italic,
    Strike,
    Underline,
    Code,
    Link(String),
}

#[derive(Debug, Default)]
struct ExpectedTruth {
    expected_title: String,
    expected_desc: Option<String>,
    expected_tags: Vec<String>,
    omitted_sentinels: Vec<String>,
    ordered_prose_sentinels: Vec<String>,
    all_visible_sentinels: Vec<String>,
    callout_kinds: Vec<CalloutKind>,
    formatted_spans: Vec<(String, ExpectedFormatKind)>,
    table_cell_sentinels: Vec<String>,
    table_header_sentinels: Vec<String>,
    code_bodies: Vec<(Option<String>, String)>,
    has_literal_image_in_code: bool,
    short_math_texs: Vec<String>,
    long_math_texs: Vec<String>,
    table_count: usize,
    link_urls: Vec<String>,
    remote_images: Vec<(String, String)>,
    local_image_slots: BTreeSet<u8>,
    video_urls: Vec<String>,
    video_captions: Vec<String>,
    inline_unicode_math: Vec<String>,
    inline_complex_math: Vec<String>,
    referenced_fn_sentinels: Vec<(String, String)>,
    orphan_fn_sentinel: Option<(String, String)>,
    expected_bullet_items: usize,
    expected_task_checked: Vec<bool>,
    expected_ordered_items: usize,
    expected_dividers: usize,
    heading_levels: Vec<u8>,
}

fn arb_flavor() -> impl Strategy<Value = InlineFlavor> {
    prop_oneof![
        Just(InlineFlavor::Plain),
        Just(InlineFlavor::YamlLikeColon),
        Just(InlineFlavor::Bold),
        Just(InlineFlavor::Italic),
        Just(InlineFlavor::Strike),
        Just(InlineFlavor::Underline),
        Just(InlineFlavor::Code),
        Just(InlineFlavor::Link),
        Just(InlineFlavor::NestedBoldItalicLink),
        Just(InlineFlavor::MultibytePrefixedBold),
        Just(InlineFlavor::UnicodeMath),
        Just(InlineFlavor::ComplexMath),
        Just(InlineFlavor::EmojiAndCjk),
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

fn arb_script_kind() -> impl Strategy<Value = ScriptElementKind> {
    prop_oneof![
        Just(ScriptElementKind::SceneHeading),
        Just(ScriptElementKind::Action),
        Just(ScriptElementKind::Character),
        Just(ScriptElementKind::Dialogue),
        Just(ScriptElementKind::Transition),
    ]
}

fn arb_code_block() -> impl Strategy<Value = GenBlock> {
    (
        prop_oneof![
            Just(None),
            Just(Some("rust".to_owned())),
            Just(Some("python".to_owned())),
        ],
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        prop_oneof![4 => Just(false), 1 => Just(true)],
    )
        .prop_map(
            |(lang, with_backticks, with_double_blank, with_literal_image, empty)| GenBlock::Code {
                lang,
                with_backticks,
                with_double_blank,
                with_literal_image,
                empty,
            },
        )
}

fn arb_gen_block() -> impl Strategy<Value = GenBlock> {
    prop_oneof![
        2 => (1u8..=6u8, arb_flavor()).prop_map(|(level, flavor)| GenBlock::Heading { level, flavor }),
        4 => arb_flavor().prop_map(|flavor| GenBlock::Paragraph { flavor }),
        2 => any::<bool>().prop_map(|extra_para| GenBlock::Quote { extra_para }),
        2 => (arb_callout_kind(), any::<bool>()).prop_map(|(kind, has_body)| GenBlock::Callout {
            kind,
            has_body,
        }),
        2 => (any::<bool>(), any::<bool>()).prop_map(|(is_task, checked)| GenBlock::Bullet {
            is_task,
            checked,
        }),
        2 => Just(GenBlock::Numbered),
        2 => arb_code_block(),
        2 => any::<bool>().prop_map(|over_limit| GenBlock::Latex { over_limit }),
        2 => (1usize..=3, 0usize..=3).prop_map(|(cols, rows)| GenBlock::Table { cols, rows }),
        2 => Just(GenBlock::Divider),
        2 => (0u8..2, any::<bool>()).prop_map(|(slot, has_alt)| GenBlock::LocalImage { slot, has_alt }),
        2 => any::<bool>().prop_map(|has_alt| GenBlock::RemoteImage { has_alt }),
        1 => any::<bool>().prop_map(|has_caption| GenBlock::Video { has_caption }),
        1 => arb_script_kind().prop_map(|kind| GenBlock::Script { kind }),
        1 => Just(GenBlock::BibEntry),
    ]
}

fn arb_gen_block_item() -> impl Strategy<Value = GenBlockItem> {
    (
        arb_gen_block(),
        prop_oneof![6 => Just(false), 1 => Just(true)],
    )
        .prop_map(|(block, omitted)| GenBlockItem { block, omitted })
}

fn arb_gen_publish_doc() -> impl Strategy<Value = GenPublishDoc> {
    (
        any::<bool>(),
        prop::option::of(Just("Meta Title Essay".to_owned())),
        prop::option::of(Just("Short essay deck".to_owned())),
        prop::collection::vec(
            prop_oneof![
                Just("rust".to_owned()),
                Just("writing".to_owned()),
                Just("math".to_owned()),
            ],
            0..=2,
        ),
        prop::collection::vec(arb_gen_block_item(), 1..=14),
        0usize..=2,
        any::<bool>(),
        prop_oneof![
            Just(OrphanFootnoteMode::None),
            Just(OrphanFootnoteMode::Visible),
            Just(OrphanFootnoteMode::Omitted),
        ],
    )
        .prop_map(
            |(
                has_metadata,
                meta_title,
                meta_desc,
                meta_tags,
                blocks,
                referenced_footnotes,
                nested_footnote,
                orphan_mode,
            )| GenPublishDoc {
                has_metadata,
                meta_title,
                meta_desc,
                meta_tags,
                blocks,
                referenced_footnotes,
                nested_footnote,
                orphan_mode,
            },
        )
}

fn format_inline_payload(
    tok: &str,
    flavor: &InlineFlavor,
    idx: usize,
    truth: &mut ExpectedTruth,
    omitted: bool,
) -> (String, String) {
    match flavor {
        InlineFlavor::Plain => (format!("Plain {tok} prose"), format!("Plain {tok} prose")),
        InlineFlavor::YamlLikeColon => (format!("author: {tok}"), format!("author: {tok}")),
        InlineFlavor::Bold => {
            if !omitted {
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Bold));
            }
            (format!("Lead **{tok}** tail"), format!("Lead {tok} tail"))
        }
        InlineFlavor::Italic => {
            if !omitted {
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Italic));
            }
            (format!("Lead *{tok}* tail"), format!("Lead {tok} tail"))
        }
        InlineFlavor::Strike => {
            if !omitted {
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Strike));
            }
            (format!("Lead ~~{tok}~~ tail"), format!("Lead {tok} tail"))
        }
        InlineFlavor::Underline => {
            if !omitted {
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Underline));
            }
            (format!("Lead <u>{tok}</u> tail"), format!("Lead {tok} tail"))
        }
        InlineFlavor::Code => {
            if !omitted {
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Code));
            }
            (format!("Lead `{tok}` tail"), format!("Lead {tok} tail"))
        }
        InlineFlavor::Link => {
            let url = format!("https://links.example.test/p/{idx}");
            if !omitted {
                truth.link_urls.push(url.clone());
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Link(url.clone())));
            }
            (format!("See [{tok}]({url}) here"), format!("See {tok} here"))
        }
        InlineFlavor::NestedBoldItalicLink => {
            let url = format!("https://links.example.test/nested/{idx}");
            if !omitted {
                truth.link_urls.push(url.clone());
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Bold));
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Italic));
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Link(url.clone())));
            }
            (
                format!("Check [**bold *{tok}***]({url}) end"),
                format!("Check bold {tok} end"),
            )
        }
        InlineFlavor::MultibytePrefixedBold => {
            if !omitted {
                truth
                    .formatted_spans
                    .push((tok.to_owned(), ExpectedFormatKind::Bold));
            }
            (
                format!("日本語 🚀 **{tok}** café"),
                format!("日本語 🚀 {tok} café"),
            )
        }
        InlineFlavor::UnicodeMath => {
            if !omitted {
                truth.inline_unicode_math.push("E = mc^2".to_owned());
            }
            (
                format!("Formula {tok} $E = mc^2$ holds"),
                format!("Formula {tok} E = mc^2 holds"),
            )
        }
        InlineFlavor::ComplexMath => {
            if !omitted {
                truth.inline_complex_math.push(r"\frac{a}{b}".to_owned());
            }
            (
                format!("Ratio {tok} $\\frac{{a}}{{b}}$ holds"),
                format!("Ratio {tok} \\frac{{a}}{{b}} holds"),
            )
        }
        InlineFlavor::EmojiAndCjk => (
            format!("日本語 {tok} 🚀 café"),
            format!("日本語 {tok} 🚀 café"),
        ),
    }
}

struct DocBuilder {
    blocks: Vec<(BlockData, bool)>,
    truth: ExpectedTruth,
    tok_id: usize,
    first_visible_heading: Option<String>,
}

impl DocBuilder {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            truth: ExpectedTruth::default(),
            tok_id: 0,
            first_visible_heading: None,
        }
    }

    fn next_tok(&mut self) -> String {
        let s = format!("SENTINEL{:03}", self.tok_id);
        self.tok_id += 1;
        s
    }

    fn record_sentinel(&mut self, tok: String, omitted: bool, ordered_prose: bool) {
        if omitted {
            self.truth.omitted_sentinels.push(tok);
        } else {
            if ordered_prose {
                self.truth.ordered_prose_sentinels.push(tok.clone());
            }
            self.truth.all_visible_sentinels.push(tok);
        }
    }

    fn push_block(&mut self, idx: usize, item: &GenBlockItem) {
        let omitted = item.omitted;
        match &item.block {
            GenBlock::Heading { level, flavor } => self.push_heading(idx, *level, flavor, omitted),
            GenBlock::Paragraph { flavor } => self.push_paragraph(idx, flavor, omitted),
            GenBlock::Quote { extra_para } => self.push_quote(*extra_para, omitted),
            GenBlock::Callout { kind, has_body } => self.push_callout(*kind, *has_body, omitted),
            GenBlock::Bullet { is_task, checked } => {
                self.push_bullet(*is_task, *checked, omitted);
            }
            GenBlock::Numbered => self.push_numbered(omitted),
            GenBlock::Code {
                lang,
                with_backticks,
                with_double_blank,
                with_literal_image,
                empty,
            } => self.push_code(
                lang.as_deref(),
                (*with_backticks, *with_double_blank, *with_literal_image, *empty),
                omitted,
            ),
            GenBlock::Latex { over_limit } => self.push_latex(*over_limit, omitted),
            GenBlock::Table { cols, rows } => self.push_table(*cols, *rows, omitted),
            GenBlock::Divider => {
                if !omitted {
                    self.truth.expected_dividers += 1;
                }
                self.blocks.push((BlockData::Divider, omitted));
            }
            GenBlock::LocalImage { slot, has_alt } => {
                self.push_local_image(*slot, *has_alt, omitted);
            }
            GenBlock::RemoteImage { has_alt } => self.push_remote_image(idx, *has_alt, omitted),
            GenBlock::Video { has_caption } => self.push_video(idx, *has_caption, omitted),
            GenBlock::Script { kind } => {
                let tok = self.next_tok();
                self.record_sentinel(tok.clone(), omitted, true);
                self.blocks
                    .push((BlockData::script(*kind, format!("Script {tok}")), omitted));
            }
            GenBlock::BibEntry => {
                let tok = self.next_tok();
                self.record_sentinel(tok.clone(), omitted, true);
                self.blocks.push((
                    BlockData::BibliographyEntry {
                        cite_key: format!("ref{idx}"),
                        text: folio_core::BlockText::from(format!("Citation {tok}")),
                    },
                    omitted,
                ));
            }
        }
    }

    fn push_heading(&mut self, idx: usize, level: u8, flavor: &InlineFlavor, omitted: bool) {
        let tok = self.next_tok();
        let (raw, plain) = format_inline_payload(&tok, flavor, idx, &mut self.truth, omitted);
        self.record_sentinel(tok, omitted, true);
        if !omitted {
            self.truth.heading_levels.push(level);
            if self.first_visible_heading.is_none() {
                self.first_visible_heading = Some(plain);
            }
        }
        self.blocks.push((BlockData::heading(level, raw), omitted));
    }

    fn push_paragraph(&mut self, idx: usize, flavor: &InlineFlavor, omitted: bool) {
        let tok = self.next_tok();
        let (raw, _) = format_inline_payload(&tok, flavor, idx, &mut self.truth, omitted);
        self.record_sentinel(tok, omitted, true);
        self.blocks.push((BlockData::text(raw), omitted));
    }

    fn push_quote(&mut self, extra_para: bool, omitted: bool) {
        let t1 = self.next_tok();
        self.record_sentinel(t1.clone(), omitted, true);
        let raw = if extra_para {
            let t2 = self.next_tok();
            self.record_sentinel(t2.clone(), omitted, true);
            format!("Quote {t1}\n\nSecond {t2}")
        } else {
            format!("Quote {t1}")
        };
        self.blocks.push((BlockData::quote(raw), omitted));
    }

    fn push_callout(&mut self, kind: CalloutKind, has_body: bool, omitted: bool) {
        let body = if has_body {
            let tok = self.next_tok();
            self.record_sentinel(tok.clone(), omitted, true);
            format!("Callout {tok}")
        } else {
            String::new()
        };
        if !omitted {
            self.truth.callout_kinds.push(kind);
        }
        self.blocks.push((BlockData::callout(kind, body), omitted));
    }

    fn push_bullet(&mut self, is_task: bool, checked: bool, omitted: bool) {
        let tok = self.next_tok();
        self.record_sentinel(tok.clone(), omitted, true);
        let raw = if is_task {
            if !omitted {
                self.truth.expected_task_checked.push(checked);
            }
            if checked {
                format!("[x] Task {tok}")
            } else {
                format!("[ ] Task {tok}")
            }
        } else {
            if !omitted {
                self.truth.expected_bullet_items += 1;
            }
            format!("Bullet {tok}")
        };
        self.blocks.push((BlockData::bullet_item(raw), omitted));
    }

    fn push_numbered(&mut self, omitted: bool) {
        let tok = self.next_tok();
        self.record_sentinel(tok.clone(), omitted, true);
        if !omitted {
            self.truth.expected_ordered_items += 1;
        }
        self.blocks
            .push((BlockData::numbered_item(format!("Step {tok}")), omitted));
    }

    fn push_code(
        &mut self,
        lang: Option<&str>,
        flags: (bool, bool, bool, bool),
        omitted: bool,
    ) {
        let (with_backticks, with_double_blank, with_literal_image, empty) = flags;
        let code = if empty {
            String::new()
        } else {
            let tok = self.next_tok();
            let mut body = if with_backticks {
                format!("let {tok} = \"```inline```\";")
            } else {
                format!("fn {tok}() {{}}")
            };
            if with_double_blank {
                body.push_str("\n\n\nlet after_gap = 1;");
            }
            if with_literal_image {
                body.push('\n');
                body.push_str(CODE_LITERAL_IMAGE_TEXT);
                if !omitted {
                    self.truth.has_literal_image_in_code = true;
                }
            }
            if !omitted {
                self.truth
                    .code_bodies
                    .push((lang.map(str::to_owned), body.clone()));
            }
            self.record_sentinel(tok, omitted, false);
            body
        };
        self.blocks
            .push((BlockData::code(lang.unwrap_or(""), code), omitted));
    }

    fn push_latex(&mut self, over_limit: bool, omitted: bool) {
        let tok = self.next_tok();
        let tex = if over_limit {
            let pad = (0..55)
                .map(|i| format!("x_{i} = a_{i} + b_{i}"))
                .collect::<Vec<_>>()
                .join(" + ");
            let full = format!("{tok} + {pad}");
            assert!(full.chars().count() > SUBSTACK_LATEX_MAX_CHARS);
            if !omitted {
                self.truth.long_math_texs.push(full.clone());
            } else {
                self.truth.omitted_sentinels.push(tok);
            }
            full
        } else {
            let short = format!(r"\sum_{{i=1}}^n {tok}_i");
            if !omitted {
                self.truth.short_math_texs.push(short.clone());
            } else {
                self.truth.omitted_sentinels.push(tok);
            }
            short
        };
        self.blocks.push((BlockData::latex(tex), omitted));
    }

    fn push_table(&mut self, cols: usize, rows: usize, omitted: bool) {
        if !omitted {
            self.truth.table_count += 1;
        }
        let mut headers = Vec::with_capacity(cols);
        for _ in 0..cols {
            let htok = self.next_tok();
            if omitted {
                self.truth.omitted_sentinels.push(htok.clone());
            } else {
                self.truth.table_header_sentinels.push(htok.clone());
                self.truth.table_cell_sentinels.push(htok.clone());
            }
            headers.push(format!("H {htok}"));
        }
        let mut body_rows = Vec::with_capacity(rows);
        for _ in 0..rows {
            let mut r = Vec::with_capacity(cols);
            for _ in 0..cols {
                let ctok = self.next_tok();
                if omitted {
                    self.truth.omitted_sentinels.push(ctok.clone());
                } else {
                    self.truth.table_cell_sentinels.push(ctok.clone());
                }
                r.push(format!("**{ctok}**"));
            }
            body_rows.push(r);
        }
        self.blocks.push((
            BlockData::Table {
                headers,
                rows: body_rows,
                raw_edit: None,
            },
            omitted,
        ));
    }

    fn push_local_image(&mut self, slot: u8, has_alt: bool, omitted: bool) {
        if !omitted {
            self.truth.local_image_slots.insert(slot);
        }
        let alt = if has_alt {
            let tok = self.next_tok();
            self.record_sentinel(tok.clone(), omitted, false);
            format!("LocalPic {tok}")
        } else {
            String::new()
        };
        self.blocks.push((
            BlockData::Image {
                alt,
                path: format!("img_{slot}.png"),
                raw_edit: None,
            },
            omitted,
        ));
    }

    fn push_remote_image(&mut self, idx: usize, has_alt: bool, omitted: bool) {
        let url = format!("https://cdn.example.test/remote-{idx}.png");
        let alt = if has_alt {
            let tok = self.next_tok();
            self.record_sentinel(tok.clone(), omitted, false);
            format!("RemotePic {tok}")
        } else {
            String::new()
        };
        if omitted {
            self.truth.omitted_sentinels.push(url.clone());
        } else {
            self.truth.remote_images.push((url.clone(), alt.clone()));
        }
        self.blocks.push((
            BlockData::Image {
                alt,
                path: url,
                raw_edit: None,
            },
            omitted,
        ));
    }

    fn push_video(&mut self, idx: usize, has_caption: bool, omitted: bool) {
        let url = format!("https://video.example.test/clip-{idx}.mp4");
        let caption = if has_caption {
            let tok = self.next_tok();
            if !omitted {
                self.truth.video_captions.push(tok.clone());
            }
            self.record_sentinel(tok.clone(), omitted, false);
            format!("Clip {tok}")
        } else {
            String::new()
        };
        if omitted {
            self.truth.omitted_sentinels.push(url.clone());
        } else {
            self.truth.video_urls.push(url.clone());
        }
        self.blocks.push((
            BlockData::Video {
                caption,
                path: url,
                raw_edit: None,
            },
            omitted,
        ));
    }
}

fn build_buffer_and_truth(spec: &GenPublishDoc) -> (DocumentBuffer, ExpectedTruth) {
    let mut b = DocBuilder::new();
    let mut meta_title_trimmed: Option<String> = None;

    if spec.has_metadata {
        let mut meta = DocumentMetadata::default();
        if let Some(ref t) = spec.meta_title {
            meta.title = t.clone();
            meta_title_trimmed = Some(t.clone());
        }
        if let Some(ref d) = spec.meta_desc {
            meta.subtitle = d.clone();
            b.truth.expected_desc = Some(d.clone());
        }
        if !spec.meta_tags.is_empty() {
            meta.keywords = spec.meta_tags.join(", ");
            let mut seen = BTreeSet::new();
            for tag in &spec.meta_tags {
                if seen.insert(tag.to_lowercase()) {
                    b.truth.expected_tags.push(tag.clone());
                }
            }
        }
        b.blocks
            .push((BlockData::DocumentMetadata(Box::new(meta)), false));
    }

    for (idx, item) in spec.blocks.iter().enumerate() {
        b.push_block(idx, item);
    }

    if spec.referenced_footnotes > 0 {
        let mut refs_line = String::from("References");
        for n in 1..=spec.referenced_footnotes {
            refs_line.push_str(&format!(" note[^fn{n}]"));
        }
        b.blocks.push((BlockData::text(refs_line), false));
        for n in 1..=spec.referenced_footnotes {
            let tok = b.next_tok();
            let label = format!("fn{n}");
            b.truth
                .referenced_fn_sentinels
                .push((label.clone(), tok.clone()));
            let body = if n == 1 && spec.nested_footnote {
                format!("Footnote {tok} also see[^fn_nested].")
            } else {
                format!("Footnote {tok} detail.")
            };
            b.blocks
                .push((BlockData::text(format!("[^{label}]: {body}")), false));
        }
        if spec.nested_footnote {
            let ntok = b.next_tok();
            b.truth
                .referenced_fn_sentinels
                .push(("fn_nested".to_owned(), ntok.clone()));
            b.blocks.push((
                BlockData::text(format!("[^fn_nested]: Deep {ntok} detail.")),
                false,
            ));
        }
    }
    match spec.orphan_mode {
        OrphanFootnoteMode::None => {}
        OrphanFootnoteMode::Visible | OrphanFootnoteMode::Omitted => {
            let omit = matches!(spec.orphan_mode, OrphanFootnoteMode::Omitted);
            let otok = b.next_tok();
            if omit {
                b.truth.omitted_sentinels.push(otok.clone());
            } else {
                b.truth.orphan_fn_sentinel = Some(("orphan".to_owned(), otok.clone()));
            }
            b.blocks.push((
                BlockData::text(format!("[^orphan]: Orphan {otok} detail.")),
                omit,
            ));
        }
    }

    b.truth.expected_title = meta_title_trimmed
        .or(b.first_visible_heading)
        .unwrap_or_else(|| "Fallback Essay".to_owned());

    let raw_datas: Vec<BlockData> = b.blocks.iter().map(|(d, _)| d.clone()).collect();
    let mut buf = DocumentBuffer::from_blocks(raw_datas);
    for (idx, (_, omitted)) in b.blocks.iter().enumerate() {
        if *omitted {
            let _ = buf.set_block_flag(idx, folio_core::BlockFlags::OMITTED, DocPos::ZERO);
        }
    }
    (buf, b.truth)
}

fn tiny_png_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 255, 255, 255]));
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(
        encoder,
        img.as_raw(),
        2,
        2,
        image::ExtendedColorType::Rgba8,
    )
    .expect("encode tiny png");
    out
}

fn build_synthetic_media_maps(
    doc: &CommonPublishDoc,
) -> (
    UploadedBlobMap,
    LoadedLocalImageMap,
    BTreeMap<usize, RasterizedBlockImage>,
) {
    let png = tiny_png_bytes();
    let mut blobs = UploadedBlobMap::new();
    let mut loaded_local = LoadedLocalImageMap::new();

    for (idx, path) in doc.local_images.iter().enumerate() {
        let cid = format!("bafycrosspbt{idx:04}");
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("img.png")
            .to_owned();
        blobs.insert(
            path.clone(),
            UploadedBlobInfo {
                blob: BlobRef {
                    kind: "blob".to_owned(),
                    link: BlobLink { cid },
                    mime_type: "image/png".to_owned(),
                    size: png.len() as u64,
                },
                width: 2,
                height: 2,
            },
        );
        loaded_local.insert(
            path.clone(),
            LoadedLocalImage {
                filename,
                mime_type: "image/png",
                width: 2,
                height: 2,
                bytes: png.clone(),
            },
        );
    }

    let rasterized: BTreeMap<usize, RasterizedBlockImage> =
        substack_blocks_requiring_rasterization(doc)
            .into_iter()
            .map(|idx| {
                (
                    idx,
                    RasterizedBlockImage {
                        png_bytes: png.clone(),
                        width: 640,
                        height: 200,
                    },
                )
            })
            .collect();

    (blobs, loaded_local, rasterized)
}

fn collect_all_json_strings<'a>(val: &'a Value, out: &mut Vec<&'a str>) {
    match val {
        Value::String(s) => out.push(s.as_str()),
        Value::Array(arr) => {
            for item in arr {
                collect_all_json_strings(item, out);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                collect_all_json_strings(v, out);
            }
        }
        _ => {}
    }
}

fn collect_prosemirror_nodes<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(node);
    if let Some(arr) = node.get("content").and_then(Value::as_array) {
        for child in arr {
            collect_prosemirror_nodes(child, out);
        }
    }
}

fn collect_block_wire_facets(
    plain: &str,
    facets: &[Value],
    expected_ns: &str,
    observed: &mut Vec<(String, ExpectedFormatKind)>,
) {
    for facet in facets {
        assert_eq!(facet["$type"], expected_ns);
        let start = facet["index"]["byteStart"].as_u64().expect("byteStart") as usize;
        let end = facet["index"]["byteEnd"].as_u64().expect("byteEnd") as usize;
        assert!(
            start < end && end <= plain.len(),
            "bad facet bounds {start}..{end} on {plain:?}"
        );
        assert!(plain.is_char_boundary(start) && plain.is_char_boundary(end));
        let slice = &plain[start..end];
        let features = facet["features"].as_array().expect("features array");
        assert!(!features.is_empty(), "empty features array forbidden");
        for feat in features {
            let ftype = feat["$type"].as_str().expect("feature $type");
            if let Some(kind) = decode_wire_feature(ftype, expected_ns, feat) {
                observed.push((slice.to_owned(), kind));
            }
        }
    }
}

fn collect_and_verify_wire_facets(
    val: &Value,
    expected_ns: &str,
    observed: &mut Vec<(String, ExpectedFormatKind)>,
) {
    match val {
        Value::Object(map) => {
            if let (Some(Value::String(plain)), Some(Value::Array(facets))) =
                (map.get("plaintext"), map.get("facets"))
            {
                collect_block_wire_facets(plain, facets, expected_ns, observed);
            }
            for v in map.values() {
                collect_and_verify_wire_facets(v, expected_ns, observed);
            }
        }
        Value::Array(arr) => {
            for item in arr {
                collect_and_verify_wire_facets(item, expected_ns, observed);
            }
        }
        _ => {}
    }
}

fn decode_wire_feature(ftype: &str, ns: &str, feat: &Value) -> Option<ExpectedFormatKind> {
    let suffix = ftype.strip_prefix(ns)?;
    match suffix {
        "#bold" => Some(ExpectedFormatKind::Bold),
        "#italic" => Some(ExpectedFormatKind::Italic),
        "#strikethrough" => Some(ExpectedFormatKind::Strike),
        "#underline" => Some(ExpectedFormatKind::Underline),
        "#code" => Some(ExpectedFormatKind::Code),
        "#link" => feat["uri"]
            .as_str()
            .map(|u| ExpectedFormatKind::Link(u.to_owned())),
        _ => None,
    }
}

fn assert_subsequence_order(haystack: &str, needles: &[String], format_name: &str) {
    let mut cursor = 0usize;
    for needle in needles {
        let Some(pos) = haystack[cursor..].find(needle.as_str()) else {
            panic!("{format_name} lost or reordered sentinel {needle:?} after offset {cursor}");
        };
        cursor += pos + needle.len();
    }
}

fn assert_metadata_record_matches_truth(record: &Value, truth: &ExpectedTruth, desc_field: &str) {
    assert_eq!(record["title"].as_str(), Some(truth.expected_title.as_str()));
    assert_eq!(
        record.get(desc_field).and_then(Value::as_str),
        truth.expected_desc.as_deref()
    );
    let actual_tags: Vec<&str> = record
        .get("tags")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let expected_tags: Vec<&str> = truth.expected_tags.iter().map(String::as_str).collect();
    assert_eq!(actual_tags, expected_tags);
}

fn assert_atproto_structure(format: PublicationFormat, content: &Value, truth: &ExpectedTruth) {
    let blocks: Vec<&Value> = match format {
        PublicationFormat::Leaflet => content["pages"][0]["blocks"]
            .as_array()
            .expect("leaflet blocks")
            .iter()
            .map(|w| &w["block"])
            .collect(),
        PublicationFormat::Offprint | PublicationFormat::Pckt => content["items"]
            .as_array()
            .expect("items")
            .iter()
            .collect(),
        _ => unreachable!(),
    };

    let (heading_ty, hr_ty, ol_ty, ul_ty, task_ty, list_children_key) = match format {
        PublicationFormat::Leaflet => (
            "pub.leaflet.blocks.header",
            "pub.leaflet.blocks.horizontalRule",
            "pub.leaflet.blocks.orderedList",
            "pub.leaflet.blocks.unorderedList",
            "pub.leaflet.blocks.unorderedList",
            "children",
        ),
        PublicationFormat::Offprint => (
            "app.offprint.block.heading",
            "app.offprint.block.horizontalRule",
            "app.offprint.block.orderedList",
            "app.offprint.block.bulletList",
            "app.offprint.block.taskList",
            "children",
        ),
        PublicationFormat::Pckt => (
            "blog.pckt.block.heading",
            "blog.pckt.block.horizontalRule",
            "blog.pckt.block.orderedList",
            "blog.pckt.block.bulletList",
            "blog.pckt.block.taskList",
            "content",
        ),
        _ => unreachable!(),
    };

    let levels: Vec<u8> = blocks
        .iter()
        .filter(|b| b["$type"] == heading_ty)
        .map(|b| b["level"].as_u64().expect("heading level") as u8)
        .collect();
    let expected_levels: Vec<u8> = if format == PublicationFormat::Offprint {
        truth.heading_levels.iter().map(|l| (*l).clamp(1, 3)).collect()
    } else {
        truth.heading_levels.clone()
    };
    assert_eq!(levels, expected_levels, "{format:?} heading level mismatch");

    let hr_count = blocks.iter().filter(|b| b["$type"] == hr_ty).count();
    assert_eq!(hr_count, truth.expected_dividers, "{format:?} divider count mismatch");

    let ordered_count: usize = blocks
        .iter()
        .filter(|b| b["$type"] == ol_ty)
        .map(|b| b[list_children_key].as_array().map_or(0, Vec::len))
        .sum();
    assert_eq!(
        ordered_count, truth.expected_ordered_items,
        "{format:?} ordered list item count mismatch"
    );

    let mut bullet_count = 0usize;
    let mut task_checked = Vec::new();
    for blk in &blocks {
        let ty = blk["$type"].as_str().unwrap_or("");
        if ty == ul_ty || ty == task_ty {
            for item in blk[list_children_key].as_array().into_iter().flatten() {
                if let Some(c) = item.get("checked").and_then(Value::as_bool) {
                    task_checked.push(c);
                } else {
                    bullet_count += 1;
                }
            }
        }
    }
    assert_eq!(
        bullet_count, truth.expected_bullet_items,
        "{format:?} bullet item count mismatch"
    );
    assert_eq!(
        task_checked, truth.expected_task_checked,
        "{format:?} task checked sequence mismatch"
    );
}

fn assert_atproto_structured_preserves_truth(
    format: PublicationFormat,
    content: &Value,
    truth: &ExpectedTruth,
    blobs: &UploadedBlobMap,
) {
    let name = format!("{format:?}");
    let facet_ns = match format {
        PublicationFormat::Leaflet => "pub.leaflet.richtext.facet",
        PublicationFormat::Offprint => "app.offprint.richtext.facet",
        PublicationFormat::Pckt => "blog.pckt.richtext.facet",
        _ => unreachable!(),
    };
    let mut observed_facets = Vec::new();
    collect_and_verify_wire_facets(content, facet_ns, &mut observed_facets);
    assert_atproto_structure(format, content, truth);

    for (tok, expected_kind) in &truth.formatted_spans {
        assert!(
            observed_facets
                .iter()
                .any(|(slice, kind)| slice.contains(tok.as_str()) && kind == expected_kind),
            "{name} dropped inline format {expected_kind:?} for {tok:?}"
        );
    }

    let mut all_strings = Vec::new();
    collect_all_json_strings(content, &mut all_strings);
    let joined = all_strings.join("\n");

    assert_common_text_truth(&name, &joined, truth, blobs, true);
    for kind in &truth.callout_kinds {
        assert!(
            joined.contains(kind.label()),
            "{name} dropped callout label {}",
            kind.label()
        );
    }
    for tex in &truth.long_math_texs {
        assert!(joined.contains(tex), "{name} dropped long display math");
    }
    for (lang, _) in &truth.code_bodies {
        if let Some(l) = lang {
            assert!(joined.contains(l), "{name} dropped code language {l:?}");
        }
    }
}

fn assert_common_text_truth(
    format_name: &str,
    joined: &str,
    truth: &ExpectedTruth,
    blobs: &UploadedBlobMap,
    check_table_cells: bool,
) {
    for omitted in &truth.omitted_sentinels {
        assert!(
            !joined.contains(omitted),
            "{format_name} leaked omitted sentinel {omitted}"
        );
    }
    assert!(
        !joined.contains("<!-- folio:"),
        "{format_name} leaked internal folio comment"
    );
    for tok in &truth.all_visible_sentinels {
        assert!(joined.contains(tok), "{format_name} dropped visible sentinel {tok}");
    }
    assert_subsequence_order(joined, &truth.ordered_prose_sentinels, format_name);
    if check_table_cells {
        for tok in &truth.table_cell_sentinels {
            assert!(joined.contains(tok), "{format_name} dropped table cell {tok}");
        }
    }
    for (_, body) in &truth.code_bodies {
        assert!(joined.contains(body), "{format_name} dropped code body {body:?}");
    }
    for tex in &truth.short_math_texs {
        assert!(joined.contains(tex), "{format_name} dropped display math {tex:?}");
    }
    assert_media_and_footnote_truth(format_name, joined, truth, blobs);
}

fn assert_media_and_footnote_truth(
    format_name: &str,
    joined: &str,
    truth: &ExpectedTruth,
    blobs: &UploadedBlobMap,
) {
    for url in &truth.link_urls {
        assert!(joined.contains(url), "{format_name} dropped link URL {url:?}");
    }
    for (url, alt) in &truth.remote_images {
        assert!(joined.contains(url), "{format_name} dropped remote image URL {url:?}");
        if !alt.is_empty() {
            assert!(joined.contains(alt), "{format_name} dropped remote image alt {alt:?}");
        }
    }
    for uploaded in blobs.values() {
        assert!(
            joined.contains(&uploaded.blob.link.cid),
            "{format_name} dropped local image blob CID {}",
            uploaded.blob.link.cid
        );
    }
    for url in &truth.video_urls {
        assert!(joined.contains(url), "{format_name} dropped video URL {url:?}");
    }
    for cap in &truth.video_captions {
        assert!(joined.contains(cap), "{format_name} dropped video caption {cap:?}");
    }
    for (_, tok) in &truth.referenced_fn_sentinels {
        assert!(joined.contains(tok), "{format_name} dropped referenced footnote {tok:?}");
    }
    if let Some((_, otok)) = &truth.orphan_fn_sentinel {
        assert!(joined.contains(otok), "{format_name} dropped orphan footnote {otok:?}");
    }
}

fn assert_markdown_format_preserves_truth(
    format_name: &str,
    markdown: &str,
    truth: &ExpectedTruth,
    blobs: &UploadedBlobMap,
) {
    assert_common_text_truth(format_name, markdown, truth, blobs, true);
    for kind in &truth.callout_kinds {
        let tag = format!("[!{}]", kind.gfm_tag());
        assert!(
            markdown.contains(&tag),
            "{format_name} dropped GFM callout tag {tag}"
        );
    }
    for tex in &truth.long_math_texs {
        assert!(markdown.contains(tex), "{format_name} dropped long display math");
    }
    if truth.has_literal_image_in_code {
        assert!(
            markdown.contains(CODE_LITERAL_IMAGE_TEXT),
            "{format_name} rewrote literal image syntax inside a fenced code block"
        );
    }
}

fn decode_prosemirror_mark(m: &Value) -> Option<ExpectedFormatKind> {
    match m["type"].as_str()? {
        "strong" => Some(ExpectedFormatKind::Bold),
        "em" => Some(ExpectedFormatKind::Italic),
        "strikethrough" => Some(ExpectedFormatKind::Strike),
        "code" => Some(ExpectedFormatKind::Code),
        "link" => m["attrs"]["href"]
            .as_str()
            .map(|href| ExpectedFormatKind::Link(href.to_owned())),
        _ => None,
    }
}

fn collect_text_node_marks(node: &Value, observed_marks: &mut Vec<(String, ExpectedFormatKind)>) {
    let text = node.get("text").and_then(Value::as_str).unwrap_or("");
    assert!(!text.is_empty(), "empty text node forbidden in ProseMirror: {node}");
    let Some(marks) = node.get("marks").and_then(Value::as_array) else {
        return;
    };
    if marks.iter().any(|m| m["type"] == "code") {
        assert_eq!(marks.len(), 1, "code mark must exclude all other marks: {node}");
    }
    for m in marks {
        if let Some(kind) = decode_prosemirror_mark(m) {
            observed_marks.push((text.to_owned(), kind));
        }
    }
}

fn assert_prosemirror_schema_and_marks(nodes: &[&Value], truth: &ExpectedTruth) {
    let mut observed_marks: Vec<(String, ExpectedFormatKind)> = Vec::new();
    for node in nodes {
        let ntype = node.get("type").and_then(Value::as_str).unwrap_or("");
        if ntype == "text" {
            collect_text_node_marks(node, &mut observed_marks);
        }
        if let Some(arr) = node.get("content").and_then(Value::as_array) {
            assert!(!arr.is_empty(), "empty content array forbidden in ProseMirror: {node}");
        }
        if ntype == "latex_block" {
            assert!(
                node["attrs"].get("persistentExpression").is_some()
                    && node["attrs"].get("latex").is_none(),
                "latex_block must use attrs.persistentExpression: {node}"
            );
        }
        if ntype == "ordered_list" {
            assert!(
                node["attrs"]["order"].as_u64().is_some_and(|o| o >= 1)
                    && node["attrs"].get("start").is_none(),
                "ordered_list must use attrs.order >= 1: {node}"
            );
        }
    }

    for (tok, expected_kind) in &truth.formatted_spans {
        if *expected_kind == ExpectedFormatKind::Underline {
            continue;
        }
        assert!(
            observed_marks
                .iter()
                .any(|(text, kind)| text.contains(tok.as_str()) && kind == expected_kind),
            "Substack dropped ProseMirror mark {expected_kind:?} for {tok:?}"
        );
    }
}

fn assert_substack_lists_and_headings(nodes: &[&Value], truth: &ExpectedTruth) {
    let levels: Vec<u8> = nodes
        .iter()
        .filter(|n| n["type"] == "heading")
        .map(|n| n["attrs"]["level"].as_u64().expect("heading level") as u8)
        .collect();
    assert_eq!(levels, truth.heading_levels, "Substack heading level mismatch");

    let ordered_items: usize = nodes
        .iter()
        .filter(|n| n["type"] == "ordered_list")
        .map(|n| n["content"].as_array().map_or(0, Vec::len))
        .sum();
    assert_eq!(ordered_items, truth.expected_ordered_items, "Substack ordered items mismatch");

    let mut observed_tasks = Vec::new();
    let mut observed_bullets = 0usize;
    for list in nodes.iter().filter(|n| n["type"] == "bullet_list") {
        for item in list["content"].as_array().into_iter().flatten() {
            let first_text = item["content"][0]["content"][0]["text"]
                .as_str()
                .unwrap_or("");
            if first_text == "☑ " {
                observed_tasks.push(true);
            } else if first_text == "☐ " {
                observed_tasks.push(false);
            } else {
                observed_bullets += 1;
            }
        }
    }
    assert_eq!(observed_bullets, truth.expected_bullet_items, "Substack bullet items mismatch");
    assert_eq!(observed_tasks, truth.expected_task_checked, "Substack task checkboxes mismatch");
}

fn assert_substack_prosemirror_preserves_truth(
    common: &CommonPublishDoc,
    doc_val: &Value,
    images: &[folio_integrations::substack::SubstackImagePayload],
    notice: folio_integrations::substack::SubstackConversionNotice,
    truth: &ExpectedTruth,
) {
    assert_eq!(doc_val["type"], "doc");
    assert_eq!(doc_val["attrs"]["schemaVersion"], "v1");
    assert_eq!(analyze_substack_conversions(common), notice);
    assert_eq!(notice.rasterized_table_count, truth.table_count);
    assert_eq!(notice.rasterized_math_count, truth.long_math_texs.len());

    let mut nodes = Vec::new();
    collect_prosemirror_nodes(doc_val, &mut nodes);
    assert_prosemirror_schema_and_marks(&nodes, truth);
    assert_substack_lists_and_headings(&nodes, truth);

    let mut all_strings = Vec::new();
    collect_all_json_strings(doc_val, &mut all_strings);
    let joined = all_strings.join("\n");
    assert_common_text_truth("Substack", &joined, truth, &UploadedBlobMap::new(), false);

    for kind in &truth.callout_kinds {
        assert!(joined.contains(kind.label()), "Substack dropped callout label {}", kind.label());
    }
    for (lang, _) in &truth.code_bodies {
        if let Some(l) = lang {
            assert!(joined.contains(l), "Substack dropped code language {l:?}");
        }
    }
    for tex in &truth.inline_unicode_math {
        if let InlineMathFallback::Unicode(rendered) = convert_inline_math_for_substack(tex) {
            assert!(joined.contains(&rendered), "Substack dropped Unicode inline math");
        }
    }
    for tex in &truth.inline_complex_math {
        assert!(joined.contains(tex), "Substack dropped code-fallback inline math");
    }
    for htok in &truth.table_header_sentinels {
        assert!(joined.contains(htok), "Substack dropped table header {htok}");
    }

    assert_substack_footnotes_and_uploads(&nodes, images, truth);
}

fn assert_substack_footnotes_and_uploads(
    nodes: &[&Value],
    images: &[folio_integrations::substack::SubstackImagePayload],
    truth: &ExpectedTruth,
) {
    let anchor_nums: BTreeSet<u64> = nodes
        .iter()
        .filter(|n| n["type"] == "footnoteAnchor")
        .filter_map(|n| n["attrs"]["number"].as_u64())
        .collect();
    let def_nums: BTreeSet<u64> = nodes
        .iter()
        .filter(|n| n["type"] == "footnote")
        .filter_map(|n| n["attrs"]["number"].as_u64())
        .collect();
    let expected_fn_nums: BTreeSet<u64> = (1..=truth.referenced_fn_sentinels.len() as u64).collect();
    assert_eq!(anchor_nums, expected_fn_nums, "Substack footnoteAnchor bijection mismatch");
    assert_eq!(def_nums, expected_fn_nums, "Substack footnote definition bijection mismatch");

    let referenced_placeholders: BTreeSet<String> = nodes
        .iter()
        .filter(|n| n["type"] == "image2")
        .filter_map(|n| n["attrs"]["src"].as_str())
        .filter_map(|src| src.strip_prefix("folio-upload://"))
        .map(str::to_owned)
        .collect();
    let queued_placeholders: BTreeSet<String> =
        images.iter().map(|img| img.placeholder_id.clone()).collect();
    assert_eq!(
        referenced_placeholders, queued_placeholders,
        "Substack image placeholder bijection mismatch"
    );
    let expected_uploads =
        truth.local_image_slots.len() + truth.table_count + truth.long_math_texs.len();
    assert_eq!(images.len(), expected_uploads, "Substack queued upload count mismatch");

    let hr_count = nodes.iter().filter(|n| n["type"] == "horizontal_rule").count();
    assert_eq!(hr_count, truth.expected_dividers, "Substack horizontal_rule count mismatch");
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_all_six_publish_drivers_preserve_document_information_without_loss(
        spec in arb_gen_publish_doc(),
    ) {
        let (buf, truth) = build_buffer_and_truth(&spec);
        let doc_dir = PathBuf::from("/virtual/docdir");
        let common = extract_common_publish_doc(&buf.snapshot(), Some(&doc_dir), "Fallback Essay.md");
        assert_eq!(common.local_images.len(), truth.local_image_slots.len());
        for omitted in &truth.omitted_sentinels {
            assert!(!common.text_content.contains(omitted), "textContent leaked omitted {omitted}");
        }
        let (blobs, loaded_local, rasterized) = build_synthetic_media_maps(&common);
        let pds_url = "https://pds.example.test";
        let did = "did:plc:crossformatpbt";

        for (fmt, target) in [
            (PublicationFormat::Leaflet, StandardContentTarget::Leaflet),
            (PublicationFormat::Offprint, StandardContentTarget::Offprint),
            (PublicationFormat::Pckt, StandardContentTarget::Pckt),
        ] {
            let content = encode_content_for_format(fmt, &common, &blobs, pds_url, did);
            assert_atproto_structured_preserves_truth(fmt, &content, &truth, &blobs);
            let record = build_standard_document_record(
                &common,
                &blobs,
                &StandardDocumentBuildArgs {
                    publication_uri: "at://did:plc:crossformatpbt/site.standard.publication/r1",
                    path: "/test",
                    target,
                    published_at: "2026-12-14T00:00:00Z",
                    updated_at: None,
                    pds_url,
                    did,
                },
            );
            assert_metadata_record_matches_truth(&record, &truth, "description");
        }

        let gg = build_greengale_document_record(
            &common,
            &blobs,
            &GreenGaleDocumentBuildArgs {
                publication_url: "https://greengale.example.test",
                path: "/posts/test",
                published_at: "2026-12-14T00:00:00Z",
                pds_url,
                did,
            },
        );
        assert_metadata_record_matches_truth(&gg, &truth, "subtitle");
        let gg_md = gg["content"].as_str().expect("GreenGale markdown content");
        assert_markdown_format_preserves_truth("GreenGale", gg_md, &truth, &blobs);
        if !common.local_images.is_empty() {
            assert_eq!(
                gg["blobs"].as_array().map(Vec::len),
                Some(common.local_images.len()),
                "GreenGale blobs manifest must match deduplicated local images"
            );
        }

        let markpub_rec = build_standard_document_record(
            &common,
            &blobs,
            &StandardDocumentBuildArgs {
                publication_uri: "at://did:plc:crossformatpbt/site.standard.publication/r1",
                path: "/test",
                target: StandardContentTarget::Markpub,
                published_at: "2026-12-14T00:00:00Z",
                updated_at: None,
                pds_url,
                did,
            },
        );
        assert_metadata_record_matches_truth(&markpub_rec, &truth, "description");
        let mp_md = markpub_rec["content"]["text"]["markdown"]
            .as_str()
            .expect("Markpub markdown content");
        assert_markdown_format_preserves_truth("Markpub", mp_md, &truth, &blobs);

        let (pm_doc, pm_images, pm_notice) =
            encode_substack_prosemirror(&common, &loaded_local, &rasterized)
                .expect("encode_substack_prosemirror must succeed");
        assert_substack_prosemirror_preserves_truth(&common, &pm_doc, &pm_images, pm_notice, &truth);
    }

    #[test]
    fn pbt_structural_edge_cases_never_lose_information_across_six_drivers(
        yaml_key in prop_oneof![Just("title"), Just("author"), Just("date"), Just("note")],
        sentinel_num in 0u32..1000,
        all_omitted in any::<bool>(),
        duplicate_fn_ref in any::<bool>(),
        undefined_fn_ref in any::<bool>(),
        spaced_image_path in any::<bool>(),
        bracketed_alt in any::<bool>(),
    ) {
        let yaml_tok = format!("YAMLTOK{sentinel_num:04}");
        let img_tok = format!("IMGTOK{sentinel_num:04}");
        let fn_tok = format!("FNTOK{sentinel_num:04}");
        let undef_label = format!("missing{sentinel_num}");
        let img_path = if spaced_image_path {
            "sub dir/fig 0.png"
        } else {
            "fig_0.png"
        };
        let img_alt = if bracketed_alt {
            format!("Fig [1] ({img_tok})")
        } else {
            format!("Plain {img_tok}")
        };

        let mut blocks = vec![
            BlockData::Divider,
            BlockData::text(format!("{yaml_key}: {yaml_tok}")),
            BlockData::Divider,
            BlockData::Image {
                alt: img_alt.clone(),
                path: img_path.to_owned(),
                raw_edit: None,
            },
        ];
        if duplicate_fn_ref {
            blocks.push(BlockData::text("First[^f1] and second[^f1]."));
            blocks.push(BlockData::text(format!("[^f1]: Footnote body {fn_tok}.")));
        }
        if undefined_fn_ref {
            blocks.push(BlockData::text(format!("Dangling [^{undef_label}] ref.")));
        }

        let mut buf = DocumentBuffer::from_blocks(blocks);
        if all_omitted {
            for idx in 0..buf.block_count() {
                let _ = buf.set_block_flag(idx, folio_core::BlockFlags::OMITTED, DocPos::ZERO);
            }
        }

        let doc_dir = PathBuf::from("/virtual/docdir");
        let common = extract_common_publish_doc(&buf.snapshot(), Some(&doc_dir), "Edge.md");
        let (blobs, loaded_local, rasterized) = build_synthetic_media_maps(&common);
        let pds_url = "https://pds.example.test";
        let did = "did:plc:edgepbt";

        let gg = build_greengale_document_record(
            &common,
            &blobs,
            &GreenGaleDocumentBuildArgs {
                publication_url: "https://greengale.example.test",
                path: "/posts/edge",
                published_at: "2026-12-14T00:00:00Z",
                pds_url,
                did,
            },
        );
        let gg_md = gg["content"].as_str().expect("GreenGale markdown");
        let mp_rec = build_standard_document_record(
            &common,
            &blobs,
            &StandardDocumentBuildArgs {
                publication_uri: "at://did:plc:edgepbt/site.standard.publication/r1",
                path: "/edge",
                target: StandardContentTarget::Markpub,
                published_at: "2026-12-14T00:00:00Z",
                updated_at: None,
                pds_url,
                did,
            },
        );
        let mp_md = mp_rec["content"]["text"]["markdown"]
            .as_str()
            .expect("Markpub markdown");

        let (pm_doc, pm_images, _) =
            encode_substack_prosemirror(&common, &loaded_local, &rasterized)
                .expect("Substack ProseMirror must handle edge case without error");
        assert_eq!(pm_doc["type"], "doc");
        assert!(
            pm_doc["content"].as_array().is_some_and(|a| !a.is_empty()),
            "ProseMirror doc.content must never be empty"
        );

        let mut outputs: Vec<(&str, String)> = vec![
            ("GreenGale", gg_md.to_owned()),
            ("Markpub", mp_md.to_owned()),
        ];
        for fmt in [
            PublicationFormat::Leaflet,
            PublicationFormat::Offprint,
            PublicationFormat::Pckt,
        ] {
            let val = encode_content_for_format(fmt, &common, &blobs, pds_url, did);
            let mut strs = Vec::new();
            collect_all_json_strings(&val, &mut strs);
            outputs.push((
                match fmt {
                    PublicationFormat::Leaflet => "Leaflet",
                    PublicationFormat::Offprint => "Offprint",
                    PublicationFormat::Pckt => "Pckt",
                    _ => unreachable!(),
                },
                strs.join("\n"),
            ));
        }
        let mut pm_strs = Vec::new();
        collect_all_json_strings(&pm_doc, &mut pm_strs);
        outputs.push(("Substack", pm_strs.join("\n")));

        if all_omitted {
            assert!(common.local_images.is_empty());
            assert!(pm_images.is_empty());
            for (name, text) in &outputs {
                assert!(!text.contains(&yaml_tok), "{name} leaked omitted {yaml_tok}");
                assert!(!text.contains(&img_tok), "{name} leaked omitted {img_tok}");
                assert!(!text.contains(&fn_tok), "{name} leaked omitted {fn_tok}");
            }
        } else {
            assert_eq!(common.local_images.len(), 1);
            assert_eq!(pm_images.len(), 1);
            let blob_cid = &blobs.values().next().expect("single blob").blob.link.cid;
            for (name, text) in &outputs {
                assert!(
                    text.contains(&yaml_tok),
                    "{name} dropped YAML-like paragraph between dividers ({yaml_key}: {yaml_tok})"
                );
                assert!(
                    text.contains(&img_tok),
                    "{name} dropped image alt token {img_tok}"
                );
                if *name != "Substack" {
                    assert!(
                        text.contains(blob_cid),
                        "{name} failed to link local image blob {blob_cid} for path {img_path:?}"
                    );
                }
                if duplicate_fn_ref {
                    assert!(text.contains(&fn_tok), "{name} dropped duplicate-referenced footnote");
                }
                if undefined_fn_ref {
                    assert!(
                        text.contains(&undef_label),
                        "{name} dropped undefined footnote label {undef_label}"
                    );
                }
            }
        }
    }
}
