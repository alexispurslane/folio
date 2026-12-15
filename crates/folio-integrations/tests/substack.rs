//! Level 1 BDD scenarios and Level 2 stateless PBTs for `folio_integrations::substack`
//! (URL normalization, config store, inline-math converter, ProseMirror JSON driver, and
//! authenticated one-shot `127.0.0.1` browser-extension bridge).

use folio_core::{BlockData, DocumentBuffer};
use folio_integrations::publish::{
    CommonBlock, CommonFacet, CommonPublishDoc, FacetKind, FacetedText, extract_common_publish_doc,
};
use folio_integrations::substack::{
    DiscoveredSubstackPublication, InlineMathFallback, RasterizedBlockImage,
    SUBSTACK_LATEX_MAX_CHARS, SubstackAccountConfig, SubstackBridgeServer, SubstackBuildArgs,
    SubstackConversionNotice, SubstackPublication, analyze_substack_conversions,
    build_substack_draft_payload, candidate_bundle_dirs_for_exe, convert_inline_math_for_substack,
    is_mozilla_signed_xpi, is_substack_subdomain_host, materialize_substack_extension,
    normalize_substack_publication_url, parse_substack_target_id,
    resolve_bundled_extension_dir_with_policy, substack_blocks_requiring_rasterization, substack_target_id,
};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

fn tiny_png_bytes() -> Vec<u8> {
    let mut out = Vec::new();
    let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([255, 255, 255, 255]));
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    image::ImageEncoder::write_image(encoder, img.as_raw(), 2, 2, image::ExtendedColorType::Rgba8)
        .expect("encode tiny png");
    out
}

fn send_raw_http(port: u16, request: &str) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback bridge");
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .expect("set timeout");
    stream.write_all(request.as_bytes()).expect("write request");
    let mut buf = Vec::new();
    match stream.read_to_end(&mut buf) {
        Ok(_) => {}
        Err(err)
            if err.kind() == std::io::ErrorKind::ConnectionReset
                && buf.windows(4).any(|w| w == b"\r\n\r\n") => {}
        Err(err) => panic!("read response: {err:?}"),
    }
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header separator");
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let body = buf[split + 4..].to_vec();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .expect("HTTP status code");
    (status, head, body)
}

fn collect_prosemirror_nodes<'a>(node: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(node);
    if let Some(arr) = node.get("content").and_then(Value::as_array) {
        for child in arr {
            collect_prosemirror_nodes(child, out);
        }
    }
}

// =========================================================================
// Level 1 BDD scenarios
// =========================================================================

#[test]
fn given_substack_urls_and_slugs_when_normalized_then_accepts_valid_origins_and_rejects_unsafe_schemes()
{
    assert_eq!(
        normalize_substack_publication_url("alexis").expect("slug"),
        "https://alexis.substack.com"
    );
    assert_eq!(
        normalize_substack_publication_url("good-123").expect("hyphenated slug"),
        "https://good-123.substack.com"
    );
    assert_eq!(
        normalize_substack_publication_url("alexis.substack.com").expect("bare subdomain"),
        "https://alexis.substack.com"
    );
    assert_eq!(
        normalize_substack_publication_url("essays.example.org").expect("bare custom domain"),
        "https://essays.example.org"
    );
    assert_eq!(
        normalize_substack_publication_url("Alexis.Substack.com/publish/posts?foo=1#bar")
            .expect("subdomain url"),
        "https://alexis.substack.com"
    );
    assert_eq!(
        normalize_substack_publication_url("https://essays.example.org/p/hello/")
            .expect("custom domain"),
        "https://essays.example.org"
    );
    assert_eq!(
        parse_substack_target_id("substack:https://alexis.substack.com"),
        Some("https://alexis.substack.com")
    );
    assert_eq!(
        parse_substack_target_id("at://did:plc:abc/site.standard.publication/r1"),
        None
    );
    assert!(is_substack_subdomain_host("alexis.substack.com"));
    assert!(!is_substack_subdomain_host(".substack.com"));
    assert!(!is_substack_subdomain_host("a.b.substack.com"));
    assert!(!is_substack_subdomain_host("substack.com"));
    assert!(!is_substack_subdomain_host("www.substack.com"));
    assert!(!is_substack_subdomain_host("-bad.substack.com"));
    assert!(!is_substack_subdomain_host("bad_.substack.com"));
    assert!(!is_substack_subdomain_host("essays.example.org"));

    assert_eq!(
        normalize_substack_publication_url("https://alexis.substack.com:443").expect("default 443"),
        "https://alexis.substack.com"
    );

    let too_long_slug = "a".repeat(64);
    for bad in [
        "",
        "   ",
        "-leading",
        "trailing-",
        "bad_slug",
        too_long_slug.as_str(),
        "a/b",
        "foo:bar",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "http://insecure.example.com",
        "https://user:pass@alexis.substack.com",
        "https://onlyuser@alexis.substack.com",
        "https://:onlypass@alexis.substack.com",
        "https://127.0.0.1",
        "https://localhost",
        "https://foo.localhost",
        "https://a..b.example.org",
        "https://alexis.substack.com:8443",
        "https://notes.example.org:8443",
        "https://substack.com",
        "https://www.substack.com",
        "not a url with spaces",
    ] {
        assert!(
            normalize_substack_publication_url(bad).is_err(),
            "expected {bad:?} to be rejected"
        );
    }

    let default_sub = SubstackPublication::from_url("alexis", None).expect("default slug pub");
    assert_eq!(default_sub.name, "Alexis");
    let default_custom =
        SubstackPublication::from_url("https://notes.example.org", None).expect("default custom");
    assert_eq!(default_custom.name, "notes.example.org");
}

#[test]
fn given_substack_conversion_notice_when_formatted_then_tracks_empty_singular_plural_and_combined_counts()
{
    let empty = SubstackConversionNotice::default();
    assert!(empty.is_empty());
    assert_eq!(empty.summary_label(), None);

    let one_table = SubstackConversionNotice {
        rasterized_table_count: 1,
        ..SubstackConversionNotice::default()
    };
    assert!(!one_table.is_empty());
    assert_eq!(
        one_table.summary_label().as_deref(),
        Some("Substack: 1 table rendered as PNG")
    );

    let two_tables_two_math = SubstackConversionNotice {
        rasterized_table_count: 2,
        rasterized_math_count: 2,
        inline_math_unicode_count: 1,
        inline_math_code_count: 2,
    };
    assert!(!two_tables_two_math.is_empty());
    assert_eq!(
        two_tables_two_math.summary_label().as_deref(),
        Some(
            "Substack: 2 tables rendered as PNG · 2 long equations rendered as PNG · 3 inline equations converted"
        )
    );

    let one_math = SubstackConversionNotice {
        rasterized_math_count: 1,
        ..SubstackConversionNotice::default()
    };
    assert!(!one_math.is_empty());
    assert_eq!(
        one_math.summary_label().as_deref(),
        Some("Substack: 1 long equation rendered as PNG")
    );

    let one_code = SubstackConversionNotice {
        inline_math_code_count: 1,
        ..SubstackConversionNotice::default()
    };
    assert!(!one_code.is_empty());
    assert_eq!(
        one_code.summary_label().as_deref(),
        Some("Substack: 1 inline equation converted")
    );
}

