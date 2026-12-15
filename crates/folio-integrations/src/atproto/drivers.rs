//! Thin secondary format drivers turning [`CommonPublishDoc`] + [`UploadedBlobMap`] into
//! wire-format JSON for Leaflet, Offprint, Pckt, GreenGale, and Markpub.

use crate::publish::common_doc::{
    is_fence_close, is_remote_url, is_safe_http_url, parse_bracket_paren, parse_fence_open,
    resolve_local_image_path, split_markdown_dest_and_title,
};
use crate::atproto::types::{
    CommonBlock, CommonFacet, CommonListItem, CommonPublishDoc, FacetKind, FacetedText,
    ImageSource, PublicationFormat, RecordWriteReceipt, UploadedBlobInfo, UploadedBlobMap,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;

const LEAFLET_FACET_NS: &str = "pub.leaflet.richtext.facet";
const OFFPRINT_FACET_NS: &str = "app.offprint.richtext.facet";
const PCKT_FACET_NS: &str = "blog.pckt.richtext.facet";

/// Encodes the open-union `content` object for `Leaflet`, `Offprint`, `Pckt`, or `Markpub`.
#[must_use]
pub fn encode_content_for_format(
    format: PublicationFormat,
    doc: &CommonPublishDoc,
    blobs: &UploadedBlobMap,
    pds_url: &str,
    did: &str,
) -> Value {
    match format {
        PublicationFormat::Leaflet => encode_leaflet_content(doc, blobs),
        PublicationFormat::Offprint => encode_offprint_content(doc, blobs),
        PublicationFormat::Pckt => encode_pckt_content(doc, blobs),
        PublicationFormat::GreenGale | PublicationFormat::Markpub => {
            encode_markpub_content(doc, blobs, pds_url, did)
        }
    }
}

/// Parameters for assembling one `app.greengale.document` record payload.
#[derive(Debug, Clone)]
pub struct GreenGaleDocumentBuildArgs<'a> {
    pub publication_url: &'a str,
    pub path: &'a str,
    pub published_at: &'a str,
    pub pds_url: &'a str,
    pub did: &'a str,
}

/// Builds the companion `app.greengale.document` record JSON for GreenGale dual-publishing.
#[must_use]
pub fn build_greengale_document_record(
    doc: &CommonPublishDoc,
    blobs: &UploadedBlobMap,
    args: &GreenGaleDocumentBuildArgs<'_>,
) -> Value {
    let rewritten_md = rewrite_markdown_local_images(doc, blobs, args.pds_url, args.did);

    let mut record = Map::new();
    record.insert("$type".to_owned(), json!("app.greengale.document"));
    record.insert(
        "url".to_owned(),
        json!(args.publication_url.trim().trim_end_matches('/')),
    );
    record.insert("path".to_owned(), json!(normalize_document_path(args.path)));
    record.insert("title".to_owned(), json!(doc.title));
    record.insert("content".to_owned(), json!(rewritten_md));
    record.insert("publishedAt".to_owned(), json!(args.published_at));
    record.insert("visibility".to_owned(), json!("public"));

    if let Some(subtitle) = doc
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        record.insert("subtitle".to_owned(), json!(subtitle));
    }
    if !doc.tags.is_empty() {
        record.insert("tags".to_owned(), json!(doc.tags));
    }

    let blob_entries = collect_greengale_blobs(doc, blobs);
    if !blob_entries.is_empty() {
        record.insert("blobs".to_owned(), Value::Array(blob_entries));
    }

    Value::Object(record)
}

/// Target content format for one `site.standard.document` record.
#[derive(Debug, Clone, Copy)]
pub enum StandardContentTarget<'a> {
    Leaflet,
    Offprint,
    Pckt,
    Markpub,
    GreenGale(&'a RecordWriteReceipt),
}

