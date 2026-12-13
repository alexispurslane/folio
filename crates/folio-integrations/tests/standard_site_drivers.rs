//! Level 1 BDD scenarios and Level 2 stateless PBTs for ATProto `standard.site` scanning,
//! `CommonPublishDoc` UTF-8 byte-facet extraction, all five format drivers, TID generation,
//! and multi-publication publishing.

use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, CalloutKind,
    DocumentBuffer, DocumentMetadata, PublishedPostLink, ScriptElementKind,
};
use folio_integrations::IntegrationError;
use folio_integrations::atproto::drivers::StandardDocumentBuildArgs;
use folio_integrations::atproto::types::{BlobLink, ListedRecord};
use folio_integrations::atproto::{
    AtprotoRpc, BlobRef, CommonBlock, CommonPublishDoc, FacetKind, ImageSource, PathPattern,
    PublishRequest, PublicationFormat, RecordListPage, RecordWriteReceipt, ScannedPublication,
    UploadedBlobInfo, UploadedBlobMap, build_greengale_document_record,
    build_standard_document_record, encode_content_for_format, extract_common_publish_doc,
    generate_tid, infer_path_pattern, infer_publication_format, publish_to_publications,
    scan_publications,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

// ---------------------------------------------------------------------------
// Deterministic in-memory mock PDS implementing `AtprotoRpc`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedWrite {
    kind: &'static str,
    collection: String,
    rkey: Option<String>,
    record: Value,
}

#[derive(Default)]
struct MockAtprotoRpc {
    did: String,
    list_pages: BTreeMap<(String, Option<String>), Result<RecordListPage, String>>,
    blobs: BTreeMap<String, Result<Vec<u8>, String>>,
    fail_create_for_site: BTreeSet<String>,
    fail_put_for_site: BTreeSet<String>,
    list_calls: Vec<(String, u32, Option<String>)>,
    get_blob_calls: Vec<String>,
    upload_blob_calls: Vec<(Vec<u8>, String)>,
    writes: Vec<RecordedWrite>,
    next_cid: u64,
}

impl MockAtprotoRpc {
    fn new(did: &str) -> Self {
        Self {
            did: did.to_owned(),
            next_cid: 1,
            ..Self::default()
        }
    }

    fn add_page(
        &mut self,
        collection: &str,
        cursor: Option<&str>,
        records: Vec<ListedRecord>,
        next_cursor: Option<&str>,
    ) {
        self.list_pages.insert(
            (collection.to_owned(), cursor.map(str::to_owned)),
            Ok(RecordListPage {
                records,
                cursor: next_cursor.map(str::to_owned),
            }),
        );
    }

    fn add_list_error(&mut self, collection: &str, message: &str) {
        self.list_pages.insert(
            (collection.to_owned(), None),
            Err(message.to_owned()),
        );
    }

    fn alloc_cid(&mut self, prefix: &str) -> String {
        let id = self.next_cid;
        self.next_cid += 1;
        format!("bafy{prefix}{id:06}")
    }
}

impl AtprotoRpc for MockAtprotoRpc {
    fn did(&self) -> &str {
        &self.did
    }

    async fn list_records(
        &mut self,
        collection: &str,
        limit: u32,
        cursor: Option<&str>,
    ) -> Result<RecordListPage, IntegrationError> {
        self.list_calls
            .push((collection.to_owned(), limit, cursor.map(str::to_owned)));
        let key = (collection.to_owned(), cursor.map(str::to_owned));
        match self.list_pages.get(&key) {
            Some(Ok(page)) => Ok(page.clone()),
            Some(Err(msg)) => Err(IntegrationError::Http(msg.clone())),
            None => Ok(RecordListPage {
                records: Vec::new(),
                cursor: None,
            }),
        }
    }

    async fn get_blob(&mut self, cid: &str) -> Result<Vec<u8>, IntegrationError> {
        self.get_blob_calls.push(cid.to_owned());
        match self.blobs.get(cid) {
            Some(Ok(bytes)) => Ok(bytes.clone()),
            Some(Err(msg)) => Err(IntegrationError::Http(msg.clone())),
            None => Err(IntegrationError::Http(format!("missing blob {cid}"))),
        }
    }

    async fn upload_blob(
        &mut self,
        bytes: Vec<u8>,
        mime_type: &str,
    ) -> Result<BlobRef, IntegrationError> {
        let size = bytes.len() as u64;
        self.upload_blob_calls.push((bytes, mime_type.to_owned()));
        let cid = self.alloc_cid("blob");
        Ok(BlobRef {
            kind: "blob".to_owned(),
            link: BlobLink { cid },
            mime_type: mime_type.to_owned(),
            size,
        })
    }

    async fn create_record(
        &mut self,
        collection: &str,
        rkey: Option<&str>,
        record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        if let Some(site) = record.get("site").and_then(Value::as_str)
            && self.fail_create_for_site.contains(site)
        {
            return Err(IntegrationError::Http(format!(
                "simulated createRecord failure for {site}"
            )));
        }
        let resolved_rkey = rkey.map_or_else(|| "auto-rkey".to_owned(), str::to_owned);
        self.writes.push(RecordedWrite {
            kind: "create",
            collection: collection.to_owned(),
            rkey: Some(resolved_rkey.clone()),
            record,
        });
        let cid = self.alloc_cid("rec");
        Ok(RecordWriteReceipt {
            uri: format!("at://{}/{collection}/{resolved_rkey}", self.did),
            cid,
        })
    }

    async fn put_record(
        &mut self,
        collection: &str,
        rkey: &str,
        record: Value,
    ) -> Result<RecordWriteReceipt, IntegrationError> {
        if let Some(site) = record.get("site").and_then(Value::as_str)
            && self.fail_put_for_site.contains(site)
        {
            return Err(IntegrationError::Http(format!(
                "simulated putRecord failure for {site}"
            )));
        }
        self.writes.push(RecordedWrite {
            kind: "put",
            collection: collection.to_owned(),
            rkey: Some(rkey.to_owned()),
            record,
        });
        let cid = self.alloc_cid("put");
        Ok(RecordWriteReceipt {
            uri: format!("at://{}/{collection}/{rkey}", self.did),
            cid,
        })
    }
}

fn make_record(uri: &str, value: Value) -> ListedRecord {
    ListedRecord {
        uri: uri.to_owned(),
        cid: "bafyreitestcid".to_owned(),
        value,
    }
}