#[test]
fn given_substack_config_when_upserted_saved_loaded_and_removed_then_persists_cleanly() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("substack_config.json");

    let mut cfg = SubstackAccountConfig::default();
    let p1 = SubstackPublication::from_url("alexis", Some("Alexis Notes")).expect("p1");
    let p2 = SubstackPublication::from_url("https://blog.example.org", None).expect("p2");
    assert!(!p1.custom_domain);
    assert!(p2.custom_domain);
    assert_eq!(p1.id, substack_target_id("https://alexis.substack.com"));
    assert_eq!(p2.id, substack_target_id("https://blog.example.org"));

    cfg.upsert_publication(p1.clone());
    cfg.upsert_publication(p2.clone());
    // Upserting the same origin updates display name in place without duplicating
    let p1_renamed =
        SubstackPublication::from_url("https://alexis.substack.com/", Some("Alexis Essays"))
            .expect("p1 renamed");
    cfg.upsert_publication(p1_renamed.clone());
    assert_eq!(cfg.publications.len(), 2);
    assert_eq!(cfg.publications[0].name, "Alexis Essays");

    cfg.save(&path).expect("save config");
    let loaded = SubstackAccountConfig::load(&path)
        .expect("load config")
        .expect("config present");
    assert_eq!(loaded, cfg);

    assert!(cfg.remove_publication(&p1.id));
    assert!(!cfg.remove_publication(&p1.id));
    assert_eq!(cfg.publications, vec![p2]);
}

#[test]
fn given_inline_math_expressions_when_converted_then_simple_maps_to_unicode_and_structural_maps_to_code()
{
    assert_eq!(
        convert_inline_math_for_substack("E = mc^2"),
        InlineMathFallback::Unicode("E = mc²".to_owned())
    );
    assert_eq!(
        convert_inline_math_for_substack(r"\alpha_1 + \beta_2 \le \infty"),
        InlineMathFallback::Unicode("α₁ + β₂ ≤ ∞".to_owned())
    );
    assert_eq!(
        convert_inline_math_for_substack(r"x \to y \times z^{-1} + {w}"),
        InlineMathFallback::Unicode("x → y × z⁻¹ + w".to_owned())
    );
    // Cover all superscripts, subscripts, and escaped LaTeX punctuation/spacing commands
    assert_eq!(
        convert_inline_math_for_substack("a^{0123456789+-=()ni} + b"),
        InlineMathFallback::Unicode("a⁰¹²³⁴⁵⁶⁷⁸⁹⁺⁻⁼⁽⁾ⁿⁱ + b".to_owned())
    );
    assert_eq!(
        convert_inline_math_for_substack("a_{0123456789+-=()aeijkmnoprstuvx} + b"),
        InlineMathFallback::Unicode("a₀₁₂₃₄₅₆₇₈₉₊₋₌₍₎ₐₑᵢⱼₖₘₙₒₚᵣₛₜᵤᵥₓ + b".to_owned())
    );
    assert_eq!(
        convert_inline_math_for_substack(r"a\,b\;c\:d\ e\!f\{g\}h\%i\|j"),
        InlineMathFallback::Unicode("a b c d ef{g}h%i‖j".to_owned())
    );

    // Structural macros and unsupported scripts cannot become plain Unicode and stay readable code
    for raw in [r"\frac{a+b}{c+d}", "x^{{2}} + y", "x^{}"] {
        match convert_inline_math_for_substack(raw) {
            InlineMathFallback::Code(s) => assert_eq!(s, raw),
            other => panic!("expected Code fallback for {raw:?}, got {other:?}"),
        }
    }
}

#[test]
fn given_rich_essay_when_converted_to_prosemirror_then_emits_valid_nodes_code_exclusion_footnotes_images_and_notice()
{
    let tmp = TempDir::new().expect("tempdir");
    let img_path = tmp.path().join("diagram.png");
    std::fs::write(&img_path, tiny_png_bytes()).expect("write diagram");

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Essay Title"),
        BlockData::text(
            "Intro with **bold**, *italic*, ~~strike~~, [site](https://site.test), **[`code_link`](https://example.com)**, $E = mc^2$, $\\frac{a}{b}$, and note[^n1].",
        ),
        BlockData::quote("Quoted insight."),
        BlockData::bullet_item("Bullet one"),
        BlockData::bullet_item("[x] Done task"),
        BlockData::numbered_item("Step one"),
        BlockData::code("rust", "fn main() {}"),
        BlockData::latex(r"\int_0^1 x^2\,dx = \frac{1}{3}"),
        BlockData::Divider,
        BlockData::Image {
            alt: "System diagram".into(),
            path: "diagram.png".into(),
            raw_edit: None,
        },
        BlockData::Image {
            alt: "".into(),
            path: "diagram.png".into(),
            raw_edit: None,
        },
        BlockData::text("[^n1]: Footnote with *emphasis*."),
        BlockData::text("[^orphan]: Unreferenced note."),
    ]);

    let common = extract_common_publish_doc(&doc.snapshot(), Some(tmp.path()), "Essay.md");
    let notice_preview = analyze_substack_conversions(&common);
    let rasterized = BTreeMap::new();
    let (payload, notice_built) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: Some("998877"),
        rasterized_blocks: &rasterized,
    })
    .expect("build substack payload");

    assert_eq!(notice_preview, notice_built);
    assert_eq!(notice_built.inline_math_unicode_count, 1);
    assert_eq!(notice_built.inline_math_code_count, 1);
    assert_eq!(notice_built.rasterized_table_count, 0);
    assert_eq!(notice_built.rasterized_math_count, 0);
    assert!(notice_built.summary_label().is_some());
    assert_eq!(payload.existing_draft_id.as_deref(), Some("998877"));
    // Reused local image must deduplicate into one uploaded payload with real filename/dimensions.
    assert_eq!(payload.images.len(), 1);
    assert_eq!(payload.images[0].filename, "diagram.png");
    assert_eq!(payload.images[0].mime_type, "image/png");
    assert_eq!((payload.images[0].width, payload.images[0].height), (2, 2));

    let body: Value = serde_json::from_str(&payload.draft_body_json).expect("valid JSON");
    assert_eq!(body["type"], "doc");

    let mut nodes = Vec::new();
    collect_prosemirror_nodes(&body, &mut nodes);
    assert_prosemirror_marks_and_code_exclusion(&nodes);
    assert_prosemirror_blocks_images_and_footnotes(&nodes, &payload.draft_body_json);

    // Empty local image and missing local image must fail cleanly
    let empty_img = tmp.path().join("empty.png");
    std::fs::write(&empty_img, b"").expect("write empty image");
    let bad_doc = DocumentBuffer::from_blocks(vec![BlockData::Image {
        alt: "Empty".into(),
        path: "empty.png".into(),
        raw_edit: None,
    }]);
    let bad_common = extract_common_publish_doc(&bad_doc.snapshot(), Some(tmp.path()), "Bad.md");
    assert!(
        build_substack_draft_payload(&SubstackBuildArgs {
            doc: &bad_common,
            publication_url: "https://alexis.substack.com",
            existing_draft_id: None,
            rasterized_blocks: &BTreeMap::new(),
        })
        .is_err()
    );
}