/// Parameters for assembling one `site.standard.document` record payload.
#[derive(Debug, Clone)]
pub struct StandardDocumentBuildArgs<'a> {
    pub publication_uri: &'a str,
    pub path: &'a str,
    pub target: StandardContentTarget<'a>,
    pub published_at: &'a str,
    pub updated_at: Option<&'a str>,
    pub pds_url: &'a str,
    pub did: &'a str,
}

/// Builds a complete `site.standard.document` record JSON value ready for `createRecord`/`putRecord`.
#[must_use]
pub fn build_standard_document_record(
    doc: &CommonPublishDoc,
    blobs: &UploadedBlobMap,
    args: &StandardDocumentBuildArgs<'_>,
) -> Value {
    let content = match args.target {
        StandardContentTarget::GreenGale(receipt) => json!({
            "$type": "app.greengale.document#contentRef",
            "uri": receipt.uri,
        }),
        StandardContentTarget::Leaflet => {
            encode_content_for_format(PublicationFormat::Leaflet, doc, blobs, args.pds_url, args.did)
        }
        StandardContentTarget::Offprint => {
            encode_content_for_format(PublicationFormat::Offprint, doc, blobs, args.pds_url, args.did)
        }
        StandardContentTarget::Pckt => {
            encode_content_for_format(PublicationFormat::Pckt, doc, blobs, args.pds_url, args.did)
        }
        StandardContentTarget::Markpub => {
            encode_content_for_format(PublicationFormat::Markpub, doc, blobs, args.pds_url, args.did)
        }
    };

    let mut record = Map::new();
    record.insert("$type".to_owned(), json!("site.standard.document"));
    record.insert(
        "site".to_owned(),
        json!(args.publication_uri.trim().trim_end_matches('/')),
    );
    record.insert("title".to_owned(), json!(doc.title));
    record.insert("path".to_owned(), json!(normalize_document_path(args.path)));
    record.insert("publishedAt".to_owned(), json!(args.published_at));
    record.insert("textContent".to_owned(), json!(doc.text_content));
    record.insert("content".to_owned(), content);

    if let Some(description) = doc
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        record.insert("description".to_owned(), json!(description));
    }
    if !doc.tags.is_empty() {
        record.insert("tags".to_owned(), json!(doc.tags));
    }
    if let Some(updated_at) = args
        .updated_at
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        record.insert("updatedAt".to_owned(), json!(updated_at));
    }

    Value::Object(record)
}

fn normalize_document_path(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        "/".to_owned()
    } else if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    }
}

// ---------------------------------------------------------------------------
// Shared generic facet & rich-text block helpers
// ---------------------------------------------------------------------------

fn encode_facets(facets: &[CommonFacet], facet_ns: &str) -> Vec<Value> {
    let mut grouped: BTreeMap<(usize, usize), Vec<&FacetKind>> = BTreeMap::new();
    for facet in facets {
        if facet.byte_start < facet.byte_end {
            grouped
                .entry((facet.byte_start, facet.byte_end))
                .or_default()
                .push(&facet.kind);
        }
    }

    let byte_slice_type = format!("{facet_ns}#byteSlice");
    grouped
        .into_iter()
        .filter_map(|((byte_start, byte_end), kinds)| {
            let features: Vec<Value> = kinds
                .into_iter()
                .filter_map(|kind| encode_facet_feature(kind, facet_ns))
                .collect();
            (!features.is_empty()).then(|| {
                json!({
                    "$type": facet_ns,
                    "index": {
                        "$type": byte_slice_type,
                        "byteStart": byte_start,
                        "byteEnd": byte_end,
                    },
                    "features": features,
                })
            })
        })
        .collect()
}