fn write_test_png(path: &Path, width: u32, height: u32) {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba([40, 120, 200, 255]));
    img.save_with_format(path, image::ImageFormat::Png)
        .expect("write test png");
}

fn sample_blob(cid: &str, mime: &str, size: u64, width: u32, height: u32) -> UploadedBlobInfo {
    UploadedBlobInfo {
        blob: BlobRef {
            kind: "blob".to_owned(),
            link: BlobLink {
                cid: cid.to_owned(),
            },
            mime_type: mime.to_owned(),
            size,
        },
        width,
        height,
    }
}

fn make_pub(
    rkey: &str,
    name: &str,
    url: &str,
    format: PublicationFormat,
    path_pattern: PathPattern,
) -> ScannedPublication {
    ScannedPublication {
        at_uri: format!("at://did:plc:alice/site.standard.publication/{rkey}"),
        rkey: rkey.to_owned(),
        name: name.to_owned(),
        url: url.to_owned(),
        description: None,
        detected_format: format,
        format_inferred_by_fallback: false,
        path_pattern,
        icon_bytes: None,
        format_override: None,
    }
}

fn assert_wire_facets_valid(content: &Value, expected_ns: &str) {
    let byte_slice_type = format!("{expected_ns}#byteSlice");
    let mut stack = vec![content];
    while let Some(node) = stack.pop() {
        match node {
            Value::Object(map) => {
                if let (Some(Value::String(plaintext)), Some(Value::Array(facets))) =
                    (map.get("plaintext"), map.get("facets"))
                {
                    for facet in facets {
                        assert_one_wire_facet(facet, plaintext, expected_ns, &byte_slice_type);
                    }
                }
                stack.extend(map.values());
            }
            Value::Array(arr) => stack.extend(arr.iter()),
            _ => {}
        }
    }
}

fn assert_one_wire_facet(
    facet: &Value,
    plaintext: &str,
    expected_ns: &str,
    byte_slice_type: &str,
) {
    assert_eq!(
        facet.get("$type").and_then(Value::as_str),
        Some(expected_ns),
        "facet $type must match {expected_ns}"
    );
    let index = facet.get("index").expect("facet index");
    assert_eq!(
        index.get("$type").and_then(Value::as_str),
        Some(byte_slice_type)
    );
    let start = index
        .get("byteStart")
        .and_then(Value::as_u64)
        .expect("byteStart") as usize;
    let end = index
        .get("byteEnd")
        .and_then(Value::as_u64)
        .expect("byteEnd") as usize;
    assert!(
        start < end && end <= plaintext.len(),
        "invalid byte slice {start}..{end} for len {} in {plaintext:?}",
        plaintext.len()
    );
    assert!(
        plaintext.is_char_boundary(start),
        "byteStart {start} not on UTF-8 boundary in {plaintext:?}"
    );
    assert!(
        plaintext.is_char_boundary(end),
        "byteEnd {end} not on UTF-8 boundary in {plaintext:?}"
    );
    let features = facet
        .get("features")
        .and_then(Value::as_array)
        .expect("features array");
    assert!(!features.is_empty(), "facet features must not be empty");
    let prefix = format!("{expected_ns}#");
    for feat in features {
        let ftype = feat
            .get("$type")
            .and_then(Value::as_str)
            .expect("feature $type");
        assert!(
            ftype.starts_with(&prefix),
            "unexpected feature $type {ftype}"
        );
    }
}

// ===========================================================================
// Level 2: Stateless Property-Based Tests
// ===========================================================================

#[derive(Debug, Clone)]
enum InlinePiece {
    Plain(String),
    Bold(String),
    Italic(String),
    BoldItalic(String),
    Code(String),
    Strike(String),
    Link { label: String, url: String },
    LinkedBold { label: String, url: String },
}

fn utf8_atom_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just("hello".to_owned()),
            Just("world".to_owned()),
            Just("café".to_owned()),
            Just("naïve".to_owned()),
            Just("日本語".to_owned()),
            Just("中文".to_owned()),
            Just("🚀".to_owned()),
            Just("✨".to_owned()),
            Just("👨‍👩‍👧‍👦".to_owned()),
            Just("Привет".to_owned()),
        ],
        1..=3,
    )
    .prop_map(|parts| parts.join(" "))
}