fn assert_prosemirror_marks_and_code_exclusion(nodes: &[&Value]) {
    for node in nodes {
        if node.get("type").and_then(Value::as_str) == Some("text")
            && let Some(marks) = node.get("marks").and_then(Value::as_array)
            && marks
                .iter()
                .any(|m| m.get("type").and_then(Value::as_str) == Some("code"))
        {
            assert_eq!(
                marks.len(),
                1,
                "code mark must exclude all other marks: {node}"
            );
        }
    }
    let has_mark = |ty: &str| {
        nodes.iter().any(|n| {
            n.get("marks")
                .and_then(Value::as_array)
                .is_some_and(|ms| ms.iter().any(|m| m["type"] == ty))
        })
    };
    assert!(has_mark("strong"), "bold mark missing");
    assert!(has_mark("em"), "italic mark missing");
    assert!(has_mark("strikethrough"), "strikethrough mark missing");
    let has_link = nodes.iter().any(|n| {
        n.get("marks")
            .and_then(Value::as_array)
            .is_some_and(|ms| {
                ms.iter()
                    .any(|m| m["type"] == "link" && m["attrs"]["href"] == "https://site.test")
            })
    });
    assert!(has_link, "link mark with href missing");
    let has_code_math = nodes.iter().any(|n| {
        n.get("text").and_then(Value::as_str) == Some(r"\frac{a}{b}")
            && n.get("marks")
                .and_then(Value::as_array)
                .is_some_and(|ms| ms.len() == 1 && ms[0]["type"] == "code")
    });
    assert!(
        has_code_math,
        "structural inline math fallback must emit text node with exclusive code mark"
    );
}

fn assert_prosemirror_blocks_images_and_footnotes(nodes: &[&Value], draft_body_json: &str) {
    for ty in [
        "bullet_list",
        "ordered_list",
        "blockquote",
        "code_block",
        "latex_block",
        "horizontal_rule",
    ] {
        assert!(
            nodes.iter().any(|n| n["type"] == ty),
            "expected ProseMirror node type {ty}"
        );
    }
    let latex_node = nodes
        .iter()
        .find(|n| n["type"] == "latex_block")
        .expect("latex_block node");
    assert_eq!(
        latex_node["attrs"]["persistentExpression"],
        r"\int_0^1 x^2\,dx = \frac{1}{3}"
    );
    assert!(
        latex_node["attrs"].get("latex").is_none(),
        "Substack latex_block must use persistentExpression, not latex"
    );
    let ordered_node = nodes
        .iter()
        .find(|n| n["type"] == "ordered_list")
        .expect("ordered_list node");
    assert_eq!(ordered_node["attrs"]["order"], 1);
    assert!(
        ordered_node["attrs"].get("start").is_none(),
        "ProseMirror ordered_list must use attrs.order, not attrs.start"
    );
    let captioned_imgs: Vec<&Value> = nodes
        .iter()
        .copied()
        .filter(|n| n["type"] == "captionedImage")
        .collect();
    assert_eq!(captioned_imgs.len(), 2);
    assert_eq!(
        captioned_imgs[0]["content"][0]["attrs"]["alt"],
        "System diagram"
    );
    assert_eq!(captioned_imgs[0]["content"][0]["attrs"]["width"], 2);
    assert_eq!(captioned_imgs[0]["content"][0]["attrs"]["height"], 2);
    assert_eq!(captioned_imgs[0]["content"][1]["type"], "caption");
    assert!(captioned_imgs[1]["content"][0]["attrs"].get("alt").is_none());
    assert_eq!(captioned_imgs[1]["content"].as_array().map(Vec::len), Some(1));

    assert!(nodes.iter().any(|n| n["type"] == "footnoteAnchor" && n["attrs"]["number"] == 1));
    assert!(nodes.iter().any(|n| n["type"] == "footnote" && n["attrs"]["number"] == 1));
    assert!(
        !draft_body_json.contains("[^n1]:"),
        "referenced footnote definition must not also appear as fallback paragraph"
    );
    assert!(
        draft_body_json.contains("Unreferenced note."),
        "unreferenced footnote definition must stay as a readable paragraph"
    );
    assert!(draft_body_json.contains("E = mc²"));
}