fn encode_facet_feature(kind: &FacetKind, facet_ns: &str) -> Option<Value> {
    match kind {
        FacetKind::Bold => Some(json!({ "$type": format!("{facet_ns}#bold") })),
        FacetKind::Italic => Some(json!({ "$type": format!("{facet_ns}#italic") })),
        FacetKind::Underline => Some(json!({ "$type": format!("{facet_ns}#underline") })),
        FacetKind::Code => Some(json!({ "$type": format!("{facet_ns}#code") })),
        FacetKind::Strikethrough => Some(json!({ "$type": format!("{facet_ns}#strikethrough") })),
        FacetKind::Link(uri) => Some(json!({
            "$type": format!("{facet_ns}#link"),
            "uri": uri,
        })),
        FacetKind::InlineMath { .. } | FacetKind::FootnoteRef(_) => None,
    }
}

fn encode_rich_text_block(block_type: &str, text: &FacetedText, facet_ns: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("$type".to_owned(), json!(block_type));
    obj.insert("plaintext".to_owned(), json!(text.plaintext));
    let wire_facets = encode_facets(&text.facets, facet_ns);
    if !wire_facets.is_empty() {
        obj.insert("facets".to_owned(), Value::Array(wire_facets));
    }
    Value::Object(obj)
}

fn encode_heading_block(block_type: &str, level: u8, text: &FacetedText, facet_ns: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("$type".to_owned(), json!(block_type));
    obj.insert("level".to_owned(), json!(level.clamp(1, 6)));
    obj.insert("plaintext".to_owned(), json!(text.plaintext));
    let wire_facets = encode_facets(&text.facets, facet_ns);
    if !wire_facets.is_empty() {
        obj.insert("facets".to_owned(), Value::Array(wire_facets));
    }
    Value::Object(obj)
}

fn encode_code_block(
    block_type: &str,
    code_field: &str,
    language: Option<&str>,
    code: &str,
) -> Value {
    let mut obj = Map::new();
    obj.insert("$type".to_owned(), json!(block_type));
    obj.insert(code_field.to_owned(), json!(code));
    if let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) {
        obj.insert("language".to_owned(), json!(lang));
    }
    Value::Object(obj)
}

struct ListItemStyle {
    item_type: &'static str,
    text_block_type: &'static str,
    facet_ns: &'static str,
    wrap_content_in_array: bool,
    checked_mode: CheckedFieldMode,
}

enum CheckedFieldMode {
    None,
    Optional,
    Required,
}

fn encode_list_items(items: &[CommonListItem], style: &ListItemStyle) -> Vec<Value> {
    items
        .iter()
        .map(|item| {
            let mut obj = Map::new();
            obj.insert("$type".to_owned(), json!(style.item_type));
            match style.checked_mode {
                CheckedFieldMode::None => {}
                CheckedFieldMode::Optional => {
                    if let Some(checked) = item.checked {
                        obj.insert("checked".to_owned(), json!(checked));
                    }
                }
                CheckedFieldMode::Required => {
                    obj.insert("checked".to_owned(), json!(item.checked.unwrap_or(false)));
                }
            }
            let text_val =
                encode_rich_text_block(style.text_block_type, &item.text, style.facet_ns);
            let content = if style.wrap_content_in_array {
                Value::Array(vec![text_val])
            } else {
                text_val
            };
            obj.insert("content".to_owned(), content);
            Value::Object(obj)
        })
        .collect()
}

struct BlobImageStyle {
    image_block_type: &'static str,
    fallback_text_type: &'static str,
    facet_ns: &'static str,
}