fn inline_piece_strategy() -> impl Strategy<Value = InlinePiece> {
    prop_oneof![
        utf8_atom_strategy().prop_map(InlinePiece::Plain),
        utf8_atom_strategy().prop_map(InlinePiece::Bold),
        utf8_atom_strategy().prop_map(InlinePiece::Italic),
        utf8_atom_strategy().prop_map(InlinePiece::BoldItalic),
        utf8_atom_strategy().prop_map(InlinePiece::Code),
        utf8_atom_strategy().prop_map(InlinePiece::Strike),
        (utf8_atom_strategy(), "[a-z]{3,8}").prop_map(|(label, slug)| InlinePiece::Link {
            label,
            url: format!("https://example.com/{slug}"),
        }),
        (utf8_atom_strategy(), "[a-z]{3,8}").prop_map(|(label, slug)| InlinePiece::LinkedBold {
            label,
            url: format!("https://example.org/{slug}"),
        }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_multibyte_utf8_facets_and_all_three_drivers(
        pieces in prop::collection::vec(inline_piece_strategy(), 1..=8),
    ) {
        let mut raw_md = String::new();
        let mut expected_plain = String::new();
        let mut expected_slices: Vec<(usize, usize, FacetKind, String)> = Vec::new();

        for (idx, piece) in pieces.iter().enumerate() {
            if idx > 0 {
                raw_md.push(' ');
                expected_plain.push(' ');
            }
            let start = expected_plain.len();
            match piece {
                InlinePiece::Plain(s) => {
                    raw_md.push_str(s);
                    expected_plain.push_str(s);
                }
                InlinePiece::Bold(s) => {
                    raw_md.push_str(&format!("**{s}**"));
                    expected_plain.push_str(s);
                    expected_slices.push((start, expected_plain.len(), FacetKind::Bold, s.clone()));
                }
                InlinePiece::Italic(s) => {
                    raw_md.push_str(&format!("*{s}*"));
                    expected_plain.push_str(s);
                    expected_slices.push((start, expected_plain.len(), FacetKind::Italic, s.clone()));
                }
                InlinePiece::BoldItalic(s) => {
                    raw_md.push_str(&format!("***{s}***"));
                    expected_plain.push_str(s);
                    expected_slices.push((start, expected_plain.len(), FacetKind::Bold, s.clone()));
                    expected_slices.push((start, expected_plain.len(), FacetKind::Italic, s.clone()));
                }
                InlinePiece::Code(s) => {
                    raw_md.push_str(&format!("`{s}`"));
                    expected_plain.push_str(s);
                    expected_slices.push((start, expected_plain.len(), FacetKind::Code, s.clone()));
                }
                InlinePiece::Strike(s) => {
                    raw_md.push_str(&format!("~~{s}~~"));
                    expected_plain.push_str(s);
                    expected_slices.push((start, expected_plain.len(), FacetKind::Strikethrough, s.clone()));
                }
                InlinePiece::Link { label, url } => {
                    raw_md.push_str(&format!("[{label}]({url})"));
                    expected_plain.push_str(label);
                    expected_slices.push((
                        start,
                        expected_plain.len(),
                        FacetKind::Link(url.clone()),
                        label.clone(),
                    ));
                }
                InlinePiece::LinkedBold { label, url } => {
                    raw_md.push_str(&format!("[**{label}**]({url})"));
                    expected_plain.push_str(label);
                    let end = expected_plain.len();
                    expected_slices.push((start, end, FacetKind::Bold, label.clone()));
                    expected_slices.push((start, end, FacetKind::Link(url.clone()), label.clone()));
                }
            }
        }

        let buf = DocumentBuffer::from_markdown(&raw_md);
        let doc = extract_common_publish_doc(&buf.snapshot(), None, "Fallback");
        prop_assert_eq!(doc.blocks.len(), 1);
        let CommonBlock::Paragraph(ft) = &doc.blocks[0] else {
            prop_assert!(false, "expected paragraph block");
            unreachable!();
        };
        prop_assert_eq!(&ft.plaintext, &expected_plain);

        for facet in &ft.facets {
            prop_assert!(facet.byte_start < facet.byte_end);
            prop_assert!(facet.byte_end <= ft.plaintext.len());
            prop_assert!(ft.plaintext.is_char_boundary(facet.byte_start));
            prop_assert!(ft.plaintext.is_char_boundary(facet.byte_end));
        }

        for (start, end, kind, slice_text) in &expected_slices {
            prop_assert!(
                ft.facets.iter().any(|f| {
                    f.byte_start == *start && f.byte_end == *end && f.kind == *kind
                }),
                "missing expected facet ({start}..{end}, {kind:?}) in {:?}",
                ft.facets
            );
            prop_assert_eq!(&ft.plaintext[*start..*end], slice_text.as_str());
        }

        let empty_blobs = UploadedBlobMap::new();
        for (format, ns) in [
            (PublicationFormat::Leaflet, "pub.leaflet.richtext.facet"),
            (PublicationFormat::Offprint, "app.offprint.richtext.facet"),
            (PublicationFormat::Pckt, "blog.pckt.richtext.facet"),
        ] {
            let encoded = encode_content_for_format(format, &doc, &empty_blobs);
            assert_wire_facets_valid(&encoded, ns);
        }
    }

    #[test]
    fn pbt_text_content_strips_markdown_syntax_and_slug_is_valid(
        heading in "[A-Za-z0-9 ]{1,24}",
        words in prop::collection::vec("[a-z]{2,10}", 2..=8),
    ) {
        let md = format!(
            "# {heading}\n\n**{}** *{}* `{}` ~~{}~~ [{}](https://example.com)\n\n- {}\n- [x] {}",
            words[0],
            words[1],
            words.get(2).map_or("alpha", String::as_str),
            words.get(3).map_or("beta", String::as_str),
            words.get(4).map_or("gamma", String::as_str),
            words.get(5).map_or("delta", String::as_str),
            words.get(6).map_or("epsilon", String::as_str),
        );
        let buf = DocumentBuffer::from_markdown(&md);
        let doc = extract_common_publish_doc(&buf.snapshot(), None, "fallback.md");

        prop_assert!(!doc.text_content.contains("**"));
        prop_assert!(!doc.text_content.contains("~~"));
        prop_assert!(!doc.text_content.contains('`'));
        prop_assert!(!doc.text_content.contains("]("));
        prop_assert!(!doc.text_content.starts_with("# "));
        for w in words.iter().take(7) {
            prop_assert!(
                doc.text_content.contains(w.as_str()),
                "word {w:?} missing from text_content {:?}",
                doc.text_content
            );
        }

        prop_assert!(!doc.slug.is_empty());
        prop_assert!(!doc.slug.starts_with('-'));
        prop_assert!(!doc.slug.ends_with('-'));
        prop_assert!(!doc.slug.contains("--"));
        prop_assert!(
            doc.slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        );
    }

    #[test]
    fn pbt_generate_tid_format_and_strict_monotonicity(count in 2usize..=64) {
        let tids: Vec<String> = (0..count).map(|_| generate_tid()).collect();
        for tid in &tids {
            prop_assert_eq!(tid.len(), 13);
            let bytes = tid.as_bytes();
            prop_assert!(
                b"234567abcdefghij".contains(&bytes[0]),
                "first TID char {:?} out of range in {tid}",
                bytes[0] as char
            );
            prop_assert!(
                bytes
                    .iter()
                    .all(|b| b"234567abcdefghijklmnopqrstuvwxyz".contains(b)),
                "invalid TID charset in {tid}"
            );
        }
        for pair in tids.windows(2) {
            prop_assert!(
                pair[0] < pair[1],
                "TIDs must be strictly increasing: {:?} >= {:?}",
                pair[0],
                pair[1]
            );
        }
    }

    #[test]
    fn pbt_deduplicated_image_blob_upload_count(
        unique_images in 1usize..=4,
        repeats_per_image in 1usize..=3,
        pub_formats in prop::collection::vec(
            prop_oneof![
                Just(PublicationFormat::Leaflet),
                Just(PublicationFormat::Offprint),
                Just(PublicationFormat::Pckt),
                Just(PublicationFormat::GreenGale),
                Just(PublicationFormat::Markpub),
            ],
            1..=4,
        ),
    ) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let mut md = String::from("# Gallery\n\n");
        for i in 0..unique_images {
            let file_name = format!("img_{i}.png");
            write_test_png(&tmp.path().join(&file_name), 32 + i as u32, 24 + i as u32);
            for r in 0..repeats_per_image {
                let rel = if r % 2 == 0 {
                    file_name.clone()
                } else {
                    format!("./{file_name}")
                };
                md.push_str(&format!("![Image {i}-{r}]({rel})\n\n"));
            }
        }

        let buf = DocumentBuffer::from_markdown(&md);
        let doc = extract_common_publish_doc(&buf.snapshot(), Some(tmp.path()), "Gallery");
        prop_assert_eq!(doc.local_images.len(), unique_images);

        let publications: Vec<ScannedPublication> = pub_formats
            .iter()
            .enumerate()
            .map(|(idx, &fmt)| {
                make_pub(
                    &format!("pub{idx}"),
                    &format!("Pub {idx}"),
                    &format!("https://pub{idx}.example.com"),
                    fmt,
                    PathPattern::RootSlug,
                )
            })
            .collect();
        let needs_blobs = pub_formats.iter().any(|&f| f != PublicationFormat::Markpub);

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio rt");
        let mut rpc = MockAtprotoRpc::new("did:plc:alice");
        let results = rt.block_on(publish_to_publications(
            &mut rpc,
            &PublishRequest {
                doc,
                publications,
                existing_links: BTreeMap::new(),
                now_iso8601: "2026-12-13T22:00:00Z".to_owned(),
            },
        ));

        prop_assert_eq!(results.len(), pub_formats.len());
        prop_assert!(results.iter().all(|r| r.outcome.is_ok()));
        let expected_uploads = if needs_blobs { unique_images } else { 0 };
        prop_assert_eq!(rpc.upload_blob_calls.len(), expected_uploads);
    }
}

// ===========================================================================
// Level 1: BDD Scenarios
// ===========================================================================

#[test]
fn bdd_infer_publication_format_prefers_newest_sibling_then_host_then_fallback() {
    // Given an older Markpub sibling and a newer Leaflet sibling on a custom domain
    let older = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25a",
        json!({
            "publishedAt": "2026-01-01T00:00:00Z",
            "content": { "$type": "at.markpub.markdown" }
        }),
    );
    let newer = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25z",
        json!({
            "publishedAt": "2026-06-15T12:00:00Z",
            "content": { "$type": "pub.leaflet.content" }
        }),
    );

    // When inferring format with older listed before newer
    let (fmt, fallback) = infer_publication_format(
        "https://custom.example.com",
        &[&older, &newer],
        false,
    );

    // Then newest sibling content.$type wins with fallback = false
    assert_eq!((fmt, fallback), (PublicationFormat::Leaflet, false));

    // Sibling content.$type coverage for all 5 formats
    for (content_type, expected) in [
        ("pub.leaflet.content", PublicationFormat::Leaflet),
        ("app.offprint.content", PublicationFormat::Offprint),
        ("blog.pckt.content", PublicationFormat::Pckt),
        ("app.greengale.document#contentRef", PublicationFormat::GreenGale),
        ("at.markpub.markdown", PublicationFormat::Markpub),
    ] {
        let doc = make_record(
            "at://did:plc:alice/site.standard.document/3mbfqhezge25u",
            json!({ "content": { "$type": content_type } }),
        );
        assert_eq!(
            infer_publication_format("https://custom.example.com", &[&doc], false),
            (expected, false)
        );
    }

    // Host heuristics when no siblings exist
    assert_eq!(
        infer_publication_format("https://leaflet.pub/alice", &[], false),
        (PublicationFormat::Leaflet, false)
    );
    assert_eq!(
        infer_publication_format("https://alice.leaflet.pub", &[], false),
        (PublicationFormat::Leaflet, false)
    );
    assert_eq!(
        infer_publication_format("https://alice.offprint.app", &[], false),
        (PublicationFormat::Offprint, false)
    );
    assert_eq!(
        infer_publication_format("https://pckt.blog/alice", &[], false),
        (PublicationFormat::Pckt, false)
    );
    assert_eq!(
        infer_publication_format("https://greengale.app/alice", &[], false),
        (PublicationFormat::GreenGale, false)
    );
    assert_eq!(
        infer_publication_format("https://notes.custom.org", &[], true),
        (PublicationFormat::GreenGale, false)
    );
    // Known host still wins over has_greengale_pub
    assert_eq!(
        infer_publication_format("https://alice.leaflet.pub", &[], true),
        (PublicationFormat::Leaflet, false)
    );
    // Lookalike host and unknown custom domain fall back to Markpub with fallback = true
    assert_eq!(
        infer_publication_format("https://evil-leaflet.pub", &[], false),
        (PublicationFormat::Markpub, true)
    );
    assert_eq!(
        infer_publication_format("https://notes.custom.org", &[], false),
        (PublicationFormat::Markpub, true)
    );
}