#[test]
fn given_exact_latex_limit_and_over_limit_and_table_alt_and_facet_edge_cases_when_built_then_boundaries_hold()
{
    // Exact limit (950 chars) stays native latex_block; 951 chars must rasterize.
    let exact_limit_tex = "x".repeat(SUBSTACK_LATEX_MAX_CHARS);
    let over_limit_tex = "x".repeat(SUBSTACK_LATEX_MAX_CHARS + 1);
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::latex(exact_limit_tex),
        BlockData::latex(over_limit_tex),
        BlockData::Table {
            headers: vec!["Metric".into(), "Value".into()],
            rows: vec![vec!["a".into(), "1".into()], vec!["b".into(), "2".into()]],
            raw_edit: None,
        },
        BlockData::Table {
            headers: vec!["".into()],
            rows: vec![vec!["only".into()]],
            raw_edit: None,
        },
    ]);
    let common = extract_common_publish_doc(&doc.snapshot(), None, "Boundaries.md");
    let needed = substack_blocks_requiring_rasterization(&common);
    assert_eq!(needed, vec![1, 2, 3], "exact 950-char math must NOT rasterize");

    let png = tiny_png_bytes();
    let mut rasterized = BTreeMap::new();
    rasterized.insert(
        1,
        RasterizedBlockImage {
            png_bytes: png.clone(),
            width: 0,
            height: 200,
        },
    );
    rasterized.insert(
        2,
        RasterizedBlockImage {
            png_bytes: png.clone(),
            width: 640,
            height: 200,
        },
    );
    rasterized.insert(
        3,
        RasterizedBlockImage {
            png_bytes: png,
            width: 320,
            height: 0,
        },
    );
    let (payload, notice) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &rasterized,
    })
    .expect("build boundary payload");
    assert_eq!(notice.rasterized_math_count, 1);
    assert_eq!(notice.rasterized_table_count, 2);
    let body: Value = serde_json::from_str(&payload.draft_body_json).expect("json");
    let mut nodes = Vec::new();
    collect_prosemirror_nodes(&body, &mut nodes);
    assert_eq!(
        nodes.iter().filter(|n| n["type"] == "latex_block").count(),
        1
    );
    let imgs: Vec<&Value> = nodes
        .iter()
        .copied()
        .filter(|n| n["type"] == "image2")
        .collect();
    assert_eq!(imgs.len(), 3);
    assert!(imgs[0]["attrs"].get("width").is_none());
    assert_eq!(imgs[1]["attrs"]["width"], 640);
    assert_eq!(imgs[1]["attrs"]["height"], 200);
    assert_eq!(imgs[1]["attrs"]["alt"], "Table: Metric, Value (2 rows)");
    assert!(imgs[2]["attrs"].get("height").is_none());
    assert_eq!(imgs[2]["attrs"]["alt"], "Table (1 rows)");

    // Overlapping links keep first href; zero-width and out-of-range facets and empty inline math are ignored safely.
    let synthetic = CommonPublishDoc {
        title: "Synthetic".into(),
        slug: "synthetic".into(),
        description: None,
        tags: Vec::new(),
        markdown: "hello world".into(),
        text_content: "hello world".into(),
        local_images: Vec::new(),
        doc_dir: None,
        blocks: vec![CommonBlock::Paragraph(FacetedText {
            plaintext: "hello world".into(),
            facets: vec![
                CommonFacet {
                    byte_start: 0,
                    byte_end: 5,
                    kind: FacetKind::Link("https://first.example".into()),
                },
                CommonFacet {
                    byte_start: 0,
                    byte_end: 5,
                    kind: FacetKind::Link("https://second.example".into()),
                },
                CommonFacet {
                    byte_start: 5,
                    byte_end: 5,
                    kind: FacetKind::Bold,
                },
                CommonFacet {
                    byte_start: 6,
                    byte_end: 11,
                    kind: FacetKind::InlineMath { tex: "".into() },
                },
            ],
        })],
    };
    let (syn_payload, _) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &synthetic,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &BTreeMap::new(),
    })
    .expect("build synthetic");
    assert!(syn_payload.draft_body_json.contains("https://first.example"));
    assert!(!syn_payload.draft_body_json.contains("https://second.example"));
}

#[test]
fn given_empty_code_blocks_nested_footnotes_unsafe_urls_and_empty_containers_when_built_then_emits_valid_prosemirror()
{
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::code("rust", ""),
        BlockData::text("Top ref[^a]."),
        BlockData::text("[^a]: First note references[^b]."),
        BlockData::text("[^b]: Nested second note."),
    ]);
    let common = extract_common_publish_doc(&doc.snapshot(), None, "EdgeProseMirror.md");
    let (payload, _) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &BTreeMap::new(),
    })
    .expect("build edge payload");

    let body: Value = serde_json::from_str(&payload.draft_body_json).expect("valid JSON");
    let mut nodes = Vec::new();
    collect_prosemirror_nodes(&body, &mut nodes);

    // 1. No empty text nodes anywhere in the ProseMirror document
    for node in &nodes {
        if node.get("type").and_then(Value::as_str) == Some("text") {
            let text = node.get("text").and_then(Value::as_str).unwrap_or("");
            assert!(
                !text.is_empty(),
                "ProseMirror forbids empty text nodes: {node}"
            );
        }
    }
    let code_block = nodes
        .iter()
        .find(|n| n["type"] == "code_block")
        .expect("empty code_block present");
    assert!(
        code_block.get("content").is_none(),
        "empty code_block must omit content rather than emit empty text node: {code_block}"
    );

    // 2. Nested footnote references emit both footnote #1 and footnote #2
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
    assert_eq!(anchor_nums, BTreeSet::from([1, 2]));
    assert_eq!(def_nums, BTreeSet::from([1, 2]));
    assert!(!payload.draft_body_json.contains("[b]: Nested second note."));

    // 3. Unsafe link hrefs are dropped at the ProseMirror boundary; empty containers are omitted
    let synthetic = CommonPublishDoc {
        title: "Sanitize".into(),
        slug: "sanitize".into(),
        description: None,
        tags: Vec::new(),
        markdown: String::new(),
        text_content: String::new(),
        local_images: Vec::new(),
        doc_dir: None,
        blocks: vec![
            CommonBlock::Heading {
                level: 2,
                text: FacetedText {
                    plaintext: String::new(),
                    facets: Vec::new(),
                },
            },
            CommonBlock::Blockquote {
                paragraphs: Vec::new(),
            },
            CommonBlock::BulletList { items: Vec::new() },
            CommonBlock::OrderedList {
                start: 1,
                items: Vec::new(),
            },
            CommonBlock::TaskList { items: Vec::new() },
            CommonBlock::BulletList {
                items: vec![folio_integrations::publish::CommonListItem {
                    text: FacetedText {
                        plaintext: String::new(),
                        facets: Vec::new(),
                    },
                    checked: None,
                }],
            },
            CommonBlock::Paragraph(FacetedText {
                plaintext: "click me".into(),
                facets: vec![CommonFacet {
                    byte_start: 0,
                    byte_end: 8,
                    kind: FacetKind::Link("javascript:alert(1)".into()),
                }],
            }),
        ],
    };
    let (sanitized_payload, _) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &synthetic,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &BTreeMap::new(),
    })
    .expect("build sanitized synthetic");
    assert!(!sanitized_payload.draft_body_json.contains("javascript:"));
    let san_body: Value = serde_json::from_str(&sanitized_payload.draft_body_json).expect("json");
    let mut san_nodes = Vec::new();
    collect_prosemirror_nodes(&san_body, &mut san_nodes);
    assert!(!san_nodes.iter().any(|n| n["type"] == "blockquote"));
    assert!(!san_nodes.iter().any(|n| n["type"] == "ordered_list"));
    for node in &san_nodes {
        if let Some(arr) = node.get("content").and_then(Value::as_array) {
            assert!(
                !arr.is_empty(),
                "ProseMirror container must never emit empty content array: {node}"
            );
        }
    }

    // 4. Unsafe RemoteUrl image schemes (javascript:, data:, folio-upload://) are rejected
    for bad_src in [
        "javascript:alert(1)",
        "data:image/png;base64,AAAA",
        "folio-upload://spoofed",
    ] {
        let bad_img_doc = CommonPublishDoc {
            title: "BadImg".into(),
            slug: "badimg".into(),
            description: None,
            tags: Vec::new(),
            markdown: String::new(),
            text_content: String::new(),
            local_images: Vec::new(),
            doc_dir: None,
            blocks: vec![CommonBlock::Image {
                source: folio_integrations::publish::ImageSource::RemoteUrl(bad_src.to_owned()),
                alt: "Bad".into(),
            }],
        };
        assert!(
            build_substack_draft_payload(&SubstackBuildArgs {
                doc: &bad_img_doc,
                publication_url: "https://alexis.substack.com",
                existing_draft_id: None,
                rasterized_blocks: &BTreeMap::new(),
            })
            .is_err(),
            "unsafe RemoteUrl {bad_src} must be rejected"
        );
    }
}