fn encode_blob_or_remote_image(
    source: &ImageSource,
    alt: &str,
    blobs: &UploadedBlobMap,
    style: &BlobImageStyle,
) -> Option<Value> {
    match source {
        ImageSource::LocalFile(path) => {
            let uploaded = blobs.get(path)?;
            Some(json!({
                "$type": style.image_block_type,
                "image": uploaded.blob,
                "alt": alt,
                "aspectRatio": aspect_ratio_json(uploaded),
            }))
        }
        ImageSource::RemoteUrl(url) => {
            let trimmed_url = url.trim();
            if !is_safe_http_url(trimmed_url) {
                return None;
            }
            let trimmed_alt = alt.trim();
            let label = if trimmed_alt.is_empty() {
                trimmed_url
            } else {
                trimmed_alt
            };
            let faceted = FacetedText {
                plaintext: label.to_owned(),
                facets: vec![CommonFacet {
                    byte_start: 0,
                    byte_end: label.len(),
                    kind: FacetKind::Link(trimmed_url.to_owned()),
                }],
            };
            Some(encode_rich_text_block(
                style.fallback_text_type,
                &faceted,
                style.facet_ns,
            ))
        }
    }
}

fn aspect_ratio_json(uploaded: &UploadedBlobInfo) -> Value {
    json!({
        "width": uploaded.width.max(1),
        "height": uploaded.height.max(1),
    })
}

fn join_faceted_paragraphs(paragraphs: &[FacetedText]) -> FacetedText {
    let mut plaintext = String::new();
    let mut facets = Vec::new();
    for (idx, para) in paragraphs.iter().enumerate() {
        if idx > 0 {
            plaintext.push_str("\n\n");
        }
        let offset = plaintext.len();
        plaintext.push_str(&para.plaintext);
        for facet in &para.facets {
            facets.push(CommonFacet {
                byte_start: offset + facet.byte_start,
                byte_end: offset + facet.byte_end,
                kind: facet.kind.clone(),
            });
        }
    }
    FacetedText { plaintext, facets }
}

// ---------------------------------------------------------------------------
// 1. Leaflet (`pub.leaflet.content`)
// ---------------------------------------------------------------------------

fn encode_leaflet_content(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) -> Value {
    let blocks: Vec<Value> = doc
        .blocks
        .iter()
        .filter_map(|block| encode_leaflet_block(block, blobs))
        .map(|inner| {
            json!({
                "$type": "pub.leaflet.pages.linearDocument#block",
                "block": inner,
            })
        })
        .collect();

    json!({
        "$type": "pub.leaflet.content",
        "pages": [{
            "$type": "pub.leaflet.pages.linearDocument",
            "blocks": blocks,
        }],
    })
}

fn encode_leaflet_block(block: &CommonBlock, blobs: &UploadedBlobMap) -> Option<Value> {
    match block {
        CommonBlock::Paragraph(ft) => Some(encode_rich_text_block(
            "pub.leaflet.blocks.text",
            ft,
            LEAFLET_FACET_NS,
        )),
        CommonBlock::Heading { level, text } => Some(encode_heading_block(
            "pub.leaflet.blocks.header",
            *level,
            text,
            LEAFLET_FACET_NS,
        )),
        CommonBlock::Blockquote { paragraphs } => {
            let joined = join_faceted_paragraphs(paragraphs);
            Some(encode_rich_text_block(
                "pub.leaflet.blocks.blockquote",
                &joined,
                LEAFLET_FACET_NS,
            ))
        }
        CommonBlock::BulletList { items } | CommonBlock::TaskList { items } => Some(json!({
            "$type": "pub.leaflet.blocks.unorderedList",
            "children": encode_list_items(items, &ListItemStyle {
                item_type: "pub.leaflet.blocks.unorderedList#listItem",
                text_block_type: "pub.leaflet.blocks.text",
                facet_ns: LEAFLET_FACET_NS,
                wrap_content_in_array: false,
                checked_mode: CheckedFieldMode::Optional,
            }),
        })),
        CommonBlock::OrderedList { start, items } => Some(json!({
            "$type": "pub.leaflet.blocks.orderedList",
            "startIndex": (*start).max(1),
            "children": encode_list_items(items, &ListItemStyle {
                item_type: "pub.leaflet.blocks.orderedList#listItem",
                text_block_type: "pub.leaflet.blocks.text",
                facet_ns: LEAFLET_FACET_NS,
                wrap_content_in_array: false,
                checked_mode: CheckedFieldMode::None,
            }),
        })),
        CommonBlock::CodeBlock { language, code } => Some(encode_code_block(
            "pub.leaflet.blocks.code",
            "plaintext",
            language.as_deref(),
            code,
        )),
        CommonBlock::MathBlock { tex } => Some(json!({
            "$type": "pub.leaflet.blocks.math",
            "tex": tex,
        })),
        CommonBlock::Table { headers, rows } => Some(encode_code_block(
            "pub.leaflet.blocks.code",
            "plaintext",
            None,
            &CommonBlock::table_pipe_markdown(headers, rows),
        )),
        CommonBlock::FootnoteDef { label, body } => Some(encode_rich_text_block(
            "pub.leaflet.blocks.text",
            &CommonBlock::footnote_def_paragraph(label, body),
            LEAFLET_FACET_NS,
        )),
        CommonBlock::HorizontalRule => Some(json!({
            "$type": "pub.leaflet.blocks.horizontalRule",
        })),
        CommonBlock::Image { source, alt } => encode_blob_or_remote_image(
            source,
            alt,
            blobs,
            &BlobImageStyle {
                image_block_type: "pub.leaflet.blocks.image",
                fallback_text_type: "pub.leaflet.blocks.text",
                facet_ns: LEAFLET_FACET_NS,
            },
        ),
    }
}