#[test]
fn bdd_infer_path_pattern_detects_rkey_prefixed_slug_root_slug_and_defaults() {
    // Majority /<rkey>
    let r1 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25u",
        json!({ "path": "/3mbfqhezge25u" }),
    );
    let r2 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25v",
        json!({ "path": "/3mbfqhezge25v" }),
    );
    let other = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25w",
        json!({ "path": "/about" }),
    );
    assert_eq!(
        infer_path_pattern(&[&r1, &r2, &other], PublicationFormat::Offprint),
        PathPattern::RkeyOnly
    );

    // Majority /posts/<slug>
    let p1 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25a",
        json!({ "path": "/posts/first-essay" }),
    );
    let p2 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25b",
        json!({ "path": "/posts/second-essay" }),
    );
    let pattern = infer_path_pattern(&[&p1, &p2, &other], PublicationFormat::Markpub);
    assert_eq!(pattern.render("3mbfqhezge25z", "my-post"), "/posts/my-post");
    assert!(matches!(pattern, PathPattern::PrefixedSlug { .. }));

    // Majority /<slug> (including 13-letter English words that must not look like TIDs)
    let s1 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25a",
        json!({ "path": "/documentation" }),
    );
    let s2 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25b",
        json!({ "path": "/hello-world" }),
    );
    assert_eq!(
        infer_path_pattern(&[&s1, &s2], PublicationFormat::Leaflet),
        PathPattern::RootSlug
    );

    // Format defaults when no sibling docs have paths
    assert_eq!(
        infer_path_pattern(&[], PublicationFormat::Leaflet),
        PathPattern::RkeyOnly
    );
    assert_eq!(
        infer_path_pattern(&[], PublicationFormat::GreenGale),
        PathPattern::RkeyOnly
    );
    assert_eq!(
        infer_path_pattern(&[], PublicationFormat::Offprint),
        PathPattern::RootSlug
    );
    assert_eq!(
        infer_path_pattern(&[], PublicationFormat::Pckt),
        PathPattern::RootSlug
    );
    assert_eq!(
        infer_path_pattern(&[], PublicationFormat::Markpub),
        PathPattern::RootSlug
    );
}

