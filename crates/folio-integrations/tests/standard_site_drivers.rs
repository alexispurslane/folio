//! Level 1 BDD scenarios and Level 2 stateless PBTs for ATProto `standard.site` scanning,
//! `CommonPublishDoc` UTF-8 byte-facet extraction, all five format drivers, TID generation,
//! and multi-publication publishing.

use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, CalloutKind,
    DocumentBuffer, DocumentMetadata, PublishedPostLink, ScriptElementKind,
};
use folio_integrations::IntegrationError;
use folio_integrations::atproto::drivers::{
    GreenGaleDocumentBuildArgs, StandardContentTarget, StandardDocumentBuildArgs,
};
use folio_integrations::atproto::types::{BlobLink, ListedRecord, MAX_ICON_BYTES};
use folio_integrations::atproto::{
    AtprotoRpc, BlobRef, CommonBlock, CommonFacet, CommonListItem, CommonPublishDoc, FacetKind,
    FacetedText, ImageSource, PathPattern, PublishRequest, PublicationFormat, RecordListPage,
    RecordWriteReceipt, ScannedPublication, UploadedBlobInfo, UploadedBlobMap,
    build_greengale_document_record, build_standard_document_record, encode_content_for_format,
    extract_common_publish_doc, generate_tid, infer_path_pattern, infer_publication_format,
    publish_to_publications, scan_publications,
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
    pds_url: String,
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
            pds_url: "https://pds.example.test".to_owned(),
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

    fn pds_url(&self) -> &str {
        &self.pds_url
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
    Underline(String),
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
        utf8_atom_strategy().prop_map(InlinePiece::Underline),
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
                InlinePiece::Underline(s) => {
                    raw_md.push_str(&format!("<u>{s}</u>"));
                    expected_plain.push_str(s);
                    expected_slices.push((
                        start,
                        expected_plain.len(),
                        FacetKind::Underline,
                        s.clone(),
                    ));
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
            let encoded = encode_content_for_format(
                format,
                &doc,
                &empty_blobs,
                "https://pds.example.test",
                "did:plc:alice234",
            );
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
        prop_assert!(doc.slug.len() <= 80);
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
        prop_assert_eq!(rpc.upload_blob_calls.len(), unique_images);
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

    let icon_img = image::RgbaImage::from_pixel(128, 128, image::Rgba([20, 140, 210, 255]));
    let mut icon_png = std::io::Cursor::new(Vec::new());
    icon_img
        .write_to(&mut icon_png, image::ImageFormat::Png)
        .unwrap();
    rpc.blobs
        .insert("bafyiconok".to_owned(), Ok(icon_png.into_inner()));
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
    let icon_bytes = pubs[2].icon_bytes.as_deref().expect("cached icon PNG");
    let decoded_icon = image::load_from_memory(icon_bytes).expect("valid PNG icon");
    assert!(decoded_icon.width() <= 64 && decoded_icon.height() <= 64);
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
    let leaflet = encode_content_for_format(
        PublicationFormat::Leaflet,
        doc,
        blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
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
    let offprint = encode_content_for_format(
        PublicationFormat::Offprint,
        doc,
        blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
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
    assert_eq!(o_img["image"]["ref"]["$link"], "bafypic001");
    assert!(o_img.get("blob").is_none());
    assert_eq!(o_img["aspectRatio"], json!({ "width": 800, "height": 600 }));
    assert_wire_facets_valid(&offprint, "app.offprint.richtext.facet");
}

fn assert_pckt_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let pckt = encode_content_for_format(
        PublicationFormat::Pckt,
        doc,
        blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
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
    let p_ol = p_items
        .iter()
        .find(|b| b["$type"] == "blog.pckt.block.orderedList")
        .expect("pckt orderedList");
    assert_eq!(p_ol["start"], 1);
    assert!(p_ol.get("attrs").is_none());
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
    let gg = build_greengale_document_record(
        doc,
        blobs,
        &GreenGaleDocumentBuildArgs {
            publication_url: "https://greengale.app/alice/",
            path: "3mbfqhezge25u",
            published_at: "2026-12-13T20:00:00Z",
            pds_url: "https://pds.example.test/",
            did: "did:plc:alice",
        },
    );
    assert_eq!(gg["$type"], "app.greengale.document");
    assert_eq!(gg["url"], "https://greengale.app/alice");
    assert_eq!(gg["path"], "/3mbfqhezge25u");
    assert_eq!(gg["title"], doc.title);
    assert!(
        gg["content"]
            .as_str()
            .unwrap()
            .contains("https://pds.example.test/xrpc/com.atproto.sync.getBlob?did=did:plc:alice&cid=bafypic001")
    );
    assert_eq!(gg["publishedAt"], "2026-12-13T20:00:00Z");
    assert_eq!(gg["visibility"], "public");
    assert_eq!(gg["subtitle"], "Short summary");
    assert_eq!(gg["tags"], json!(["rust", "atproto"]));
    let gg_blobs = gg["blobs"].as_array().expect("greengale blobs");
    assert_eq!(gg_blobs.len(), 1);
    assert!(gg_blobs[0].get("encoding").is_none());
    assert_eq!(gg_blobs[0]["blobref"]["ref"]["$link"], "bafypic001");

    let gg_receipt = RecordWriteReceipt {
        uri: "at://did:plc:alice/app.greengale.document/3mbfqhezge25u".to_owned(),
        cid: "bafyggcid001".to_owned(),
    };
    let std_gg = build_standard_document_record(
        doc,
        blobs,
        &StandardDocumentBuildArgs {
            publication_uri: "at://did:plc:alice/site.standard.publication/3gg/",
            path: "3mbfqhezge25u",
            target: StandardContentTarget::GreenGale(&gg_receipt),
            published_at: "2026-12-13T20:00:00Z",
            updated_at: Some("2026-12-13T21:00:00Z"),
            pds_url: "https://pds.example.test",
            did: "did:plc:alice",
        },
    );
    assert_eq!(std_gg["$type"], "site.standard.document");
    assert_eq!(
        std_gg["site"],
        "at://did:plc:alice/site.standard.publication/3gg"
    );
    assert_eq!(std_gg["path"], "/3mbfqhezge25u");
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
        })
    );
}

fn assert_markpub_wire_json(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let markpub = encode_content_for_format(
        PublicationFormat::Markpub,
        doc,
        blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    assert_eq!(markpub["$type"], "at.markpub.markdown");
    assert_eq!(markpub["flavor"], "gfm");
    assert_eq!(markpub["text"]["$type"], "at.markpub.text");
    let rendered = markpub["text"]["markdown"].as_str().expect("markdown str");
    assert!(
        rendered.contains(
            "https://pds.example.test/xrpc/com.atproto.sync.getBlob?did=did:plc:alice&cid=bafypic001"
        ),
        "markpub must rewrite local image path to getBlob URL, got: {rendered}"
    );
    assert!(rendered.contains("https://cdn.example.com/r.png"));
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

// ===========================================================================
// Level 1: Regression Specifications for Driver, Parser, Image & Scanner Audit
// ===========================================================================

#[test]
fn regression_offprint_clamps_heading_level_to_3_and_pckt_clamps_ordered_start() {
    let md = "#### Level Four\n\n##### Level Five\n\n###### Level Six";
    let buf = DocumentBuffer::from_markdown(md);
    let doc = extract_common_publish_doc(&buf.snapshot(), None, "Headings");
    let empty_blobs = UploadedBlobMap::new();

    let offprint = encode_content_for_format(
        PublicationFormat::Offprint,
        &doc,
        &empty_blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let items = offprint["items"].as_array().expect("items");
    assert_eq!(items.len(), 3);
    for item in items {
        assert_eq!(item["$type"], "app.offprint.block.heading");
        assert_eq!(item["level"], 3, "Offprint heading level must clamp to 1..=3");
    }

    // Pckt orderedList clamps start=0 to 1 at top-level `start` without `attrs`
    let mut doc_zero_start = doc;
    doc_zero_start.blocks = vec![CommonBlock::OrderedList {
        start: 0,
        items: vec![folio_integrations::atproto::CommonListItem {
            text: folio_integrations::atproto::FacetedText {
                plaintext: "Item".to_owned(),
                facets: Vec::new(),
            },
            checked: None,
        }],
    }];
    let pckt = encode_content_for_format(
        PublicationFormat::Pckt,
        &doc_zero_start,
        &empty_blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let p_ol = &pckt["items"][0];
    assert_eq!(p_ol["$type"], "blog.pckt.block.orderedList");
    assert_eq!(p_ol["start"], 1);
    assert!(p_ol.get("attrs").is_none());
}

#[tokio::test]
async fn regression_image_validation_rejects_missing_non_image_truncated_and_oversized_files() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let pub_leaf = make_pub(
        "leaf1",
        "Leaflet",
        "https://alice.leaflet.pub",
        PublicationFormat::Leaflet,
        PathPattern::RkeyOnly,
    );
    let mut rpc = MockAtprotoRpc::new("did:plc:alice");

    // 1. Missing file returns explicit error (never silently dropped)
    let missing_buf = DocumentBuffer::from_markdown("# Post\n\n![Missing](does-not-exist.png)");
    let missing_doc =
        extract_common_publish_doc(&missing_buf.snapshot(), Some(tmp.path()), "Post");
    let res = publish_to_publications(
        &mut rpc,
        &PublishRequest {
            doc: missing_doc,
            publications: vec![pub_leaf.clone()],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T18:00:00Z".to_owned(),
        },
    )
    .await;
    assert!(
        res[0].outcome.is_err(),
        "missing local image must fail with explicit error"
    );
    assert!(rpc.upload_blob_calls.is_empty());

    // 2. Arbitrary text file with .png extension is rejected (never uploaded as octet-stream)
    std::fs::write(tmp.path().join("fake.png"), b"root:x:0:0:root:/root:/bin/sh").unwrap();
    let fake_buf = DocumentBuffer::from_markdown("# Post\n\n![Fake](fake.png)");
    let fake_doc = extract_common_publish_doc(&fake_buf.snapshot(), Some(tmp.path()), "Post");
    let res_fake = publish_to_publications(
        &mut rpc,
        &PublishRequest {
            doc: fake_doc,
            publications: vec![pub_leaf.clone()],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T18:00:00Z".to_owned(),
        },
    )
    .await;
    assert!(
        res_fake[0].outcome.is_err(),
        "non-image text file must be rejected"
    );
    assert!(rpc.upload_blob_calls.is_empty());

    // 3. Truncated fake PNG header is rejected (must genuinely decode)
    std::fs::write(tmp.path().join("trunc.png"), b"\x89PNG\r\n\x1a\nnot-real").unwrap();
    let trunc_buf = DocumentBuffer::from_markdown("# Post\n\n![Trunc](trunc.png)");
    let trunc_doc = extract_common_publish_doc(&trunc_buf.snapshot(), Some(tmp.path()), "Post");
    let res_trunc = publish_to_publications(
        &mut rpc,
        &PublishRequest {
            doc: trunc_doc,
            publications: vec![pub_leaf.clone()],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T18:00:00Z".to_owned(),
        },
    )
    .await;
    assert!(
        res_trunc[0].outcome.is_err(),
        "truncated PNG with only magic bytes must be rejected"
    );
    assert!(rpc.upload_blob_calls.is_empty());

    // 4. Oversized > 1_000_000-byte SVG is rejected with actionable error
    let huge_svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><!-- {} --></svg>",
        "x".repeat(1_000_100)
    );
    std::fs::write(tmp.path().join("huge.svg"), huge_svg).unwrap();
    let huge_buf = DocumentBuffer::from_markdown("# Post\n\n![Huge](huge.svg)");
    let huge_doc = extract_common_publish_doc(&huge_buf.snapshot(), Some(tmp.path()), "Post");
    let res_huge = publish_to_publications(
        &mut rpc,
        &PublishRequest {
            doc: huge_doc,
            publications: vec![pub_leaf],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T18:00:00Z".to_owned(),
        },
    )
    .await;
    let huge_err = res_huge[0].outcome.as_ref().expect_err("oversized must fail");
    assert!(
        huge_err.contains("1,000,000") || huge_err.contains("1000000"),
        "oversized error must mention blob size limit: {huge_err}"
    );
    assert!(rpc.upload_blob_calls.is_empty());
}

#[tokio::test]
async fn regression_image_validation_accepts_all_eight_formats_and_markpub_blob_rewriting() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // Valid PNG, JPEG, GIF, WebP, BMP, TIFF, AVIF, and SVG upload with image/* MIME types
    // AND Markpub alone uploads and rewrites local image URLs to getBlob.
    write_test_png(&tmp.path().join("a.png"), 16, 12);
    let rgb = image::RgbImage::from_pixel(16, 12, image::Rgb([10, 20, 30]));
    rgb.save_with_format(tmp.path().join("b.jpg"), image::ImageFormat::Jpeg)
        .unwrap();
    let gif_1x1: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    std::fs::write(tmp.path().join("c.gif"), gif_1x1).unwrap();
    rgb.save_with_format(tmp.path().join("w.webp"), image::ImageFormat::WebP)
        .unwrap();
    let mut bmp_1x1 = vec![0u8; 58];
    bmp_1x1[0..2].copy_from_slice(b"BM");
    bmp_1x1[2..6].copy_from_slice(&58u32.to_le_bytes());
    bmp_1x1[10..14].copy_from_slice(&54u32.to_le_bytes());
    bmp_1x1[14..18].copy_from_slice(&40u32.to_le_bytes());
    bmp_1x1[18..22].copy_from_slice(&1i32.to_le_bytes());
    bmp_1x1[22..26].copy_from_slice(&1i32.to_le_bytes());
    bmp_1x1[26..28].copy_from_slice(&1u16.to_le_bytes());
    bmp_1x1[28..30].copy_from_slice(&24u16.to_le_bytes());
    std::fs::write(tmp.path().join("e.bmp"), &bmp_1x1).unwrap();
    let tiff_min: &[u8] = b"II\x2a\x00\x08\x00\x00\x00\x00\x00";
    std::fs::write(tmp.path().join("f.tif"), tiff_min).unwrap();
    let avif_min: &[u8] = b"\x00\x00\x00\x14ftypavif\x00\x00\x00\x00avif";
    std::fs::write(tmp.path().join("g.avif"), avif_min).unwrap();
    std::fs::write(
        tmp.path().join("d.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"></svg>",
    )
    .unwrap();

    let md = "# Valid\n\n![A](a.png)\n\n![B](b.jpg)\n\n![C](c.gif)\n\n![W](w.webp)\n\n![E](e.bmp)\n\n![F](f.tif)\n\n![G](g.avif)\n\n![D](d.svg)\n\n```md\n![Code](a.png)\n```";
    let valid_buf = DocumentBuffer::from_markdown(md);
    let valid_doc = extract_common_publish_doc(&valid_buf.snapshot(), Some(tmp.path()), "Valid");
    let pub_markpub = make_pub(
        "mp1",
        "Markpub",
        "https://notes.example.org",
        PublicationFormat::Markpub,
        PathPattern::RootSlug,
    );
    let mut rpc2 = MockAtprotoRpc::new("did:plc:alice");
    let res_mp = publish_to_publications(
        &mut rpc2,
        &PublishRequest {
            doc: valid_doc,
            publications: vec![pub_markpub],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T18:00:00Z".to_owned(),
        },
    )
    .await;
    assert!(
        res_mp[0].outcome.is_ok(),
        "valid formats must publish: {:?}",
        res_mp[0].outcome
    );
    let mimes: Vec<&str> = rpc2
        .upload_blob_calls
        .iter()
        .map(|(_, m)| m.as_str())
        .collect();
    assert_eq!(
        mimes,
        vec![
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/bmp",
            "image/tiff",
            "image/avif",
            "image/svg+xml"
        ]
    );
    let published_md = rpc2.writes[0].record["content"]["text"]["markdown"]
        .as_str()
        .expect("markpub markdown");
    assert!(
        published_md
            .contains("https://pds.example.test/xrpc/com.atproto.sync.getBlob?did=did:plc:alice&cid=")
    );
    assert!(
        published_md.contains("![Code](a.png)"),
        "fenced code image must not be rewritten"
    );
}

#[test]
fn regression_omitted_blocks_never_appear_in_title_blocks_text_markdown_or_images() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_test_png(&tmp.path().join("public.png"), 32, 32);
    write_test_png(&tmp.path().join("secret.png"), 32, 32);

    let mut omitted_heading = AnnotatedBlock::plain(BlockData::heading(1, "OMITTED TITLE"));
    omitted_heading.annotations = BlockAnnotations::from_parts(BlockFlags::OMITTED, Vec::new());

    let visible_heading = AnnotatedBlock::plain(BlockData::heading(1, "Public Heading"));
    let mut omitted_para = AnnotatedBlock::plain(BlockData::text("TOP SECRET DRAFT NOTE"));
    omitted_para.annotations = BlockAnnotations::from_parts(BlockFlags::OMITTED, Vec::new());

    let mut omitted_img = AnnotatedBlock::plain(BlockData::Image {
        alt: "Secret pic".to_owned(),
        path: "secret.png".to_owned(),
        raw_edit: None,
    });
    omitted_img.annotations = BlockAnnotations::from_parts(BlockFlags::OMITTED, Vec::new());

    let visible_para = AnnotatedBlock::plain(BlockData::text("Visible body text."));
    let visible_img = AnnotatedBlock::plain(BlockData::Image {
        alt: "Public pic".to_owned(),
        path: "public.png".to_owned(),
        raw_edit: None,
    });
    let num1 = AnnotatedBlock::plain(BlockData::numbered_item("First visible"));
    let mut num_omitted = AnnotatedBlock::plain(BlockData::numbered_item("Omitted step"));
    num_omitted.annotations = BlockAnnotations::from_parts(BlockFlags::OMITTED, Vec::new());
    let num2 = AnnotatedBlock::plain(BlockData::numbered_item("Second visible"));

    let buf = DocumentBuffer::from_annotated_blocks(vec![
        omitted_heading,
        visible_heading,
        omitted_para,
        omitted_img,
        visible_para,
        visible_img,
        num1,
        num_omitted,
        num2,
    ]);

    let doc = extract_common_publish_doc(&buf.snapshot(), Some(tmp.path()), "Fallback");
    assert_eq!(doc.title, "Public Heading");
    assert!(!doc.text_content.contains("OMITTED TITLE"));
    assert!(!doc.text_content.contains("TOP SECRET DRAFT NOTE"));
    assert!(!doc.text_content.contains("Omitted step"));
    assert!(!doc.markdown.contains("OMITTED TITLE"));
    assert!(!doc.markdown.contains("TOP SECRET DRAFT NOTE"));
    assert!(!doc.markdown.contains("secret.png"));
    assert!(!doc.markdown.contains("Omitted step"));
    assert!(doc.markdown.contains("Visible body text."));
    assert!(doc.markdown.contains("public.png"));
    assert!(doc.markdown.contains("1. First visible"));
    assert!(doc.markdown.contains("2. Second visible"));
    assert_eq!(doc.local_images.len(), 1);
    assert!(doc.local_images[0].ends_with("public.png"));
}

#[test]
fn regression_scanned_publication_icon_serializes_as_base64_string_and_round_trips() {
    let mut pub_entry = make_pub(
        "p1",
        "Essay Blog",
        "https://blog.example.com",
        PublicationFormat::Leaflet,
        PathPattern::RkeyOnly,
    );
    pub_entry.icon_bytes = Some(vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A]);

    let serialized = serde_json::to_value(&pub_entry).expect("serialize pub");
    assert!(
        serialized["icon_bytes"].is_string(),
        "icon_bytes must serialize as a base64 string, got: {}",
        serialized["icon_bytes"]
    );
    let restored: ScannedPublication =
        serde_json::from_value(serialized).expect("deserialize pub");
    assert_eq!(restored.icon_bytes, pub_entry.icon_bytes);
}

#[test]
fn regression_inline_markdown_parser_emphasis_links_underline_comments_slug_and_headings() {
    // 1. Combined emphasis closers without leaking `*`
    let cases = [
        ("**bold *italic***", "bold italic"),
        ("*italic **bold***", "italic bold"),
        ("***bold italic** italic*", "bold italic italic"),
        ("***bold italic* bold**", "bold italic bold"),
    ];
    for (md, expected_plain) in cases {
        let buf = DocumentBuffer::from_markdown(md);
        let doc = extract_common_publish_doc(&buf.snapshot(), None, "Emphasis");
        let CommonBlock::Paragraph(ft) = &doc.blocks[0] else {
            panic!("expected paragraph for {md}");
        };
        assert_eq!(ft.plaintext, expected_plain, "failed emphasis case {md}");
        assert!(ft.facets.iter().any(|f| f.kind == FacetKind::Bold), "missing Bold in {md}");
        assert!(ft.facets.iter().any(|f| f.kind == FacetKind::Italic), "missing Italic in {md}");
    }

    // 2. Balanced brackets/parens + link title stripping + unsafe link filtering + underline
    let md = "See [a [b] c](https://en.wikipedia.org/wiki/Rust_(programming_language) \"Wiki\") and [bad](javascript:alert(1)) and [mail](mailto:hi@example.com 'Email') and <u>important</u>.";
    let buf = DocumentBuffer::from_markdown(md);
    let doc = extract_common_publish_doc(&buf.snapshot(), None, "Links");
    let CommonBlock::Paragraph(ft) = &doc.blocks[0] else {
        panic!("expected paragraph");
    };
    assert_eq!(ft.plaintext, "See a [b] c and bad and mail and important.");
    assert!(ft.facets.iter().any(|f| {
        f.kind == FacetKind::Link("https://en.wikipedia.org/wiki/Rust_(programming_language)".into())
            && &ft.plaintext[f.byte_start..f.byte_end] == "a [b] c"
    }));
    assert!(ft.facets.iter().any(|f| {
        f.kind == FacetKind::Link("mailto:hi@example.com".into())
            && &ft.plaintext[f.byte_start..f.byte_end] == "mail"
    }));
    assert!(
        !ft.facets
            .iter()
            .any(|f| matches!(&f.kind, FacetKind::Link(u) if u.starts_with("javascript:"))),
        "unsafe javascript: URI must not emit a link facet"
    );
    assert!(ft.facets.iter().any(|f| {
        f.kind == FacetKind::Underline && &ft.plaintext[f.byte_start..f.byte_end] == "important"
    }));

    // Underline maps to `#underline` across Leaflet, Offprint, and Pckt
    let empty_blobs = UploadedBlobMap::new();
    for (fmt, ns) in [
        (PublicationFormat::Leaflet, "pub.leaflet.richtext.facet"),
        (PublicationFormat::Offprint, "app.offprint.richtext.facet"),
        (PublicationFormat::Pckt, "blog.pckt.richtext.facet"),
    ] {
        let encoded = encode_content_for_format(
            fmt,
            &doc,
            &empty_blobs,
            "https://pds.example.test",
            "did:plc:alice",
        );
        let serialized = encoded.to_string();
        assert!(
            serialized.contains(&format!("{ns}#underline")),
            "{fmt:?} must encode FacetKind::Underline as {ns}#underline"
        );
        assert_wire_facets_valid(&encoded, ns);
    }

    // 3. Bare URLs stop on Unicode whitespace and CJK punctuation
    let cjk_buf = DocumentBuffer::from_markdown(
        "参照 https://example.com/path。次と https://example.org/a\u{3000}本文",
    );
    let cjk_doc = extract_common_publish_doc(&cjk_buf.snapshot(), None, "CJK");
    let CommonBlock::Paragraph(cjk_ft) = &cjk_doc.blocks[0] else {
        panic!("expected paragraph");
    };
    let links: Vec<&str> = cjk_ft
        .facets
        .iter()
        .filter_map(|f| match &f.kind {
            FacetKind::Link(u) => Some(u.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(links, vec!["https://example.com/path", "https://example.org/a"]);

    // 4. Single-line `<!-- folio:` with trailing text must not swallow the rest of the doc
    let comment_buf = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::text("<!-- folio:note --> Keep this line")),
        AnnotatedBlock::plain(BlockData::text("Following paragraph stays intact.")),
    ]);
    let comment_doc = extract_common_publish_doc(&comment_buf.snapshot(), None, "Comments");
    assert!(
        comment_doc.markdown.contains("Following paragraph stays intact."),
        "single-line closed folio comment must not swallow rest of doc: {:?}",
        comment_doc.markdown
    );

    // 5. Slug capped at 80 ASCII chars (no trailing dash) and whitespace-only heading skipped
    let long_title = "word-".repeat(30);
    let ws_heading_buf = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::heading(2, "   ")),
        AnnotatedBlock::plain(BlockData::text("Body only.")),
    ]);
    let ws_doc = extract_common_publish_doc(&ws_heading_buf.snapshot(), None, &long_title);
    assert!(ws_doc.slug.len() <= 80, "slug length {} > 80", ws_doc.slug.len());
    assert!(!ws_doc.slug.ends_with('-'));
    assert!(
        !ws_doc
            .blocks
            .iter()
            .any(|b| matches!(b, CommonBlock::Heading { .. })),
        "whitespace-only heading block must be skipped"
    );
}