// ---------------------------------------------------------------------------
// 2. Offprint (`app.offprint.content`)
// ---------------------------------------------------------------------------

fn encode_offprint_content(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) -> Value {
    let items: Vec<Value> = doc
        .blocks
        .iter()
        .filter_map(|block| encode_offprint_block(block, blobs))
        .collect();
    json!({
        "$type": "app.offprint.content",
        "items": items,
    })
}

fn encode_offprint_block(block: &CommonBlock, blobs: &UploadedBlobMap) -> Option<Value> {
    match block {
        CommonBlock::Paragraph(ft) => Some(encode_rich_text_block(
            "app.offprint.block.text",
            ft,
            OFFPRINT_FACET_NS,
        )),
        CommonBlock::Heading { level, text } => Some(encode_heading_block(
            "app.offprint.block.heading",
            (*level).clamp(1, 3),
            text,
            OFFPRINT_FACET_NS,
        )),
        CommonBlock::Blockquote { paragraphs } => {
            let content: Vec<Value> = paragraphs
                .iter()
                .map(|p| encode_rich_text_block("app.offprint.block.text", p, OFFPRINT_FACET_NS))
                .collect();
            Some(json!({
                "$type": "app.offprint.block.blockquote",
                "content": content,
            }))
        }
        CommonBlock::BulletList { items } => Some(json!({
            "$type": "app.offprint.block.bulletList",
            "children": encode_list_items(items, &ListItemStyle {
                item_type: "app.offprint.block.bulletList#listItem",
                text_block_type: "app.offprint.block.text",
                facet_ns: OFFPRINT_FACET_NS,
                wrap_content_in_array: false,
                checked_mode: CheckedFieldMode::None,
            }),
        })),
        CommonBlock::OrderedList { start, items } => Some(json!({
            "$type": "app.offprint.block.orderedList",
            "start": (*start).max(1),
            "children": encode_list_items(items, &ListItemStyle {
                item_type: "app.offprint.block.orderedList#listItem",
                text_block_type: "app.offprint.block.text",
                facet_ns: OFFPRINT_FACET_NS,
                wrap_content_in_array: false,
                checked_mode: CheckedFieldMode::None,
            }),
        })),
        CommonBlock::TaskList { items } => Some(json!({
            "$type": "app.offprint.block.taskList",
            "children": encode_list_items(items, &ListItemStyle {
                item_type: "app.offprint.block.taskList#taskItem",
                text_block_type: "app.offprint.block.text",
                facet_ns: OFFPRINT_FACET_NS,
                wrap_content_in_array: false,
                checked_mode: CheckedFieldMode::Required,
            }),
        })),
        CommonBlock::CodeBlock { language, code } => Some(encode_code_block(
            "app.offprint.block.codeBlock",
            "code",
            language.as_deref(),
            code,
        )),
        CommonBlock::MathBlock { tex } => Some(json!({
            "$type": "app.offprint.block.mathBlock",
            "tex": tex,
        })),
        CommonBlock::Table { headers, rows } => Some(encode_code_block(
            "app.offprint.block.codeBlock",
            "code",
            None,
            &CommonBlock::table_pipe_markdown(headers, rows),
        )),
        CommonBlock::FootnoteDef { label, body } => Some(encode_rich_text_block(
            "app.offprint.block.text",
            &CommonBlock::footnote_def_paragraph(label, body),
            OFFPRINT_FACET_NS,
        )),
        CommonBlock::HorizontalRule => Some(json!({
            "$type": "app.offprint.block.horizontalRule",
        })),
        CommonBlock::Image { source, alt } => encode_blob_or_remote_image(
            source,
            alt,
            blobs,
            &BlobImageStyle {
                image_block_type: "app.offprint.block.image",
                fallback_text_type: "app.offprint.block.text",
                facet_ns: OFFPRINT_FACET_NS,
            },
        ),
    }
}