#[tokio::test]
async fn bdd_scan_publications_paginates_matches_docs_fetches_icons_and_sorts() {
    let mut rpc = MockAtprotoRpc::new("did:plc:alice");

    // Given 2 pages of site.standard.publication records
    let pub_zeta = make_record(
        "at://did:plc:alice/site.standard.publication/3pubzeta00001",
        json!({
            "name": "Zeta Notes",
            "url": "https://zeta.example.com/",
            "description": "Custom blog",
            "icon": {
                "$type": "blob",
                "ref": { "$link": "bafyiconok" },
                "mimeType": "image/png",
                "size": 128
            }
        }),
    );
    let pub_alpha = make_record(
        "at://did:plc:alice/site.standard.publication/3pubalpha0001",
        json!({
            "name": "alpha essays",
            "url": "https://alpha.leaflet.pub",
            "icon": {
                "$type": "blob",
                "ref": { "$link": "bafyiconhuge" },
                "mimeType": "image/png",
                "size": 2_000_000
            }
        }),
    );
    let pub_beta = make_record(
        "at://did:plc:alice/site.standard.publication/3pubbeta00001",
        json!({
            "name": "Beta Stream",
            "url": "https://beta.example.org",
            "icon": {
                "$type": "blob",
                "ref": { "$link": "bafyiconbroken" },
                "mimeType": "image/png",
                "size": 512
            }
        }),
    );
    rpc.add_page(
        "site.standard.publication",
        None,
        vec![pub_zeta, pub_alpha],
        Some("p2"),
    );
    rpc.add_page("site.standard.publication", Some("p2"), vec![pub_beta], None);

    // app.greengale.publication returns an RPC error -> ignored gracefully
    rpc.add_list_error("app.greengale.publication", "collection not found");

    // Sibling documents: one matches Zeta by trailing-slash-normalized URL, one matches Beta by AT-URI
    let doc_for_zeta = make_record(
        "at://did:plc:alice/site.standard.document/3doczeta00001",
        json!({
            "site": "https://zeta.example.com",
            "path": "/posts/first",
            "publishedAt": "2026-10-01T00:00:00Z",
            "content": { "$type": "blog.pckt.content" }
        }),
    );
    let doc_for_beta = make_record(
        "at://did:plc:alice/site.standard.document/3docbeta00001",
        json!({
            "site": "at://did:plc:alice/site.standard.publication/3pubbeta00001/",
            "path": "/hello",
            "publishedAt": "2026-11-01T00:00:00Z",
            "content": { "$type": "app.offprint.content" }
        }),
    );
    rpc.add_page(
        "site.standard.document",
        None,
        vec![doc_for_zeta],
        Some("d2"),
    );
    rpc.add_page(
        "site.standard.document",
        Some("d2"),
        vec![doc_for_beta],
        None,
    );

    rpc.blobs
        .insert("bafyiconok".to_owned(), Ok(vec![0x89, b'P', b'N', b'G']));
    rpc.blobs.insert(
        "bafyiconbroken".to_owned(),
        Err("502 bad gateway".to_owned()),
    );

    // When scanning publications
    let pubs = scan_publications(&mut rpc)
        .await
        .expect("scan succeeds");

    // Then publications are sorted case-insensitively by (name.to_lowercase(), at_uri)
    let names: Vec<&str> = pubs.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["alpha essays", "Beta Stream", "Zeta Notes"]);

    // Alpha: Leaflet via host, oversized icon skipped (never fetched)
    assert_eq!(pubs[0].detected_format, PublicationFormat::Leaflet);
    assert!(!pubs[0].format_inferred_by_fallback);
    assert_eq!(pubs[0].path_pattern, PathPattern::RkeyOnly);
    assert_eq!(pubs[0].icon_bytes, None);
    assert!(!rpc.get_blob_calls.contains(&"bafyiconhuge".to_owned()));

    // Beta: Offprint via AT-URI matched sibling, failed icon fetch degrades to None
    assert_eq!(pubs[1].detected_format, PublicationFormat::Offprint);
    assert!(!pubs[1].format_inferred_by_fallback);
    assert_eq!(pubs[1].path_pattern, PathPattern::RootSlug);
    assert_eq!(pubs[1].icon_bytes, None);

    // Zeta: Pckt via URL matched sibling, prefixed slug, icon fetched
    assert_eq!(pubs[2].detected_format, PublicationFormat::Pckt);
    assert!(!pubs[2].format_inferred_by_fallback);
    assert_eq!(
        pubs[2].path_pattern.render("3tid000000001", "essay"),
        "/posts/essay"
    );
    assert_eq!(pubs[2].description.as_deref(), Some("Custom blog"));
    assert_eq!(pubs[2].icon_bytes, Some(vec![0x89, b'P', b'N', b'G']));
}

#[tokio::test]
async fn bdd_scan_publications_uses_greengale_publication_hint_when_present() {
    let mut rpc = MockAtprotoRpc::new("did:plc:alice");
    let pub_custom_gg = make_record(
        "at://did:plc:alice/site.standard.publication/3ggpub0000001",
        json!({
            "name": "Garden",
            "url": "https://garden.custom.example"
        }),
    );
    let pub_other_custom = make_record(
        "at://did:plc:alice/site.standard.publication/3other0000001",
        json!({
            "name": "Static Notes",
            "url": "https://static.custom.example"
        }),
    );
    let gg_pub = make_record(
        "at://did:plc:alice/app.greengale.publication/self",
        json!({
            "$type": "app.greengale.publication",
            "url": "https://garden.custom.example/"
        }),
    );
    rpc.add_page(
        "site.standard.publication",
        None,
        vec![pub_custom_gg, pub_other_custom],
        None,
    );
    rpc.add_page("app.greengale.publication", None, vec![gg_pub], None);

    let pubs = scan_publications(&mut rpc)
        .await
        .expect("scan succeeds");
    assert_eq!(pubs.len(), 2);
    assert_eq!(pubs[0].name, "Garden");
    assert_eq!(pubs[0].detected_format, PublicationFormat::GreenGale);
    assert!(!pubs[0].format_inferred_by_fallback);
    assert_eq!(pubs[0].path_pattern, PathPattern::RkeyOnly);

    assert_eq!(pubs[1].name, "Static Notes");
    assert_eq!(pubs[1].detected_format, PublicationFormat::Markpub);
    assert!(pubs[1].format_inferred_by_fallback);
    assert_eq!(pubs[1].path_pattern, PathPattern::RootSlug);
}