#[tokio::test]
async fn regression_scanner_greengale_url_case_rfc3339_and_prefixed_rkey() {
    // 1. RFC 3339 timezone-aware publishedAt ordering
    let older_z = make_record(
        "at://did:plc:alice/site.standard.document/3doc1",
        json!({
            "publishedAt": "2026-06-15T12:00:00Z",
            "content": { "$type": "at.markpub.markdown" }
        }),
    );
    let newer_offset = make_record(
        "at://did:plc:alice/site.standard.document/3doc2",
        json!({
            "publishedAt": "2026-06-15T10:00:00-05:00",
            "content": { "$type": "pub.leaflet.content" }
        }),
    );
    assert_eq!(
        infer_publication_format("https://custom.example.com", &[&older_z, &newer_offset], false),
        (PublicationFormat::Leaflet, false),
        "10:00-05:00 (15:00Z) is newer than 12:00Z"
    );

    // 2. PathPattern::PrefixedRkey inferred for /<handle>/<rkey> (GreenGale)
    let gg_doc1 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25u",
        json!({ "path": "/alice.bsky.social/3mbfqhezge25u" }),
    );
    let gg_doc2 = make_record(
        "at://did:plc:alice/site.standard.document/3mbfqhezge25v",
        json!({ "path": "/alice.bsky.social/3mbfqhezge25v" }),
    );
    let pattern = infer_path_pattern(&[&gg_doc1, &gg_doc2], PublicationFormat::GreenGale);
    assert_eq!(
        pattern,
        PathPattern::PrefixedRkey {
            prefix: "/alice.bsky.social".to_owned(),
        }
    );
    assert_eq!(
        pattern.render("3tid000000001", "ignored-slug"),
        "/alice.bsky.social/3tid000000001"
    );

    // 3. Scanner: url-less app.greengale.publication does NOT falsely match unrelated pub,
    //    preferences.greengale marks GreenGale, and sibling URL matching is case-insensitive on scheme/host
    let mut rpc = MockAtprotoRpc::new("did:plc:alice");
    let pub_unrelated = make_record(
        "at://did:plc:alice/site.standard.publication/3unrel0000001",
        json!({
            "name": "Unrelated Static",
            "url": "https://unrelated.example.org"
        }),
    );
    let pub_prefs_gg = make_record(
        "at://did:plc:alice/site.standard.publication/3prefs0000001",
        json!({
            "name": "Prefs GreenGale",
            "url": "https://prefs.example.org",
            "preferences": { "greengale": { "theme": "paper" } }
        }),
    );
    let pub_case_url = make_record(
        "at://did:plc:alice/site.standard.publication/3case00000001",
        json!({
            "name": "Mixed Case",
            "url": "https://Mixed.Example.COM/Blog/"
        }),
    );
    let gg_no_url = make_record(
        "at://did:plc:alice/app.greengale.publication/3othergg00001",
        json!({ "$type": "app.greengale.publication" }),
    );
    let sibling_upper_scheme_host = make_record(
        "at://did:plc:alice/site.standard.document/3casepost0001",
        json!({
            "site": "HTTPS://mixed.example.com/Blog",
            "path": "/hello",
            "publishedAt": "2026-10-01T00:00:00Z",
            "content": { "$type": "app.offprint.content" }
        }),
    );
    rpc.add_page(
        "site.standard.publication",
        None,
        vec![pub_unrelated, pub_prefs_gg, pub_case_url],
        None,
    );
    rpc.add_page("app.greengale.publication", None, vec![gg_no_url], None);
    rpc.add_page(
        "site.standard.document",
        None,
        vec![sibling_upper_scheme_host],
        None,
    );

    let scanned = scan_publications(&mut rpc).await.expect("scan");
    let by_name: BTreeMap<&str, &ScannedPublication> =
        scanned.iter().map(|p| (p.name.as_str(), p)).collect();
    assert_eq!(
        by_name["Unrelated Static"].detected_format,
        PublicationFormat::Markpub,
        "url-less app.greengale.publication must not falsely mark unrelated publication as GreenGale"
    );
    assert_eq!(
        by_name["Prefs GreenGale"].detected_format,
        PublicationFormat::GreenGale,
        "preferences.greengale must detect GreenGale"
    );
    assert_eq!(
        by_name["Mixed Case"].detected_format,
        PublicationFormat::Offprint,
        "scheme/host URL comparison must be case-insensitive"
    );
}