// ---------------------------------------------------------------------------
// 3. Pckt (`blog.pckt.content`)
// ---------------------------------------------------------------------------

fn encode_pckt_content(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) -> Value {
    let items: Vec<Value> = doc
        .blocks
        .iter()
        .filter_map(|block| encode_pckt_block(block, blobs))
        .collect();
    json!({
        "$type": "blog.pckt.content",
        "items": items,
    })
}

fn encode_pckt_block(block: &CommonBlock, blobs: &UploadedBlobMap) -> Option<Value> {
    match block {
        CommonBlock::Paragraph(ft) => Some(encode_rich_text_block(
            "blog.pckt.block.text",
            ft,
            PCKT_FACET_NS,
        )),
        CommonBlock::Heading { level, text } => Some(encode_heading_block(
            "blog.pckt.block.heading",
            *level,
            text,
            PCKT_FACET_NS,
        )),
        CommonBlock::Blockquote { paragraphs } => {
            let content: Vec<Value> = paragraphs
                .iter()
                .map(|p| encode_rich_text_block("blog.pckt.block.text", p, PCKT_FACET_NS))
                .collect();
            Some(json!({
                "$type": "blog.pckt.block.blockquote",
                "content": content,
            }))
        }
        CommonBlock::BulletList { items } => Some(json!({
            "$type": "blog.pckt.block.bulletList",
            "content": encode_list_items(items, &ListItemStyle {
                item_type: "blog.pckt.block.listItem",
                text_block_type: "blog.pckt.block.text",
                facet_ns: PCKT_FACET_NS,
                wrap_content_in_array: true,
                checked_mode: CheckedFieldMode::None,
            }),
        })),
        CommonBlock::OrderedList { start, items } => Some(json!({
            "$type": "blog.pckt.block.orderedList",
            "start": (*start).max(1),
            "content": encode_list_items(items, &ListItemStyle {
                item_type: "blog.pckt.block.listItem",
                text_block_type: "blog.pckt.block.text",
                facet_ns: PCKT_FACET_NS,
                wrap_content_in_array: true,
                checked_mode: CheckedFieldMode::None,
            }),
        })),
        CommonBlock::TaskList { items } => Some(json!({
            "$type": "blog.pckt.block.taskList",
            "content": encode_list_items(items, &ListItemStyle {
                item_type: "blog.pckt.block.taskItem",
                text_block_type: "blog.pckt.block.text",
                facet_ns: PCKT_FACET_NS,
                wrap_content_in_array: true,
                checked_mode: CheckedFieldMode::Required,
            }),
        })),
        CommonBlock::CodeBlock { language, code } => Some(encode_code_block(
            "blog.pckt.block.codeBlock",
            "plaintext",
            language.as_deref(),
            code,
        )),
        CommonBlock::MathBlock { tex } => Some(encode_code_block(
            "blog.pckt.block.codeBlock",
            "plaintext",
            Some("latex"),
            tex,
        )),
        CommonBlock::Table { headers, rows } => Some(encode_code_block(
            "blog.pckt.block.codeBlock",
            "plaintext",
            None,
            &CommonBlock::table_pipe_markdown(headers, rows),
        )),
        CommonBlock::FootnoteDef { label, body } => Some(encode_rich_text_block(
            "blog.pckt.block.text",
            &CommonBlock::footnote_def_paragraph(label, body),
            PCKT_FACET_NS,
        )),
        CommonBlock::HorizontalRule => Some(json!({
            "$type": "blog.pckt.block.horizontalRule",
        })),
        CommonBlock::Image { source, alt } => encode_pckt_image(source, alt, blobs),
    }
}