#[test]
fn given_over_limit_math_and_table_when_built_then_queues_rasterized_png_placeholders_and_counts() {
    let huge_tex = (0..60)
        .map(|i| format!("x_{i} = a_{i} + b_{i}"))
        .collect::<Vec<_>>()
        .join(" + ");
    assert!(huge_tex.chars().count() > SUBSTACK_LATEX_MAX_CHARS);

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::Table {
            headers: vec!["A".into(), "B".into()],
            rows: vec![vec!["1".into(), "2".into()]],
            raw_edit: None,
        },
        BlockData::latex(huge_tex),
    ]);
    let common = extract_common_publish_doc(&doc.snapshot(), None, "TablesAndMath.md");

    let needed = substack_blocks_requiring_rasterization(&common);
    assert_eq!(needed, vec![0, 1]);

    let png = tiny_png_bytes();
    let mut rasterized = BTreeMap::new();
    for &idx in &needed {
        rasterized.insert(
            idx,
            RasterizedBlockImage {
                png_bytes: png.clone(),
                width: 640,
                height: 200,
            },
        );
    }

    let (payload, notice) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &rasterized,
    })
    .expect("build payload with rasterized blocks");

    assert_eq!(notice.rasterized_table_count, 1);
    assert_eq!(notice.rasterized_math_count, 1);
    assert_eq!(payload.images.len(), 2);

    let body: Value = serde_json::from_str(&payload.draft_body_json).expect("valid JSON");
    let mut nodes = Vec::new();
    collect_prosemirror_nodes(&body, &mut nodes);
    assert!(
        !nodes.iter().any(|n| n["type"] == "latex_block"),
        "over-limit math must be rasterized instead of emitting an oversized latex_block"
    );
    let image_nodes = nodes.iter().filter(|n| n["type"] == "image2").count();
    assert_eq!(image_nodes, 2);
}

#[test]
fn given_running_draft_bridge_when_mock_extension_fetches_job_images_and_posts_result_then_returns_verified_draft()
{
    let doc = DocumentBuffer::from_blocks(vec![BlockData::Table {
        headers: vec!["Col".into()],
        rows: vec![vec!["Val".into()]],
        raw_edit: None,
    }]);
    let common = extract_common_publish_doc(&doc.snapshot(), None, "Bridge.md");
    let mut rasterized = BTreeMap::new();
    let png = tiny_png_bytes();
    rasterized.insert(
        0,
        RasterizedBlockImage {
            png_bytes: png.clone(),
            width: 320,
            height: 120,
        },
    );
    let (payload, _) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &rasterized,
    })
    .expect("build payload");

    let bridge = SubstackBridgeServer::start_draft_job(payload.clone()).expect("start bridge");
    let port = bridge.port();
    let token = bridge.token().to_owned();
    assert!(
        bridge
            .handoff_url()
            .starts_with("https://alexis.substack.com/publish/posts#folio_job=")
    );
    assert!(bridge.handoff_url().contains(&format!("{port}:{token}")));

    let client = thread::spawn(move || {
        // 1. Fetch job JSON manifest
        let (status, _, job_bytes) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://test-ext\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(status, 200);
        let manifest: Value = serde_json::from_slice(&job_bytes).expect("job JSON");
        assert_eq!(manifest["publication_url"], "https://alexis.substack.com");
        let img_id = manifest["images"][0]["placeholder_id"]
            .as_str()
            .expect("placeholder_id")
            .to_owned();

        // 2. Fetch raw PNG bytes
        let (img_status, img_head, img_bytes) = send_raw_http(
            port,
            &format!(
                "GET /v1/image/{img_id} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://test-ext\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(img_status, 200);
        assert!(img_head.to_ascii_lowercase().contains("content-type: image/png"));
        assert_eq!(img_bytes, png);

        // 3. Post verified result back
        let res_body = json!({
            "ok": true,
            "draft_id": "551122",
            "draft_url": "https://alexis.substack.com/publish/post/551122"
        })
        .to_string();
        let (res_status, _, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://test-ext\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{res_body}",
                res_body.len()
            ),
        );
        assert_eq!(res_status, 200);
    });

    let res = bridge
        .wait_for_draft_result(Duration::from_secs(5))
        .expect("verified bridge result");
    client.join().expect("client thread");

    assert_eq!(res.draft_id, "551122");
    assert_eq!(res.draft_url, "https://alexis.substack.com/publish/post/551122");
}

#[test]
fn given_custom_domain_bridge_when_extension_posts_large_chunked_result_then_verifies_exact_host() {
    let doc = DocumentBuffer::from_blocks(vec![BlockData::text("Custom domain post")]);
    let common = extract_common_publish_doc(&doc.snapshot(), None, "Custom.md");
    let (payload, _) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://notes.example.org",
        existing_draft_id: None,
        rasterized_blocks: &BTreeMap::new(),
    })
    .expect("payload");
    let bridge = SubstackBridgeServer::start_draft_job(payload).expect("start bridge");
    let port = bridge.port();
    let token = bridge.token().to_owned();

    let client = thread::spawn(move || {
        // Send a > 4096-byte JSON body split across multiple TCP writes to exercise chunked body reads.
        let padding = " ".repeat(6000);
        let res_body = format!(
            "{{\"ok\":true,\"draft_id\":\"77\",\"draft_url\":\"https://notes.example.org/publish/post/77\",\"pad\":\"{padding}\"}}"
        );
        let head = format!(
            "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: chrome-extension://abcdef\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            res_body.len()
        );
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        stream.write_all(head.as_bytes()).expect("write head");
        for chunk in res_body.as_bytes().chunks(1024) {
            stream.write_all(chunk).expect("write chunk");
            thread::sleep(Duration::from_millis(2));
        }
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).expect("read resp");
        let resp_str = String::from_utf8_lossy(&resp);
        assert!(resp_str.starts_with("HTTP/1.1 200 OK\r\n"));
    });

    let res = bridge
        .wait_for_draft_result(Duration::from_secs(5))
        .expect("custom domain draft result");
    client.join().expect("client thread");
    assert_eq!(res.draft_id, "77");
    assert_eq!(res.draft_url, "https://notes.example.org/publish/post/77");
}