#[test]
fn bdd_extract_common_publish_doc_metadata_lists_images_and_degradation() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_test_png(&tmp.path().join("cover.png"), 640, 480);

    // Given a document with YAML metadata, margin annotations, lists, callout, table, screenplay, and images
    let meta = DocumentMetadata {
        title: "On Distributed Writing".to_owned(),
        subtitle: "Essays without silos".to_owned(),
        keywords: "atproto, writing, rust".to_owned(),
        ..Default::default()
    };

    let blocks = vec![
        BlockData::document_metadata(meta),
        BlockData::heading(1, "Heading **Two**"),
        BlockData::text("Read [**Folio** today](https://example.com) with `code`."),
        BlockData::bullet_item("First *item*"),
        BlockData::bullet_item("Second item"),
        BlockData::bullet_item("[ ] Draft outline"),
        BlockData::bullet_item("[x] Publish post"),
        BlockData::numbered_item("Step one"),
        BlockData::numbered_item("Step two"),
        BlockData::callout(CalloutKind::Warning, "Keep backups."),
        BlockData::code("rust", "fn main() {}"),
        BlockData::latex("E = mc^2"),
        BlockData::Divider,
        BlockData::Image {
            alt: "Local cover".to_owned(),
            path: "cover.png".to_owned(),
            raw_edit: None,
        },
        BlockData::Image {
            alt: "Duplicate cover".to_owned(),
            path: "./cover.png".to_owned(),
            raw_edit: None,
        },
        BlockData::Image {
            alt: "Remote photo".to_owned(),
            path: "https://cdn.example.com/photo.jpg".to_owned(),
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec!["Tool".to_owned(), "Role".to_owned()],
            rows: vec![vec!["Folio".to_owned(), "Writer".to_owned()]],
            raw_edit: None,
        },
        BlockData::script(ScriptElementKind::Dialogue, "We are live on the PDS."),
    ];
    let mut annotated: Vec<AnnotatedBlock> = blocks
        .into_iter()
        .map(AnnotatedBlock::plain)
        .collect();
    annotated[2].annotations = BlockAnnotations::from_parts(
        BlockFlags::TODO,
        vec![BlockComment::with_author(
            BlockFlags::TODO,
            Some("Alexis"),
            "Private margin note",
        )],
    );
    let buf = DocumentBuffer::from_annotated_blocks(annotated);

    // When extracting CommonPublishDoc
    let doc = extract_common_publish_doc(&buf.snapshot(), Some(tmp.path()), "draft.md");

    // Then metadata, slug, stripped markdown, grouped lists, deduplicated images, and degraded blocks hold
    assert_eq!(doc.title, "On Distributed Writing");
    assert_eq!(doc.description.as_deref(), Some("Essays without silos"));
    assert_eq!(doc.tags, vec!["atproto", "writing", "rust"]);
    assert_eq!(doc.slug, "on-distributed-writing");
    assert!(!doc.markdown.contains("<!-- folio:"));
    assert!(!doc.markdown.contains("Private margin note"));
    assert_eq!(doc.local_images.len(), 1);
    assert!(doc.text_content.contains("We are live on the PDS."));
    assert!(doc.text_content.contains("Folio"));
    assert!(doc.text_content.contains("Keep backups."));

    assert!(doc
        .blocks
        .iter()
        .any(|b| matches!(b, CommonBlock::BulletList { items } if items.len() == 2)));
    assert!(doc.blocks.iter().any(|b| matches!(
        b,
        CommonBlock::TaskList { items }
            if items.len() == 2 && items[0].checked == Some(false) && items[1].checked == Some(true)
    )));
    assert!(doc
        .blocks
        .iter()
        .any(|b| matches!(b, CommonBlock::OrderedList { start: 1, items } if items.len() == 2)));
    assert!(doc.blocks.iter().any(|b| matches!(
        b,
        CommonBlock::Image {
            source: ImageSource::RemoteUrl(url),
            ..
        } if url == "https://cdn.example.com/photo.jpg"
    )));

    // Title fallback order: first heading -> stripped filename -> "Untitled"
    let heading_doc = DocumentBuffer::from_markdown("## *First* Heading\n\nBody");
    let extracted_h = extract_common_publish_doc(&heading_doc.snapshot(), None, "ignored.md");
    assert_eq!(extracted_h.title, "First Heading");

    let plain_doc = DocumentBuffer::from_markdown("Just body text.");
    let extracted_file = extract_common_publish_doc(&plain_doc.snapshot(), None, "My Notes.markdown");
    assert_eq!(extracted_file.title, "My Notes");

    let extracted_empty = extract_common_publish_doc(&plain_doc.snapshot(), None, "  .md ");
    assert_eq!(extracted_empty.title, "Untitled");
}

#[test]
fn regression_multibyte_text_starting_with_h_and_cjk_fallback_title_never_panics() {
    // Regression for shrunk PBT failure: `"hello 日本語"` sliced byte 7 inside `'日'`
    // during bare-URL prefix detection, and multibyte fallback titles sliced `.markdown` len.
    let buf = DocumentBuffer::from_markdown("hello 日本語 and **🚀 café**");
    let doc = extract_common_publish_doc(&buf.snapshot(), None, "日本語.a");
    assert_eq!(doc.title, "日本語.a");
    assert_eq!(doc.slug, "a");
    assert_eq!(doc.text_content, "hello 日本語 and 🚀 café");
}