#[tokio::test]
async fn bdd_scanner_path_votes_pagination_guards_greengale_and_icon_sizing() {
    // 1. Majority vote and tie fallback in infer_path_pattern + TID vs 13-letter English word
    let slug_doc_a = make_record(
        "at://did:plc:alice/site.standard.document/3doc000000001",
        json!({ "path": "/documentation" }),
    );
    let slug_doc_b = make_record(
        "at://did:plc:alice/site.standard.document/3doc000000002",
        json!({ "path": "/another-essay" }),
    );
    let prefixed_doc = make_record(
        "at://did:plc:alice/site.standard.document/3doc000000003",
        json!({ "path": "/posts/third" }),
    );
    assert_eq!(
        infer_path_pattern(&[&slug_doc_a, &slug_doc_b, &prefixed_doc], PublicationFormat::Leaflet),
        PathPattern::RootSlug,
        "2-to-1 majority must win over default Leaflet RkeyOnly"
    );
    assert_eq!(
        infer_path_pattern(&[&slug_doc_a, &prefixed_doc], PublicationFormat::Leaflet),
        PathPattern::RkeyOnly,
        "1-to-1 tie must fall back to default format pattern"
    );
    let tid_path_empty_uri = make_record("", json!({ "path": "/3mbfqhezge25u" }));
    assert_eq!(
        infer_path_pattern(&[&tid_path_empty_uri], PublicationFormat::Offprint),
        PathPattern::RkeyOnly,
        "13-char TID segment must be detected as RkeyOnly even without matching URI rkey"
    );
    let word_13_chars = make_record("", json!({ "path": "/documentation" }));
    assert_eq!(
        infer_path_pattern(&[&word_13_chars], PublicationFormat::Leaflet),
        PathPattern::RootSlug,
        "13-letter English slug must not be misclassified as a TID"
    );
    let short_12_chars = make_record("", json!({ "path": "/3mbfqhezge25" }));
    assert_eq!(
        infer_path_pattern(&[&short_12_chars], PublicationFormat::Leaflet),
        PathPattern::RootSlug
    );

    // 2. Pagination loop guards (empty cursor, empty page with cursor, repeated cursor)
    let mut loop_rpc = MockAtprotoRpc::new("did:plc:alice");
    let p_a = make_record(
        "at://did:plc:alice/site.standard.publication/3p1",
        json!({ "name": "Alpha", "url": "https://a.example.com" }),
    );
    let p_b = make_record(
        "at://did:plc:alice/site.standard.publication/3p2",
        json!({ "name": "Beta", "url": "https://b.example.com" }),
    );
    loop_rpc.add_page("site.standard.publication", None, vec![p_a], Some("cur-1"));
    loop_rpc.add_page(
        "site.standard.publication",
        Some("cur-1"),
        vec![p_b],
        Some("cur-1"),
    );
    loop_rpc.add_page("site.standard.document", None, vec![], Some("nonempty-on-empty"));
    loop_rpc.add_page("app.greengale.publication", None, vec![], Some(""));
    let looped = scan_publications(&mut loop_rpc).await.expect("scan terminates");
    assert_eq!(looped.len(), 2);

    // 3. GreenGale preference false/null vs rkey match, name fallbacks, and icon sizing bounds
    assert_scanner_greengale_name_fallbacks_and_icon_sizing().await;
}