#[test]
fn given_running_bridge_when_attacker_sends_bad_token_web_origin_limits_or_phishing_redirect_then_rejects_all()
{
    let doc = DocumentBuffer::from_blocks(vec![BlockData::text("Hello world")]);
    let common = extract_common_publish_doc(&doc.snapshot(), None, "Sec.md");
    let (payload, _) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: &common,
        publication_url: "https://alexis.substack.com",
        existing_draft_id: None,
        rasterized_blocks: &BTreeMap::new(),
    })
    .expect("payload");

    let bridge = SubstackBridgeServer::start_draft_job(payload).expect("start bridge");
    let port = bridge.port();
    let token = bridge.token().to_owned();

    let client = thread::spawn(move || {
        // 1a. Short wrong token rejected with 403 Forbidden
        let (s1, h1, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: wrong\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s1, 403);
        assert!(h1.starts_with("HTTP/1.1 403 Forbidden"));

        // 1b. Exact same-length wrong token must also be rejected with 403 Forbidden (constant-time byte check)
        let mut same_len_bad = token.as_bytes().to_vec();
        if let Some(last) = same_len_bad.last_mut() {
            *last = if *last == b'A' { b'B' } else { b'A' };
        }
        let same_len_bad = String::from_utf8(same_len_bad).expect("ascii token");
        let (s1b, _, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {same_len_bad}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s1b, 403);

        // 2. Arbitrary web Origin rejected with 403 even with valid token
        let (s2, _, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example.com\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s2, 403);

        // 3. Unknown short route rejected with 404 Not Found
        let (s_nf, h_nf, b_nf) = send_raw_http(
            port,
            &format!(
                "GET /v1/bad HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://test-ext\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s_nf, 404);
        assert!(h_nf.starts_with("HTTP/1.1 404 Not Found"));
        assert!(String::from_utf8_lossy(&b_nf).contains("\"not found\""));

        // 4. Oversized headers (> 16 KiB) rejected with 431; oversized Content-Length (> 256 KiB) rejected with 413
        let big_hdr = "X".repeat(17 * 1024);
        let (s_431, h_431, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Pad: {big_hdr}\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s_431, 431);
        assert!(h_431.starts_with("HTTP/1.1 431 Request Header Fields Too Large"));

        let (s_413, h_413, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nContent-Length: 262145\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s_413, 413);
        assert!(h_413.starts_with("HTTP/1.1 413 Payload Too Large"));

        // 5. Truncated body (EOF before Content-Length) rejected with 400 Bad Request
        let mut trunc = TcpStream::connect(("127.0.0.1", port)).expect("connect trunc");
        trunc
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        trunc
            .write_all(
                format!(
                    "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nContent-Length: 500\r\nConnection: close\r\n\r\nshort"
                )
                .as_bytes(),
            )
            .expect("write trunc");
        let _ = trunc.shutdown(std::net::Shutdown::Write);
        let mut trunc_resp = Vec::new();
        trunc.read_to_end(&mut trunc_resp).expect("read trunc");
        assert!(
            String::from_utf8_lossy(&trunc_resp).starts_with("HTTP/1.1 400 Bad Request")
        );

        assert_bridge_rejects_bad_headers_and_phishing_urls(port, &token);

        // 7. Clean error report terminates bridge cleanly with 200 OK
        let err_body = json!({ "ok": false, "error": "Please sign in to Substack first." }).to_string();
        let (s4, h4, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://test-ext\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                err_body.len()
            ),
        );
        assert_eq!(s4, 200);
        assert!(h4.starts_with("HTTP/1.1 200 OK"));
    });

    let err = bridge
        .wait_for_draft_result(Duration::from_secs(5))
        .expect_err("error payload must surface as Err");
    client.join().expect("client thread");
    assert!(err.to_string().contains("sign in"));
}