fn encode_pckt_image(source: &ImageSource, alt: &str, blobs: &UploadedBlobMap) -> Option<Value> {
    let mut attrs = Map::new();
    match source {
        ImageSource::RemoteUrl(url) => {
            let trimmed = url.trim();
            if !is_safe_http_url(trimmed) {
                return None;
            }
            attrs.insert("src".to_owned(), json!(trimmed));
        }
        ImageSource::LocalFile(path) => {
            let uploaded = blobs.get(path)?;
            attrs.insert("src".to_owned(), json!(format!("blob:{}", uploaded.blob.link.cid)));
            attrs.insert("blob".to_owned(), json!(uploaded.blob));
            attrs.insert("aspectRatio".to_owned(), aspect_ratio_json(uploaded));
        }
    }
    if !alt.trim().is_empty() {
        attrs.insert("alt".to_owned(), json!(alt));
    }
    Some(json!({
        "$type": "blog.pckt.block.image",
        "attrs": Value::Object(attrs),
    }))
}

// ---------------------------------------------------------------------------
// 4. GreenGale helpers & 5. Markpub (`at.markpub.markdown`)
// ---------------------------------------------------------------------------

fn collect_greengale_blobs(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) -> Vec<Value> {
    let mut alt_by_path: BTreeMap<&Path, &str> = BTreeMap::new();
    for block in &doc.blocks {
        if let CommonBlock::Image {
            source: ImageSource::LocalFile(path),
            alt,
        } = block
            && !alt.trim().is_empty()
        {
            alt_by_path.entry(path.as_path()).or_insert(alt.as_str());
        }
    }

    let mut entries = Vec::new();
    for path in &doc.local_images {
        let Some(uploaded) = blobs.get(path) else {
            continue;
        };
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image");
        let mut entry = Map::new();
        entry.insert("blobref".to_owned(), json!(uploaded.blob));
        entry.insert("name".to_owned(), json!(name));
        if let Some(&alt) = alt_by_path.get(path.as_path()) {
            entry.insert("alt".to_owned(), json!(alt));
        }
        entries.push(Value::Object(entry));
    }
    entries
}

fn encode_markpub_content(
    doc: &CommonPublishDoc,
    blobs: &UploadedBlobMap,
    pds_url: &str,
    did: &str,
) -> Value {
    let rewritten_md = rewrite_markdown_local_images(doc, blobs, pds_url, did);
    json!({
        "$type": "at.markpub.markdown",
        "flavor": "gfm",
        "text": {
            "$type": "at.markpub.text",
            "markdown": rewritten_md,
        },
    })
}