async fn assert_scanner_greengale_name_fallbacks_and_icon_sizing() {
    let tmp = tempfile::tempdir().expect("tempdir");
    write_test_png(&tmp.path().join("wide.png"), 128, 32);
    write_test_png(&tmp.path().join("tall.png"), 32, 128);
    write_test_png(&tmp.path().join("small.png"), 32, 16);
    let wide_png = std::fs::read(tmp.path().join("wide.png")).expect("wide png");
    let tall_png = std::fs::read(tmp.path().join("tall.png")).expect("tall png");
    let small_png = std::fs::read(tmp.path().join("small.png")).expect("small png");

    let mut rpc = MockAtprotoRpc::new("did:plc:alice");
    let pub_gg_false = make_record(
        "at://did:plc:alice/site.standard.publication/3ggfalse00001",
        json!({
            "name": "   ",
            "url": "https://host-fallback.example.org/blog",
            "preferences": { "greengale": false },
            "icon": { "ref": { "$link": "bafywide" }, "size": MAX_ICON_BYTES }
        }),
    );
    let pub_gg_null = make_record(
        "at://did:plc:alice/site.standard.publication/3ggnull000001",
        json!({
            "url": "not-a-valid-url",
            "preferences": { "greengale": null },
            "icon": { "ref": { "$link": "bafytall" }, "size": 512 }
        }),
    );
    let pub_gg_rkey = make_record(
        "at://did:plc:alice/site.standard.publication/3sharedrkey01",
        json!({
            "name": "Rkey GreenGale",
            "url": "https://custom-rkey.example.org",
            "icon": { "ref": { "$link": "bafysmall" }, "size": 256 }
        }),
    );
    let pub_untitled = make_record(
        "",
        json!({
            "url": "not-a-valid-url",
            "icon": { "ref": { "$link": "bafyempty" }, "size": 10 }
        }),
    );
    let pub_undeclared_huge_icon = make_record(
        "at://did:plc:alice/site.standard.publication/3huge00000001",
        json!({
            "name": "Huge Undeclared Icon",
            "url": "https://huge.example.org",
            "icon": { "ref": { "$link": "bafyhugenoheader" } }
        }),
    );
    let gg_by_rkey = make_record(
        "at://did:plc:alice/app.greengale.publication/3sharedrkey01",
        json!({ "$type": "app.greengale.publication", "url": "https://different.example.org" }),
    );
    let gg_empty_rkey = make_record(
        "",
        json!({ "$type": "app.greengale.publication" }),
    );
    rpc.add_page(
        "site.standard.publication",
        None,
        vec![
            pub_gg_false,
            pub_gg_null,
            pub_gg_rkey,
            pub_untitled,
            pub_undeclared_huge_icon,
        ],
        None,
    );
    rpc.add_page(
        "app.greengale.publication",
        None,
        vec![gg_by_rkey, gg_empty_rkey],
        None,
    );
    let mut exact_max_png = small_png.clone();
    exact_max_png.resize(MAX_ICON_BYTES, 0);
    let mut over_max_png = small_png.clone();
    over_max_png.resize(MAX_ICON_BYTES + 1, 0);
    rpc.blobs.insert("bafywide".to_owned(), Ok(wide_png));
    rpc.blobs.insert("bafytall".to_owned(), Ok(tall_png));
    rpc.blobs.insert("bafysmall".to_owned(), Ok(exact_max_png));
    rpc.blobs.insert("bafyempty".to_owned(), Ok(Vec::new()));
    rpc.blobs.insert("bafyhugenoheader".to_owned(), Ok(over_max_png));

    let pubs = scan_publications(&mut rpc).await.expect("scan succeeds");
    let by_name: BTreeMap<&str, &ScannedPublication> =
        pubs.iter().map(|p| (p.name.as_str(), p)).collect();

    // Name fallbacks: host -> rkey -> "Untitled Publication"
    let host_pub = by_name["host-fallback.example.org"];
    assert_eq!(host_pub.detected_format, PublicationFormat::Markpub);
    let wide_icon = image::load_from_memory(
        host_pub.icon_bytes.as_deref().expect("exact MAX_ICON_BYTES must be accepted"),
    )
    .expect("wide decoded");
    assert_eq!((wide_icon.width(), wide_icon.height()), (64, 16));

    let rkey_name_pub = by_name["3ggnull000001"];
    assert_eq!(rkey_name_pub.detected_format, PublicationFormat::Markpub);
    let tall_icon = image::load_from_memory(
        rkey_name_pub.icon_bytes.as_deref().expect("tall icon"),
    )
    .expect("tall decoded");
    assert_eq!((tall_icon.width(), tall_icon.height()), (16, 64));

    let gg_rkey_pub = by_name["Rkey GreenGale"];
    assert_eq!(gg_rkey_pub.detected_format, PublicationFormat::GreenGale);
    let small_icon = image::load_from_memory(
        gg_rkey_pub.icon_bytes.as_deref().expect("small icon"),
    )
    .expect("small decoded");
    assert_eq!((small_icon.width(), small_icon.height()), (32, 16));

    let untitled_pub = by_name["Untitled Publication"];
    assert_eq!(untitled_pub.detected_format, PublicationFormat::Markpub);
    assert_eq!(untitled_pub.icon_bytes, None);

    let huge_pub = by_name["Huge Undeclared Icon"];
    assert_eq!(
        huge_pub.icon_bytes, None,
        "blob exceeding MAX_ICON_BYTES without declared size must be rejected"
    );
}