#[test]
fn bdd_all_five_drivers_produce_expected_wire_json() {
    let md = "# Title\n\nHello **bold** *italic* `code` ~~gone~~ [site](https://folio.app).\n\n> Quoted thought\n\n- Bullet\n\n- [x] Done task\n\n1. First item\n\n```rust\nlet x = 1;\n```\n\n$$a^2 + b^2 = c^2$$\n\n---\n\n![Local](/tmp/folio-driver-test/pic.png)\n\n![Remote](https://cdn.example.com/r.png)";
    let buf = DocumentBuffer::from_markdown(md);
    let mut doc = extract_common_publish_doc(&buf.snapshot(), None, "Fallback");
    doc.description = Some("Short summary".to_owned());
    doc.tags = vec!["rust".to_owned(), "atproto".to_owned()];

    let local_img = doc.local_images[0].clone();
    let mut blobs = UploadedBlobMap::new();
    blobs.insert(
        local_img,
        sample_blob("bafypic001", "image/png", 4096, 800, 600),
    );

    assert_leaflet_wire_json(&doc, &blobs);
    assert_offprint_wire_json(&doc, &blobs);
    assert_pckt_wire_json(&doc, &blobs);
    assert_greengale_wire_json(&doc, &blobs);
    assert_markpub_wire_json(&doc, &blobs);
}

fn assert_leaflet_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let leaflet = encode_content_for_format(PublicationFormat::Leaflet, doc, blobs);
    assert_eq!(leaflet["$type"], "pub.leaflet.content");
    let pages = leaflet["pages"].as_array().expect("pages");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0]["$type"], "pub.leaflet.pages.linearDocument");
    let l_blocks = pages[0]["blocks"].as_array().expect("leaflet blocks");
    assert!(
        l_blocks
            .iter()
            .all(|b| b["$type"] == "pub.leaflet.pages.linearDocument#block")
    );
    let l_types: Vec<&str> = l_blocks
        .iter()
        .filter_map(|b| b["block"]["$type"].as_str())
        .collect();
    for expected in [
        "pub.leaflet.blocks.header",
        "pub.leaflet.blocks.text",
        "pub.leaflet.blocks.blockquote",
        "pub.leaflet.blocks.unorderedList",
        "pub.leaflet.blocks.orderedList",
        "pub.leaflet.blocks.code",
        "pub.leaflet.blocks.math",
        "pub.leaflet.blocks.horizontalRule",
    ] {
        assert!(l_types.contains(&expected), "missing {expected}");
    }
    let l_images: Vec<&Value> = l_blocks
        .iter()
        .map(|b| &b["block"])
        .filter(|b| b["$type"] == "pub.leaflet.blocks.image")
        .collect();
    assert_eq!(l_images.len(), 1);
    assert_eq!(l_images[0]["image"]["ref"]["$link"], "bafypic001");
    assert_eq!(
        l_images[0]["aspectRatio"],
        json!({ "width": 800, "height": 600 })
    );
    assert_wire_facets_valid(&leaflet, "pub.leaflet.richtext.facet");
}

fn assert_offprint_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let offprint = encode_content_for_format(PublicationFormat::Offprint, doc, blobs);
    assert_eq!(offprint["$type"], "app.offprint.content");
    let o_items = offprint["items"].as_array().expect("offprint items");
    let o_types: Vec<&str> = o_items
        .iter()
        .filter_map(|b| b["$type"].as_str())
        .collect();
    for expected in [
        "app.offprint.block.heading",
        "app.offprint.block.text",
        "app.offprint.block.blockquote",
        "app.offprint.block.bulletList",
        "app.offprint.block.taskList",
        "app.offprint.block.orderedList",
        "app.offprint.block.codeBlock",
        "app.offprint.block.mathBlock",
        "app.offprint.block.horizontalRule",
    ] {
        assert!(o_types.contains(&expected), "missing {expected}");
    }
    let o_img = o_items
        .iter()
        .find(|b| b["$type"] == "app.offprint.block.image")
        .expect("offprint image");
    assert_eq!(o_img["blob"]["ref"]["$link"], "bafypic001");
    assert_eq!(o_img["aspectRatio"], json!({ "width": 800, "height": 600 }));
    assert_wire_facets_valid(&offprint, "app.offprint.richtext.facet");
}

fn assert_pckt_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let pckt = encode_content_for_format(PublicationFormat::Pckt, doc, blobs);
    assert_eq!(pckt["$type"], "blog.pckt.content");
    let p_items = pckt["items"].as_array().expect("pckt items");
    let p_types: Vec<&str> = p_items
        .iter()
        .filter_map(|b| b["$type"].as_str())
        .collect();
    for expected in [
        "blog.pckt.block.heading",
        "blog.pckt.block.text",
        "blog.pckt.block.blockquote",
        "blog.pckt.block.bulletList",
        "blog.pckt.block.taskList",
        "blog.pckt.block.orderedList",
        "blog.pckt.block.codeBlock",
        "blog.pckt.block.horizontalRule",
    ] {
        assert!(p_types.contains(&expected), "missing {expected}");
    }
    let p_images: Vec<&Value> = p_items
        .iter()
        .filter(|b| b["$type"] == "blog.pckt.block.image")
        .collect();
    assert_eq!(p_images.len(), 2);
    assert_eq!(p_images[0]["attrs"]["blob"]["ref"]["$link"], "bafypic001");
    assert_eq!(
        p_images[0]["attrs"]["aspectRatio"],
        json!({ "width": 800, "height": 600 })
    );
    assert_eq!(
        p_images[1]["attrs"]["src"],
        "https://cdn.example.com/r.png"
    );
    assert_wire_facets_valid(&pckt, "blog.pckt.richtext.facet");
}

fn assert_greengale_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let gg = build_greengale_document_record(doc, blobs, "2026-12-13T20:00:00Z");
    assert_eq!(gg["$type"], "app.greengale.document");
    assert_eq!(gg["title"], doc.title);
    assert_eq!(gg["content"], doc.markdown);
    assert_eq!(gg["publishedAt"], "2026-12-13T20:00:00Z");
    assert_eq!(gg["visibility"], "public");
    assert_eq!(gg["subtitle"], "Short summary");
    assert_eq!(gg["tags"], json!(["rust", "atproto"]));
    assert!(gg["blobs"].as_array().is_some_and(|b| b.len() == 1));

    let gg_receipt = RecordWriteReceipt {
        uri: "at://did:plc:alice/app.greengale.document/3mbfqhezge25u".to_owned(),
        cid: "bafyggcid001".to_owned(),
    };
    let std_gg = build_standard_document_record(
        doc,
        blobs,
        &StandardDocumentBuildArgs {
            publication_uri: "at://did:plc:alice/site.standard.publication/3gg",
            path: "/3mbfqhezge25u",
            format: PublicationFormat::GreenGale,
            published_at: "2026-12-13T20:00:00Z",
            updated_at: Some("2026-12-13T21:00:00Z"),
            greengale_receipt: Some(&gg_receipt),
        },
    );
    assert_eq!(std_gg["$type"], "site.standard.document");
    assert_eq!(
        std_gg["site"],
        "at://did:plc:alice/site.standard.publication/3gg"
    );
    assert_eq!(std_gg["publishedAt"], "2026-12-13T20:00:00Z");
    assert_eq!(std_gg["updatedAt"], "2026-12-13T21:00:00Z");
    assert_eq!(std_gg["description"], "Short summary");
    assert_eq!(std_gg["tags"], json!(["rust", "atproto"]));
    assert_eq!(std_gg["textContent"], doc.text_content);
    assert_eq!(
        std_gg["content"],
        json!({
            "$type": "app.greengale.document#contentRef",
            "uri": gg_receipt.uri,
            "cid": gg_receipt.cid
        })
    );
}