fn assert_bridge_rejects_bad_headers_and_phishing_urls(port: u16, token: &str) {
    // 6. Phishing draft_url on unrelated host, another Substack subdomain, embedded creds, or custom port rejected with 400
    for bad_url in [
        "https://evil.example.com/phish",
        "https://other.substack.com/publish/post/123",
        "https://www.substack.com/publish/post/123",
        "https://evil.com@alexis.substack.com/publish/post/123",
        "https://alexis.substack.com:8443/publish/post/123",
    ] {
        let evil_body = json!({
            "ok": true,
            "draft_id": "123",
            "draft_url": bad_url
        })
        .to_string();
        let (s3, h3, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://test-ext\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{evil_body}",
                evil_body.len()
            ),
        );
        assert_eq!(s3, 400, "expected 400 for draft_url {bad_url}");
        assert!(h3.starts_with("HTTP/1.1 400 Bad Request"));
    }

    // 6b. Host header enforcement, duplicate security headers -> 400, Transfer-Encoding -> 501
    let (s_no_host, _, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/job HTTP/1.1\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(s_no_host, 400);

    let (s_bad_host, _, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/job HTTP/1.1\r\nHost: evil.example.com\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(s_bad_host, 400);

    let (s_dup_tok, _, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(s_dup_tok, 400);

    let (s_dup_orig, _, _) = send_raw_http(
        port,
        &format!(
            "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example.com\r\nOrigin: moz-extension://abc\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(s_dup_orig, 400);

    let (s_te, h_te, _) = send_raw_http(
        port,
        &format!(
            "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n0\r\n\r\n"
        ),
    );
    assert_eq!(s_te, 501);
    assert!(h_te.starts_with("HTTP/1.1 501 Not Implemented"));
}

#[test]
fn given_running_discover_bridge_when_mock_extension_posts_publications_then_returns_normalized_list()
{
    let bridge = SubstackBridgeServer::start_discover_job().expect("start discover bridge");
    let port = bridge.port();
    let token = bridge.token().to_owned();
    assert!(
        bridge
            .handoff_url()
            .starts_with("https://substack.com/publish/home#folio_connect=")
    );

    let client = thread::spawn(move || {
        let body = json!({
            "ok": true,
            "publications": [
                { "name": "Alexis Notes", "url": "https://alexis.substack.com/publish" },
                { "name": "Custom", "url": "https://essays.example.org/" },
                { "name": "Bad", "url": "javascript:alert(1)" }
            ]
        })
        .to_string();
        let (status, _, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/discover HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: chrome-extension://abcdef\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(status, 200);
    });

    let pubs = bridge
        .wait_for_discover_result(Duration::from_secs(5))
        .expect("discovered pubs");
    client.join().expect("client thread");

    assert_eq!(
        pubs,
        vec![
            DiscoveredSubstackPublication {
                name: "Alexis Notes".to_owned(),
                url: "https://alexis.substack.com".to_owned(),
                substack_url: None,
            },
            DiscoveredSubstackPublication {
                name: "Custom".to_owned(),
                url: "https://essays.example.org".to_owned(),
                substack_url: None,
            },
        ]
    );
}

#[test]
fn given_running_bridge_with_stalled_connection_when_cancelled_then_exits_promptly() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    let cancel = Arc::new(AtomicBool::new(false));
    let bridge = SubstackBridgeServer::start_discover_job()
        .expect("start discover bridge")
        .with_cancel_flag(Arc::clone(&cancel));
    let port = bridge.port();

    // Open a silent stalled TCP socket that sends partial headers and never finishes
    let stalled = thread::spawn(move || {
        let mut sock = TcpStream::connect(("127.0.0.1", port)).expect("connect stalled");
        let _ = sock.write_all(b"POST /v1/discover HTTP/1.1\r\n");
        thread::sleep(Duration::from_millis(60));
        cancel.store(true, Ordering::Relaxed);
        thread::sleep(Duration::from_millis(150));
    });

    let started = Instant::now();
    let err = bridge
        .wait_for_discover_result(Duration::from_secs(5))
        .expect_err("cancelled bridge must abort before timeout");
    let elapsed = started.elapsed();
    stalled.join().expect("stalled thread");

    assert!(
        err.to_string().to_lowercase().contains("cancel"),
        "expected cancellation error, got: {err}"
    );
    assert!(
        elapsed < Duration::from_millis(800),
        "bridge should abort promptly on cancel even with a stalled socket, took {elapsed:?}"
    );
}

// =========================================================================
// Level 2 stateless PBTs
// =========================================================================

fn arb_slug() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9-]{0,10}[a-z0-9]"
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_substack_url_normalization_is_idempotent_and_safe(
        slug in arb_slug(),
        use_custom in any::<bool>(),
        trailing in prop_oneof![Just(""), Just("/"), Just("/publish/posts?a=1#frag")],
    ) {
        let raw = if use_custom {
            format!("https://{slug}.example.org{trailing}")
        } else {
            format!("https://{slug}.substack.com{trailing}")
        };
        let norm1 = normalize_substack_publication_url(&raw).expect("valid origin");
        let norm2 = normalize_substack_publication_url(&norm1).expect("idempotent origin");
        prop_assert_eq!(&norm1, &norm2);
        prop_assert!(norm1.starts_with("https://"));
        prop_assert!(!norm1.ends_with('/'));
    }

    #[test]
    fn pbt_prosemirror_converter_enforces_code_exclusion_footnote_bijection_image_bijection_and_exact_notice_parity(
        has_table in any::<bool>(),
        has_short_math in any::<bool>(),
        has_long_math in any::<bool>(),
        inline_math_simple in any::<bool>(),
        inline_math_complex in any::<bool>(),
        fn_count in 0usize..4,
        has_code_in_link in any::<bool>(),
    ) {
        let mut blocks = vec![BlockData::heading(1, "Prop Essay")];
        let mut para = String::from("Body ");
        if inline_math_simple {
            para.push_str("$x^2 + \\alpha$ ");
        }
        if inline_math_complex {
            para.push_str("$\\frac{a}{b}$ ");
        }
        if has_code_in_link {
            para.push_str("**[`fn_call()`](https://example.com)** ");
        }
        for i in 1..=fn_count {
            para.push_str(&format!("ref[^f{i}] "));
        }
        blocks.push(BlockData::text(para));
        if has_table {
            blocks.push(BlockData::Table {
                headers: vec!["H1".into(), "H2".into()],
                rows: vec![vec!["a".into(), "b".into()]],
                raw_edit: None,
            });
        }
        if has_short_math {
            blocks.push(BlockData::latex(r"\sum_{i=1}^n i"));
        }
        if has_long_math {
            let huge = (0..55)
                .map(|i| format!("v_{i} = w_{i} + u_{i}"))
                .collect::<Vec<_>>()
                .join(" + ");
            blocks.push(BlockData::latex(huge));
        }
        for i in 1..=fn_count {
            blocks.push(BlockData::text(format!("[^f{i}]: Note number {i}.")));
        }

        let doc = DocumentBuffer::from_blocks(blocks);
        let common = extract_common_publish_doc(&doc.snapshot(), None, "Prop.md");
        let notice_preview = analyze_substack_conversions(&common);
        let needed = substack_blocks_requiring_rasterization(&common);
        let png = tiny_png_bytes();
        let rasterized: BTreeMap<usize, RasterizedBlockImage> = needed
            .iter()
            .map(|&idx| {
                (
                    idx,
                    RasterizedBlockImage {
                        png_bytes: png.clone(),
                        width: 400,
                        height: 150,
                    },
                )
            })
            .collect();

        let (payload, notice_built) = build_substack_draft_payload(&SubstackBuildArgs {
            doc: &common,
            publication_url: "https://alexis.substack.com",
            existing_draft_id: None,
            rasterized_blocks: &rasterized,
        })
        .expect("build substack payload");

        // 1. Differential parity between preview analyzer and full builder
        prop_assert_eq!(notice_preview, notice_built);
        prop_assert_eq!(notice_built.rasterized_table_count, usize::from(has_table));
        prop_assert_eq!(notice_built.rasterized_math_count, usize::from(has_long_math));
        prop_assert_eq!(notice_built.inline_math_unicode_count, usize::from(inline_math_simple));
        prop_assert_eq!(notice_built.inline_math_code_count, usize::from(inline_math_complex));

        let body: Value = serde_json::from_str(&payload.draft_body_json).expect("valid JSON");
        prop_assert_eq!(body.get("type").and_then(Value::as_str), Some("doc"));
        let mut nodes = Vec::new();
        collect_prosemirror_nodes(&body, &mut nodes);

        // 2. Code mark exclusion (`excludes: "_"`)
        for node in &nodes {
            if node.get("type").and_then(Value::as_str) == Some("text")
                && let Some(marks) = node.get("marks").and_then(Value::as_array)
            {
                let has_code = marks
                    .iter()
                    .any(|m| m.get("type").and_then(Value::as_str) == Some("code"));
                if has_code {
                    prop_assert_eq!(marks.len(), 1);
                }
            }
        }

        // 3. Footnote anchor/definition bijection `1..=N`
        let anchor_nums: BTreeSet<u64> = nodes
            .iter()
            .filter(|n| n.get("type").and_then(Value::as_str) == Some("footnoteAnchor"))
            .filter_map(|n| n.pointer("/attrs/number").and_then(Value::as_u64))
            .collect();
        let def_nums: BTreeSet<u64> = nodes
            .iter()
            .filter(|n| n.get("type").and_then(Value::as_str) == Some("footnote"))
            .filter_map(|n| n.pointer("/attrs/number").and_then(Value::as_u64))
            .collect();
        let expected_nums: BTreeSet<u64> = (1..=fn_count as u64).collect();
        prop_assert_eq!(&anchor_nums, &expected_nums);
        prop_assert_eq!(&def_nums, &expected_nums);

        // 4. Image placeholder bijection with payload.images
        let referenced_placeholders: BTreeSet<String> = nodes
            .iter()
            .filter(|n| n.get("type").and_then(Value::as_str) == Some("image2"))
            .filter_map(|n| n.pointer("/attrs/src").and_then(Value::as_str))
            .filter_map(|src| src.strip_prefix("folio-upload://"))
            .map(str::to_owned)
            .collect();
        let payload_placeholders: BTreeSet<String> = payload
            .images
            .iter()
            .map(|img| img.placeholder_id.clone())
            .collect();
        prop_assert_eq!(referenced_placeholders, payload_placeholders);
    }

    #[test]
    fn pbt_is_mozilla_signed_xpi_never_panics_on_arbitrary_bytes(
        raw in prop::collection::vec(any::<u8>(), 0..512),
    ) {
        let _ = is_mozilla_signed_xpi(&raw);
    }

    #[test]
    fn pbt_is_mozilla_signed_xpi_detects_exact_signature_entries(
        include_rsa in any::<bool>(),
        include_cose in any::<bool>(),
        extra_names in prop::collection::vec("[a-z0-9_/-]{1,20}\\.(js|json|txt)", 0..4),
    ) {
        let mut entries: Vec<(String, Vec<u8>)> = vec![
            ("manifest.json".to_owned(), b"{}".to_vec()),
        ];
        for (idx, name) in extra_names.into_iter().enumerate() {
            entries.push((format!("extra_{idx}_{name}"), b"ok".to_vec()));
        }
        if include_rsa {
            entries.push(("META-INF/mozilla.rsa".to_owned(), b"pkcs7".to_vec()));
        }
        if include_cose {
            entries.push(("META-INF/cose.sig".to_owned(), b"cose".to_vec()));
        }
        let zip = make_test_stored_zip(&entries);
        prop_assert_eq!(is_mozilla_signed_xpi(&zip), include_rsa || include_cose);
    }
}

fn make_test_stored_zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central: Vec<(&[u8], u32, u32)> = Vec::new();
    for (name_str, data) in entries {
        let name = name_str.as_bytes();
        let size = data.len() as u32;
        let offset = out.len() as u32;
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);
        central.push((name, size, offset));
    }
    let cd_offset = out.len() as u32;
    for (name, size, offset) in &central {
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(name);
    }
    let cd_size = (out.len() as u32) - cd_offset;
    let count = central.len() as u16;
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn given_exe_paths_when_resolving_bundled_extension_dirs_then_covers_nix_appimage_macos_and_flat() {
    use std::path::{Path, PathBuf};

    let mac_dirs =
        candidate_bundle_dirs_for_exe(Path::new("/Applications/Folio.app/Contents/MacOS/folio"));
    assert_eq!(
        mac_dirs,
        vec![
            PathBuf::from(
                "/Applications/Folio.app/Contents/share/folio/extensions/folio-substack-bridge"
            ),
            PathBuf::from(
                "/Applications/Folio.app/Contents/Resources/extensions/folio-substack-bridge"
            ),
            PathBuf::from("/Applications/Folio.app/Contents/MacOS/extensions/folio-substack-bridge"),
        ]
    );

    let tmp = TempDir::new().expect("tempdir");
    let nested = tmp.path().join("folio-substack-bridge");
    std::fs::create_dir_all(&nested).expect("mkdir");
    std::fs::write(nested.join("folio-substack-bridge.xpi"), b"zip").expect("write xpi");
    assert_eq!(
        resolve_bundled_extension_dir_with_policy(Some(tmp.path()), None, false),
        None
    );
    assert_eq!(
        resolve_bundled_extension_dir_with_policy(Some(tmp.path()), None, true),
        Some(nested.clone())
    );
    assert_eq!(
        resolve_bundled_extension_dir_with_policy(Some(&nested), None, true),
        Some(nested)
    );
}

#[test]
fn given_embedded_and_signed_bundles_when_materializing_substack_extension_then_syncs_xpi_and_chrome_unpacked_idempotently()
{
    let tmp = TempDir::new().expect("tempdir");
    let target = tmp.path().join("user-data").join("folio-substack-bridge");

    // 1. Embedded fallback (no external bundle directory): writes valid unsigned Gecko .xpi and
    // Chrome-clean unpacked folder.
    let mat = materialize_substack_extension(None, &target).expect("materialize embedded");
    assert_eq!(mat.root_dir, target);
    assert!(mat.xpi_path.is_file());
    assert!(!mat.xpi_signed, "embedded dev fallback must report xpi_signed=false");
    let xpi_bytes = std::fs::read(&mat.xpi_path).expect("read xpi");
    assert!(xpi_bytes.starts_with(b"PK\x03\x04"), "xpi must be valid ZIP");
    for entry_name in [
        "manifest.json",
        "bridge_core.js",
        "background.js",
        "content.js",
        "popup.html",
        "popup.js",
        "icons/icon-48.png",
        "icons/icon-128.png",
    ] {
        assert!(
            xpi_bytes
                .windows(entry_name.len())
                .any(|w| w == entry_name.as_bytes()),
            "gecko xpi archive must contain ZIP entry {entry_name}"
        );
    }

    let chrome_manifest =
        std::fs::read_to_string(mat.chrome_dir.join("manifest.json")).expect("chrome manifest");
    let parsed: Value = serde_json::from_str(&chrome_manifest).expect("valid chrome JSON");
    assert_eq!(parsed["manifest_version"], 3);
    assert!(parsed.get("browser_specific_settings").is_none());
    assert_eq!(parsed["background"]["service_worker"], "background.js");
    assert!(parsed["background"].get("scripts").is_none());
    for rel in [
        "bridge_core.js",
        "background.js",
        "content.js",
        "popup.html",
        "popup.js",
        "icons/icon-48.png",
        "icons/icon-128.png",
    ] {
        assert!(
            mat.chrome_dir.join(rel).is_file(),
            "missing chrome extension asset {rel}"
        );
    }

    // Idempotent second call succeeds with identical bytes.
    let mat2 = materialize_substack_extension(None, &target).expect("materialize idempotent");
    assert_eq!(mat2, mat);
    assert_eq!(std::fs::read(&mat2.xpi_path).expect("re-read"), xpi_bytes);

    // 2. External bundle containing an AMO-signed .xpi preserves the signed archive verbatim and
    // reports xpi_signed = true.
    let bundle_dir = tmp.path().join("bundled");
    std::fs::create_dir_all(&bundle_dir).expect("mkdir bundle");
    let signed_xpi = make_test_stored_zip(&[
        ("manifest.json".to_owned(), b"{\"manifest_version\":3}".to_vec()),
        ("META-INF/mozilla.rsa".to_owned(), b"amo-sig".to_vec()),
    ]);
    std::fs::write(bundle_dir.join("folio-substack-bridge.xpi"), &signed_xpi).expect("write signed");
    let mat_signed =
        materialize_substack_extension(Some(&bundle_dir), &target).expect("materialize signed");
    assert!(mat_signed.xpi_signed, "bundled signed .xpi must report xpi_signed=true");
    assert_eq!(
        std::fs::read(&mat_signed.xpi_path).expect("read synced signed xpi"),
        signed_xpi
    );
}