#[test]
fn bdd_drivers_facets_headings_code_lists_blockquotes_alt_and_markdown_rewriting() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let img_a = tmp.path().join("with-alt.png");
    let img_b = tmp.path().join("no-alt.png");
    write_test_png(&img_a, 100, 50);
    write_test_png(&img_b, 80, 40);

    let mut blobs = UploadedBlobMap::new();
    blobs.insert(
        img_a.clone(),
        sample_blob("bafywithalt", "image/png", 1024, 100, 50),
    );
    blobs.insert(
        img_b.clone(),
        sample_blob("bafynoalt", "image/png", 1024, 80, 40),
    );

    let doc = CommonPublishDoc {
        title: "Driver Edge Coverage".to_owned(),
        description: None,
        tags: Vec::new(),
        slug: "driver-edge-coverage".to_owned(),
        markdown: "Escaped \\![e](with-alt.png) and `![c](with-alt.png)` and `` `![d](with-alt.png)` `` and `unclosed\n![Has alt](with-alt.png) ![Remote](https://cdn.example.com/r.png) ![Empty]()\n![ ](no-alt.png)".to_owned(),
        text_content: "Driver Edge Coverage".to_owned(),
        doc_dir: Some(tmp.path().to_path_buf()),
        blocks: vec![
            CommonBlock::Heading {
                level: 2,
                text: FacetedText {
                    plaintext: "Plain heading".to_owned(),
                    facets: vec![CommonFacet {
                        byte_start: 3,
                        byte_end: 3,
                        kind: FacetKind::Bold,
                    }],
                },
            },
            CommonBlock::Heading {
                level: 2,
                text: FacetedText {
                    plaintext: "Styled heading".to_owned(),
                    facets: vec![CommonFacet {
                        byte_start: 0,
                        byte_end: 6,
                        kind: FacetKind::Bold,
                    }],
                },
            },
            CommonBlock::CodeBlock {
                language: Some("   ".to_owned()),
                code: "plain code".to_owned(),
            },
            CommonBlock::BulletList {
                items: vec![CommonListItem {
                    text: FacetedText {
                        plaintext: "Bullet text".to_owned(),
                        facets: Vec::new(),
                    },
                    checked: None,
                }],
            },
            CommonBlock::TaskList {
                items: vec![CommonListItem {
                    text: FacetedText {
                        plaintext: "Task item".to_owned(),
                        facets: Vec::new(),
                    },
                    checked: Some(true),
                }],
            },
            CommonBlock::Blockquote {
                paragraphs: vec![
                    FacetedText {
                        plaintext: "First quote".to_owned(),
                        facets: Vec::new(),
                    },
                    FacetedText {
                        plaintext: "Second bold quote".to_owned(),
                        facets: vec![CommonFacet {
                            byte_start: 7,
                            byte_end: 11,
                            kind: FacetKind::Bold,
                        }],
                    },
                ],
            },
            CommonBlock::Image {
                source: ImageSource::LocalFile(img_a.clone()),
                alt: "Alt description".to_owned(),
            },
            CommonBlock::Image {
                source: ImageSource::LocalFile(img_b.clone()),
                alt: "   ".to_owned(),
            },
        ],
        local_images: vec![img_a, img_b],
    };

    // Leaflet: heading facet presence/absence, zero-length facet dropped, blank code language omitted,
    // non-empty list items, and multi-paragraph blockquote join with shifted facet offsets.
    let leaflet = encode_content_for_format(
        PublicationFormat::Leaflet,
        &doc,
        &blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let l_blocks = leaflet["pages"][0]["blocks"].as_array().expect("leaflet blocks");
    assert!(l_blocks[0]["block"].get("facets").is_none());
    assert_eq!(l_blocks[1]["block"]["facets"].as_array().expect("heading facets").len(), 1);
    assert!(l_blocks[2]["block"].get("language").is_none());
    let l_list_children = l_blocks[3]["block"]["children"].as_array().expect("leaflet list items");
    assert_eq!(l_list_children.len(), 1);
    assert_eq!(l_list_children[0]["content"]["plaintext"], "Bullet text");
    let l_quote = &l_blocks[5]["block"];
    let l_quote_text = l_quote["plaintext"].as_str().expect("quote text");
    assert_eq!(l_quote_text, "First quote\n\nSecond bold quote");
    let q_facet = &l_quote["facets"][0]["index"];
    let start = q_facet["byteStart"].as_u64().expect("start") as usize;
    let end = q_facet["byteEnd"].as_u64().expect("end") as usize;
    assert_eq!(&l_quote_text[start..end], "bold");

    // Offprint: list items + task checked + multi-paragraph blockquote
    let offprint = encode_content_for_format(
        PublicationFormat::Offprint,
        &doc,
        &blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let o_items = offprint["items"].as_array().expect("offprint items");
    assert_eq!(o_items[3]["children"][0]["content"]["plaintext"], "Bullet text");
    assert_eq!(o_items[4]["children"][0]["checked"], true);
    assert_eq!(o_items[5]["content"][1]["plaintext"], "Second bold quote");

    // Pckt: non-empty alt included, blank alt omitted, list items non-empty, blockquote shifted
    assert_pckt_greengale_and_markpub_edge_cases(&doc, &blobs);
}

fn assert_pckt_greengale_and_markpub_edge_cases(doc: &CommonPublishDoc, blobs: &UploadedBlobMap) {
    let pckt = encode_content_for_format(
        PublicationFormat::Pckt,
        doc,
        blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let p_items = pckt["items"].as_array().expect("pckt items");
    assert_eq!(p_items[3]["content"][0]["content"][0]["plaintext"], "Bullet text");
    assert_eq!(p_items[6]["attrs"]["alt"], "Alt description");
    assert!(p_items[7]["attrs"].get("alt").is_none());

    // GreenGale: blobs include non-empty alt and omit blank alt; Markdown rewriting skips escapes & code
    let gg = build_greengale_document_record(
        doc,
        blobs,
        &GreenGaleDocumentBuildArgs {
            publication_url: "https://garden.example.com",
            path: "/alice/3tid",
            published_at: "2026-12-13T00:00:00Z",
            pds_url: "https://pds.example.test",
            did: "did:plc:alice",
        },
    );
    let gg_blobs = gg["blobs"].as_array().expect("gg blobs");
    assert_eq!(gg_blobs[0]["alt"], "Alt description");
    assert!(gg_blobs[1].get("alt").is_none());
    let gg_md = gg["content"].as_str().expect("gg markdown");
    assert!(!gg_md.starts_with('\n'), "rewritten markdown must not gain a leading newline");
    assert!(gg_md.contains("Escaped \\![e](with-alt.png)"));
    assert!(gg_md.contains("`![c](with-alt.png)`"));
    assert!(gg_md.contains("`` `![d](with-alt.png)` ``"));
    assert!(gg_md.contains("![Remote](https://cdn.example.com/r.png)"));
    assert!(gg_md.contains("![Empty]()"));
    assert!(gg_md.contains("\n![Has alt](https://pds.example.test/xrpc/com.atproto.sync.getBlob?did=did:plc:alice&cid=bafywithalt)"));
    assert!(gg_md.contains("\n![ ](https://pds.example.test/xrpc/com.atproto.sync.getBlob?did=did:plc:alice&cid=bafynoalt)"));

    // Markpub with empty pds_url or did leaves markdown unchanged
    let mp_no_pds = encode_content_for_format(
        PublicationFormat::Markpub,
        doc,
        blobs,
        "",
        "did:plc:alice",
    );
    assert_eq!(mp_no_pds["text"]["markdown"], doc.markdown);
    let mp_no_did = encode_content_for_format(
        PublicationFormat::Markpub,
        doc,
        blobs,
        "https://pds.example.test",
        "   ",
    );
    assert_eq!(mp_no_did["text"]["markdown"], doc.markdown);
}

#[tokio::test]
async fn bdd_publisher_image_limits_and_all_format_validators() {
    let tmp = tempfile::tempdir().expect("tempdir");

    // 1. Empty publications list must upload ZERO blobs even when doc has local images
    let img_ok = tmp.path().join("ok.png");
    write_test_png(&img_ok, 16, 16);
    let buf_ok = DocumentBuffer::from_markdown("![Ok](ok.png)");
    let doc_ok = extract_common_publish_doc(&buf_ok.snapshot(), Some(tmp.path()), "Empty Pubs");
    let mut rpc_empty = MockAtprotoRpc::new("did:plc:alice");
    let empty_results = publish_to_publications(
        &mut rpc_empty,
        &PublishRequest {
            doc: doc_ok,
            publications: Vec::new(),
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T00:00:00Z".to_owned(),
        },
    )
    .await;
    assert!(empty_results.is_empty());
    assert!(rpc_empty.upload_blob_calls.is_empty());

    // 2. Exact 1,000,000-byte valid BMP succeeds while 1,000,001-byte BMP fails
    let mut exact_bmp = vec![0u8; 1_000_000];
    exact_bmp[0..2].copy_from_slice(b"BM");
    exact_bmp[14..18].copy_from_slice(&40u32.to_le_bytes());
    exact_bmp[18..22].copy_from_slice(&31i32.to_le_bytes());
    exact_bmp[22..26].copy_from_slice(&(-43i32).to_le_bytes());
    std::fs::write(tmp.path().join("exact_limit.bmp"), &exact_bmp).expect("exact bmp");

    let mut over_bmp = exact_bmp.clone();
    over_bmp.push(0);
    std::fs::write(tmp.path().join("over_limit.bmp"), &over_bmp).expect("over bmp");

    // 3. Valid formats with distinct dimensions: GIF87a (17x23), BMP OS/2 DIB12 (19x29),
    //    TIFF BE (1x1), AVIF avis (1x1), SVG with xml/comment/doctype + width/height (120x80),
    //    SVG with viewBox (240x160), and self-closing SVG (16x16).
    let mut gif87 = b"GIF87a".to_vec();
    gif87.extend_from_slice(&17u16.to_le_bytes());
    gif87.extend_from_slice(&23u16.to_le_bytes());
    gif87.extend_from_slice(&[0u8; 6]);
    std::fs::write(tmp.path().join("g87.gif"), &gif87).expect("gif87");

    let mut bmp12 = vec![0u8; 26];
    bmp12[0..2].copy_from_slice(b"BM");
    bmp12[14..18].copy_from_slice(&12u32.to_le_bytes());
    bmp12[18..20].copy_from_slice(&19u16.to_le_bytes());
    bmp12[20..22].copy_from_slice(&29u16.to_le_bytes());
    std::fs::write(tmp.path().join("os2.bmp"), &bmp12).expect("bmp12");

    let tiff_be = [b'M', b'M', 0x00, 0x2a, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00];
    std::fs::write(tmp.path().join("be.tiff"), tiff_be).expect("tiff be");

    let avis: &[u8] = b"\x00\x00\x00\x14ftypavis\x00\x00\x00\x00avis";
    std::fs::write(tmp.path().join("seq.avif"), avis).expect("avis");

    let svg_prolog = "<?xml version=\"1.0\"?><!-- note --><!DOCTYPE svg><svg width=\"120\" height=\"80\"></svg>";
    std::fs::write(tmp.path().join("prolog.svg"), svg_prolog).expect("svg prolog");

    let svg_vb = "<svg viewBox=\"0 0 240 160\"></svg>";
    std::fs::write(tmp.path().join("vb.svg"), svg_vb).expect("svg vb");

    let svg_self = "<svg width=\"16\" height=\"16\"/>";
    std::fs::write(tmp.path().join("self.svg"), svg_self).expect("svg self");

    let svg_single_quote = "<svg width='60.5px' height='40px'></svg>";
    std::fs::write(tmp.path().join("sq.svg"), svg_single_quote).expect("svg sq");

    let svg_bare = "<svg></svg>";
    std::fs::write(tmp.path().join("bare.svg"), svg_bare).expect("svg bare");

    let svg_zero_attr_fallback = "<svg width=\"0\" height=\"80\" viewBox=\"0 0 0 100\"></svg>";
    std::fs::write(tmp.path().join("zero_attr.svg"), svg_zero_attr_fallback).expect("svg zero");

    let avif_exact_12: &[u8] = b"\x00\x00\x00\x0cftypavif";
    std::fs::write(tmp.path().join("min12.avif"), avif_exact_12).expect("avif 12");

    let mut gif_exact_14 = b"GIF89a".to_vec();
    gif_exact_14.extend_from_slice(&14u16.to_le_bytes());
    gif_exact_14.extend_from_slice(&15u16.to_le_bytes());
    gif_exact_14.extend_from_slice(&[0u8; 4]);
    std::fs::write(tmp.path().join("min14.gif"), &gif_exact_14).expect("gif 14");

    let valid_md = "![L](exact_limit.bmp)\n\n![G](g87.gif)\n\n![B](os2.bmp)\n\n![T](be.tiff)\n\n![A](seq.avif)\n\n![S1](prolog.svg)\n\n![S2](vb.svg)\n\n![S3](self.svg)\n\n![S4](sq.svg)\n\n![S5](bare.svg)\n\n![S6](zero_attr.svg)\n\n![A2](min12.avif)\n\n![G2](min14.gif)";
    let buf_valid = DocumentBuffer::from_markdown(valid_md);
    let doc_valid = extract_common_publish_doc(&buf_valid.snapshot(), Some(tmp.path()), "Valid All");
    let leaflet_pub = make_pub(
        "p-dims",
        "Dims Pub",
        "https://dims.leaflet.pub",
        PublicationFormat::Leaflet,
        PathPattern::RkeyOnly,
    );
    let mut rpc_valid = MockAtprotoRpc::new("did:plc:alice");
    let valid_res = publish_to_publications(
        &mut rpc_valid,
        &PublishRequest {
            doc: doc_valid,
            publications: vec![leaflet_pub.clone()],
            existing_links: BTreeMap::new(),
            now_iso8601: "2026-12-13T00:00:00Z".to_owned(),
        },
    )
    .await;
    assert!(valid_res[0].outcome.is_ok(), "unexpected error: {:?}", valid_res[0].outcome);
    let blocks = rpc_valid.writes[0].record["content"]["pages"][0]["blocks"]
        .as_array()
        .expect("blocks");
    let ratios: Vec<(u64, u64)> = blocks
        .iter()
        .map(|b| {
            let ar = &b["block"]["aspectRatio"];
            (ar["width"].as_u64().unwrap(), ar["height"].as_u64().unwrap())
        })
        .collect();
    assert_eq!(
        ratios,
        vec![
            (31, 43),
            (17, 23),
            (19, 29),
            (1, 1),
            (1, 1),
            (120, 80),
            (240, 160),
            (16, 16),
            (61, 40),
            (1, 1),
            (1, 1),
            (1, 1),
            (14, 15),
        ]
    );
    // Generated TID must encode a real post-2020 Unix timestamp (first base32 char >= '3').
    let tid = generate_tid();
    assert!(
        tid.as_bytes()[0] >= b'3',
        "TID `{tid}` must encode current Unix timestamp"
    );

    // 4. Reject invalid/boundary image files across every validator
    assert_invalid_image_validators_reject(tmp.path(), &leaflet_pub, over_bmp).await;
}

async fn assert_invalid_image_validators_reject(
    dir: &Path,
    leaflet_pub: &ScannedPublication,
    over_bmp: Vec<u8>,
) {
    let invalid_cases: Vec<(&str, Vec<u8>)> = vec![
        ("over_limit.bmp", over_bmp),
        ("gif_short.gif", b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec()),
        ("gif_zero_w.gif", b"GIF89a\x00\x00\x05\x00\x00\x00\x00\x00".to_vec()),
        ("gif_zero_h.gif", b"GIF89a\x05\x00\x00\x00\x00\x00\x00\x00".to_vec()),
        ("bmp_short.bmp", vec![b'B', b'M', 0, 0, 0, 0, 0, 0, 0, 0]),
        ("bmp_bad_dib.bmp", {
            let mut b = vec![0u8; 26];
            b[0..2].copy_from_slice(b"BM");
            b[14..18].copy_from_slice(&20u32.to_le_bytes());
            b
        }),
        ("bmp12_zero_w.bmp", {
            let mut b = vec![0u8; 26];
            b[0..2].copy_from_slice(b"BM");
            b[14..18].copy_from_slice(&12u32.to_le_bytes());
            b[20..22].copy_from_slice(&10u16.to_le_bytes());
            b
        }),
        ("bmp12_zero_h.bmp", {
            let mut b = vec![0u8; 26];
            b[0..2].copy_from_slice(b"BM");
            b[14..18].copy_from_slice(&12u32.to_le_bytes());
            b[18..20].copy_from_slice(&10u16.to_le_bytes());
            b
        }),
        ("bmp40_zero_h.bmp", {
            let mut b = vec![0u8; 26];
            b[0..2].copy_from_slice(b"BM");
            b[14..18].copy_from_slice(&40u32.to_le_bytes());
            b[18..22].copy_from_slice(&10i32.to_le_bytes());
            b
        }),
        ("bmp40_zero_w.bmp", {
            let mut b = vec![0u8; 26];
            b[0..2].copy_from_slice(b"BM");
            b[14..18].copy_from_slice(&40u32.to_le_bytes());
            b[22..26].copy_from_slice(&10i32.to_le_bytes());
            b
        }),
        ("bmp52_valid_or_not.bmp", {
            let mut b = vec![0u8; 26];
            b[0..2].copy_from_slice(b"BM");
            b[14..18].copy_from_slice(&40u32.to_le_bytes());
            b[18..22].copy_from_slice(&(-5i32).to_le_bytes());
            b[22..26].copy_from_slice(&10i32.to_le_bytes());
            b
        }),
        ("tiff_short.tiff", vec![b'I', b'I', 0x2a, 0x00, 8, 0, 0]),
        ("tiff_bad_ifd.tiff", vec![b'I', b'I', 0x2a, 0x00, 4, 0, 0, 0, 0, 0]),
        ("tiff_oob_ifd.tiff", vec![b'I', b'I', 0x2a, 0x00, 9, 0, 0, 0, 0, 0]),
        ("avif_short.avif", b"\x00\x00\x00\x0bftypavi".to_vec()),
        ("avif_box_small.avif", b"\x00\x00\x00\x08ftypavif".to_vec()),
        ("avif_box_big.avif", b"\x00\x00\x00\x40ftypavif".to_vec()),
        ("avif_wrong_brand.avif", b"\x00\x00\x00\x10ftypmp41\x00\x00\x00\x00".to_vec()),
        ("svg_bad_tag.svg", b"<svgx></svg>".to_vec()),
        ("svg_unclosed.svg", b"<svg width=\"10\" height=\"10\">".to_vec()),
    ];
    for (name, data) in invalid_cases {
        std::fs::write(dir.join(name), &data).expect("write invalid");
        let buf = DocumentBuffer::from_markdown(&format!("![Bad]({name})"));
        let doc = extract_common_publish_doc(&buf.snapshot(), Some(dir), "Bad");
        let mut rpc = MockAtprotoRpc::new("did:plc:alice");
        let res = publish_to_publications(
            &mut rpc,
            &PublishRequest {
                doc,
                publications: vec![leaflet_pub.clone()],
                existing_links: BTreeMap::new(),
                now_iso8601: "2026-12-13T00:00:00Z".to_owned(),
            },
        )
        .await;
        assert!(
            res[0].outcome.is_err(),
            "invalid image `{name}` must be rejected"
        );
        assert!(
            rpc.upload_blob_calls.is_empty(),
            "invalid image `{name}` must never call uploadBlob"
        );
    }
}

#[test]
fn regression_leaflet_and_offprint_preserve_remote_images_as_linked_text_fallbacks() {
    let buf = DocumentBuffer::from_blocks(vec![
        BlockData::Image {
            alt: "Diagram A".to_owned(),
            path: "https://cdn.example.test/diagram.png".to_owned(),
            raw_edit: None,
        },
        BlockData::Image {
            alt: String::new(),
            path: "https://cdn.example.test/bare.png".to_owned(),
            raw_edit: None,
        },
        BlockData::Image {
            alt: "Unsafe".to_owned(),
            path: "http://".to_owned(),
            raw_edit: None,
        },
    ]);
    let doc = extract_common_publish_doc(&buf.snapshot(), None, "Remote Images");
    let blobs = UploadedBlobMap::new();

    let leaflet = encode_content_for_format(
        PublicationFormat::Leaflet,
        &doc,
        &blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let l_blocks = leaflet["pages"][0]["blocks"].as_array().expect("leaflet blocks");
    assert_eq!(l_blocks.len(), 2, "safe remote images preserved, malformed http:// dropped");
    assert_eq!(l_blocks[0]["block"]["$type"], "pub.leaflet.blocks.text");
    assert_eq!(l_blocks[0]["block"]["plaintext"], "Diagram A");
    assert_eq!(
        l_blocks[0]["block"]["facets"][0]["features"][0]["uri"],
        "https://cdn.example.test/diagram.png"
    );
    assert_eq!(
        l_blocks[1]["block"]["plaintext"],
        "https://cdn.example.test/bare.png"
    );
    assert_wire_facets_valid(&leaflet, "pub.leaflet.richtext.facet");

    let offprint = encode_content_for_format(
        PublicationFormat::Offprint,
        &doc,
        &blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let o_items = offprint["items"].as_array().expect("offprint items");
    assert_eq!(o_items.len(), 2);
    assert_eq!(o_items[0]["$type"], "app.offprint.block.text");
    assert_eq!(o_items[0]["plaintext"], "Diagram A");
    assert_eq!(
        o_items[0]["facets"][0]["features"][0]["uri"],
        "https://cdn.example.test/diagram.png"
    );
    assert_wire_facets_valid(&offprint, "app.offprint.richtext.facet");

    let pckt = encode_content_for_format(
        PublicationFormat::Pckt,
        &doc,
        &blobs,
        "https://pds.example.test",
        "did:plc:alice",
    );
    let p_items = pckt["items"].as_array().expect("pckt items");
    assert_eq!(p_items.len(), 2, "Pckt also drops malformed http:// remote image");
}

#[test]
fn regression_markdown_publish_preserves_code_blank_lines_and_bracketed_image_alt() {
    let code_body = "fn alpha() {}\n\n\nfn beta() {}";
    let buf = DocumentBuffer::from_blocks(vec![
        BlockData::code("rust", code_body),
        BlockData::Image {
            alt: "Fig [1] (overview)".to_owned(),
            path: "fig_0.png".to_owned(),
            raw_edit: None,
        },
    ]);
    let doc_dir = Path::new("/virtual/docdir");
    let doc = extract_common_publish_doc(&buf.snapshot(), Some(doc_dir), "Code And Image");
    assert_eq!(doc.local_images.len(), 1);
    let mut blobs = UploadedBlobMap::new();
    blobs.insert(
        doc.local_images[0].clone(),
        sample_blob("bafybracket001", "image/png", 128, 2, 2),
    );

    let gg = build_greengale_document_record(
        &doc,
        &blobs,
        &GreenGaleDocumentBuildArgs {
            publication_url: "https://greengale.app/alice",
            path: "/posts/test",
            published_at: "2026-12-14T00:00:00Z",
            pds_url: "https://pds.example.test",
            did: "did:plc:alice",
        },
    );
    let md = gg["content"].as_str().expect("GreenGale markdown");
    assert!(
        md.contains(code_body),
        "consecutive blank lines inside fenced code block must survive clean_publish_markdown"
    );
    assert!(
        md.contains("cid=bafybracket001"),
        "bracketed image alt must not break CommonMark local-image blob rewriting: {md}"
    );
}