fn assert_markpub_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let markpub = encode_content_for_format(PublicationFormat::Markpub, doc, blobs);
    assert_eq!(
        markpub,
        json!({
            "$type": "at.markpub.markdown",
            "flavor": "gfm",
            "text": {
                "$type": "at.markpub.text",
                "markdown": doc.markdown
            }
        })
    );
}

#[tokio::test]
async fn bdd_publish_create_update_and_partial_failure_handling() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_test_png(&tmp.path().join("hero.png"), 120, 80);

    let buf = DocumentBuffer::from_markdown("# My Essay\n\nBody text.\n\n![Hero](hero.png)");
    let doc: CommonPublishDoc = extract_common_publish_doc(&buf.snapshot(), Some(tmp.path()), "essay");

    let pub_leaflet = make_pub(
        "leaf1",
        "My Leaflet",
        "https://alice.leaflet.pub",
        PublicationFormat::Leaflet,
        PathPattern::RkeyOnly,
    );
    let pub_gg = make_pub(
        "gg1",
        "My GreenGale",
        "https://greengale.app/alice",
        PublicationFormat::GreenGale,
        PathPattern::RkeyOnly,
    );
    let pub_broken = make_pub(
        "broken1",
        "Broken Pckt",
        "https://alice.pckt.blog",
        PublicationFormat::Pckt,
        PathPattern::RootSlug,
    );

    // 1. Fresh publish with partial failure on pub_broken
    let mut rpc = MockAtprotoRpc::new("did:plc:alice");
    rpc.fail_create_for_site.insert(pub_broken.at_uri.clone());

    let create_results = publish_to_publications(
        &mut rpc,
        &PublishRequest {
            doc: doc.clone(),
            publications: vec![pub_leaflet.clone(), pub_broken.clone(), pub_gg.clone()],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T18:00:00Z".to_owned(),
        },
    )
    .await;

    assert_eq!(create_results.len(), 3);
    assert_eq!(rpc.upload_blob_calls.len(), 1);

    let leaflet_link = create_results[0]
        .outcome
        .as_ref()
        .expect("leaflet succeeds")
        .clone();
    assert!(create_results[1].outcome.is_err(), "broken pub fails cleanly");
    let gg_link = create_results[2]
        .outcome
        .as_ref()
        .expect("greengale succeeds")
        .clone();

    assert_eq!(leaflet_link.path, format!("/{}", leaflet_link.rkey));
    assert_eq!(leaflet_link.published_at, "2026-12-13T18:00:00Z");
    assert_eq!(leaflet_link.greengale_uri, None);

    assert!(gg_link.greengale_uri.is_some());
    assert_eq!(gg_link.path, format!("/{}", gg_link.rkey));
    // Verify GreenGale created app.greengale.document BEFORE site.standard.document with same rkey
    let gg_writes: Vec<&RecordedWrite> = rpc
        .writes
        .iter()
        .filter(|w| w.rkey.as_deref() == Some(gg_link.rkey.as_str()))
        .collect();
    assert_eq!(gg_writes.len(), 2);
    assert_eq!(gg_writes[0].kind, "create");
    assert_eq!(gg_writes[0].collection, "app.greengale.document");
    assert_eq!(gg_writes[1].kind, "create");
    assert_eq!(gg_writes[1].collection, "site.standard.document");
    assert_eq!(
        gg_writes[1].record["content"]["$type"],
        "app.greengale.document#contentRef"
    );
    assert_eq!(
        gg_writes[1].record["content"]["uri"],
        gg_link.greengale_uri.as_deref().unwrap()
    );

    // 2. Re-publish (update) preserves original rkey, path, and publishedAt, sets updatedAt, uses put_record
    let mut existing = BTreeMap::new();
    existing.insert(pub_leaflet.at_uri.clone(), leaflet_link.clone());
    existing.insert(
        pub_gg.at_uri.clone(),
        PublishedPostLink {
            path: "/custom-preserved-path".to_owned(),
            ..gg_link.clone()
        },
    );

    let mut rpc2 = MockAtprotoRpc::new("did:plc:alice");
    let update_results = publish_to_publications(
        &mut rpc2,
        &PublishRequest {
            doc,
            publications: vec![pub_leaflet, pub_gg],
            existing_links: existing,
            now_iso8601: "2026-12-13T19:30:00Z".to_owned(),
        },
    )
    .await;

    assert_eq!(update_results.len(), 2);
    assert!(rpc2.writes.iter().all(|w| w.kind == "put"));
    let updated_leaf = update_results[0].outcome.as_ref().expect("updated leaf");
    assert_eq!(updated_leaf.rkey, leaflet_link.rkey);
    assert_eq!(updated_leaf.path, leaflet_link.path);
    assert_eq!(updated_leaf.published_at, "2026-12-13T18:00:00Z");
    assert_eq!(updated_leaf.updated_at, "2026-12-13T19:30:00Z");

    let updated_gg = update_results[1].outcome.as_ref().expect("updated gg");
    assert_eq!(updated_gg.rkey, gg_link.rkey);
    assert_eq!(updated_gg.path, "/custom-preserved-path");
    assert_eq!(updated_gg.published_at, "2026-12-13T18:00:00Z");
    assert_eq!(updated_gg.updated_at, "2026-12-13T19:30:00Z");
    let gg_std_write = rpc2
        .writes
        .iter()
        .find(|w| w.collection == "site.standard.document" && w.rkey.as_deref() == Some(gg_link.rkey.as_str()))
        .expect("gg standard write");
    assert_eq!(gg_std_write.record["publishedAt"], "2026-12-13T18:00:00Z");
    assert_eq!(gg_std_write.record["updatedAt"], "2026-12-13T19:30:00Z");
}