fn rewrite_markdown_local_images(
    doc: &CommonPublishDoc,
    blobs: &UploadedBlobMap,
    pds_url: &str,
    did: &str,
) -> String {
    let pds_base = pds_url.trim().trim_end_matches('/');
    let did_trimmed = did.trim();
    if blobs.is_empty() || pds_base.is_empty() || did_trimmed.is_empty() {
        return doc.markdown.clone();
    }

    let mut out = String::with_capacity(doc.markdown.len() + 128);
    let mut fence: Option<(u8, usize)> = None;
    for (idx, line) in doc.markdown.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed = line.trim();
        if let Some((ch, len)) = fence {
            out.push_str(line);
            if is_fence_close(trimmed, ch, len) {
                fence = None;
            }
            continue;
        }
        if let Some(opened) = parse_fence_open(trimmed) {
            fence = Some(opened);
            out.push_str(line);
            continue;
        }
        rewrite_markdown_line_images(
            line,
            doc.doc_dir.as_deref(),
            blobs,
            (pds_base, did_trimmed),
            &mut out,
        );
    }
    out
}

fn rewrite_markdown_line_images(
    line: &str,
    doc_dir: Option<&Path>,
    blobs: &UploadedBlobMap,
    blob_origin: (&str, &str),
    out: &mut String,
) {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            let next_start = i + 1;
            let step = line
                .get(next_start..)
                .and_then(|r| r.chars().next())
                .map_or(0, char::len_utf8);
            let end = next_start + step;
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'`' {
            let ticks = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let end = find_closing_backticks(bytes, i + ticks, ticks).unwrap_or(i + ticks);
            out.push_str(&line[i..end]);
            i = end;
            continue;
        }
        if bytes[i] == b'!'
            && bytes.get(i + 1) == Some(&b'[')
            && let Some((alt_range, inner_range, raw_end)) = parse_bracket_paren(line, i + 1)
            && let Some(rewritten) =
                try_rewrite_image_dest(&line[inner_range], doc_dir, blobs, blob_origin)
        {
            out.push_str("![");
            out.push_str(&line[alt_range]);
            out.push_str("](");
            out.push_str(&rewritten);
            out.push(')');
            i = raw_end;
            continue;
        }
        let ch = line[i..].chars().next().expect("valid UTF-8 char");
        out.push(ch);
        i += ch.len_utf8();
    }
}

fn try_rewrite_image_dest(
    raw_inner: &str,
    doc_dir: Option<&Path>,
    blobs: &UploadedBlobMap,
    (pds_base, did): (&str, &str),
) -> Option<String> {
    let (dest, title) = split_markdown_dest_and_title(raw_inner);
    if dest.is_empty() || is_remote_url(dest) {
        return None;
    }
    let resolved = resolve_local_image_path(dest, doc_dir);
    let uploaded = blobs.get(&resolved)?;
    let cid = uploaded.blob.link.cid.as_str();
    if cid.is_empty() || !cid.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let clean_base = pds_base.trim_end_matches('/');
    let mut parsed = url::Url::parse(&format!("{clean_base}/xrpc/com.atproto.sync.getBlob")).ok()?;
    let did_safe_unencoded = !did.is_empty()
        && did
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'-' | b'_'));
    let url = if did_safe_unencoded {
        parsed.set_query(Some(&format!("did={did}&cid={cid}")));
        parsed.to_string()
    } else {
        parsed
            .query_pairs_mut()
            .append_pair("did", did)
            .append_pair("cid", cid);
        parsed.to_string()
    };
    Some(match title {
        Some(t) => format!("{url} {t}"),
        None => url,
    })
}

fn find_closing_backticks(bytes: &[u8], start: usize, expected: usize) -> Option<usize> {
    let mut pos = start;
    while pos < bytes.len() {
        if bytes[pos] != b'`' {
            pos += 1;
            continue;
        }
        let run = bytes[pos..].iter().take_while(|&&b| b == b'`').count();
        if run == expected {
            return Some(pos + run);
        }
        pos += run;
    }
    None
}
