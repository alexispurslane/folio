//! Level 1 BDD scenarios and Level 2 stateless PBTs for `folio_integrations::substack`
//! (URL normalization, config store, inline-math converter, ProseMirror JSON driver, and
//! authenticated one-shot `127.0.0.1` browser-extension bridge).

use folio_core::{BlockData, DocumentBuffer};
use folio_integrations::publish::extract_common_publish_doc;
use folio_integrations::substack::{
    DiscoveredSubstackPublication, InlineMathFallback, RasterizedBlockImage,
    SUBSTACK_LATEX_MAX_CHARS, SubstackAccountConfig, SubstackBridgeServer, SubstackBuildArgs,
    SubstackPublication, analyze_substack_conversions, build_substack_draft_payload,
    convert_inline_math_for_substack, normalize_substack_publication_url,
    substack_blocks_requiring_rasterization, substack_target_id,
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
    stream.read_to_end(&mut buf).expect("read response");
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
        normalize_substack_publication_url("Alexis.Substack.com/publish/posts?foo=1#bar")
            .expect("subdomain url"),
        "https://alexis.substack.com"
    );
    assert_eq!(
        normalize_substack_publication_url("https://essays.example.org/p/hello/")
            .expect("custom domain"),
        "https://essays.example.org"
    );

    for bad in [
        "",
        "   ",
        "javascript:alert(1)",
        "file:///etc/passwd",
        "http://insecure.example.com",
        "https://user:pass@alexis.substack.com",
        "https://substack.com",
        "not a url with spaces",
    ] {
        assert!(
            normalize_substack_publication_url(bad).is_err(),
            "expected {bad:?} to be rejected"
        );
    }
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
        convert_inline_math_for_substack(r"x \to y \times z^{-1}"),
        InlineMathFallback::Unicode("x → y × z⁻¹".to_owned())
    );

    // Structural macros cannot become clean plain Unicode and stay readable inline code
    match convert_inline_math_for_substack(r"\frac{a+b}{c+d}") {
        InlineMathFallback::Code(s) => assert!(s.contains(r"\frac{a+b}{c+d}")),
        other => panic!("expected Code fallback for \\frac, got {other:?}"),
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
            "Intro with **bold**, *italic*, **[`code_link`](https://example.com)**, $E = mc^2$, and note[^n1].",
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
        BlockData::text("[^n1]: Footnote with *emphasis*."),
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
    assert_eq!(notice_built.inline_math_code_count, 0);
    assert_eq!(notice_built.rasterized_table_count, 0);
    assert_eq!(notice_built.rasterized_math_count, 0);
    assert!(notice_built.summary_label().is_some());
    assert_eq!(payload.existing_draft_id.as_deref(), Some("998877"));
    assert_eq!(payload.images.len(), 1);
    assert_eq!(payload.images[0].mime_type, "image/png");

    let body: Value = serde_json::from_str(&payload.draft_body_json).expect("valid JSON");
    assert_eq!(body["type"], "doc");

    let mut nodes = Vec::new();
    collect_prosemirror_nodes(&body, &mut nodes);

    // Every text node carrying `code` mark must have zero conflicting marks (`excludes: "_"`)
    for node in &nodes {
        if node.get("type").and_then(Value::as_str) == Some("text")
            && let Some(marks) = node.get("marks").and_then(Value::as_array)
        {
            let has_code = marks
                .iter()
                .any(|m| m.get("type").and_then(Value::as_str) == Some("code"));
            if has_code {
                assert_eq!(
                    marks.len(),
                    1,
                    "code mark must exclude all other marks: {node}"
                );
            }
        }
    }

    // Native latex_block, horizontal_rule, captionedImage placeholder, footnoteAnchor, and footnote present
    assert!(nodes.iter().any(|n| n["type"] == "latex_block"));
    assert!(nodes.iter().any(|n| n["type"] == "horizontal_rule"));
    assert!(nodes.iter().any(|n| n["type"] == "captionedImage"));
    assert!(nodes.iter().any(|n| {
        n["type"] == "image2"
            && n["attrs"]["src"] == format!("folio-upload://{}", payload.images[0].placeholder_id)
    }));
    assert!(nodes.iter().any(|n| n["type"] == "footnoteAnchor" && n["attrs"]["number"] == 1));
    assert!(nodes.iter().any(|n| n["type"] == "footnote" && n["attrs"]["number"] == 1));
    assert!(payload.draft_body_json.contains("E = mc²"));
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
                "GET /v1/image/{img_id} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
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
fn given_running_bridge_when_attacker_sends_bad_token_web_origin_or_phishing_redirect_then_rejects_all()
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
        // 1. Missing/wrong token rejected with 403
        let (s1, _, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: wrong\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s1, 403);

        // 2. Arbitrary web Origin rejected with 403 even with valid token
        let (s2, _, _) = send_raw_http(
            port,
            &format!(
                "GET /v1/job HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example.com\r\nX-Folio-Bridge-Token: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert_eq!(s2, 403);

        // 3. Phishing draft_url on unrelated host rejected with 400
        let evil_body = json!({
            "ok": true,
            "draft_id": "123",
            "draft_url": "https://evil.example.com/phish"
        })
        .to_string();
        let (s3, _, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{evil_body}",
                evil_body.len()
            ),
        );
        assert_eq!(s3, 400);

        // 4. Clean error report terminates bridge cleanly
        let err_body = json!({ "ok": false, "error": "Please sign in to Substack first." }).to_string();
        let (s4, _, _) = send_raw_http(
            port,
            &format!(
                "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
                err_body.len()
            ),
        );
        assert_eq!(s4, 200);
    });

    let err = bridge
        .wait_for_draft_result(Duration::from_secs(5))
        .expect_err("error payload must surface as Err");
    client.join().expect("client thread");
    assert!(err.to_string().contains("sign in"));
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
            },
            DiscoveredSubstackPublication {
                name: "Custom".to_owned(),
                url: "https://essays.example.org".to_owned(),
            },
        ]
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
}
