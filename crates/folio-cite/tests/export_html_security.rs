//! Security specifications (BDD + stateless PBT) for `export_html` media URI validation
//! and single-quote HTML escaping (Audit 05 CITE-04).

use folio_cite::{
    BibliographyPlacement, FormattedBibEntry, FormattedDocumentCitations, export_bibliography_html,
    export_html,
};
use folio_core::{BlockData, DocumentBuffer};
use proptest::prelude::*;

fn empty_formatted() -> FormattedDocumentCitations {
    FormattedDocumentCitations {
        placement: BibliographyPlacement::Bibliography,
        heading_title: "References".into(),
        inline_labels: Vec::new(),
        inline_markdown_labels: Vec::new(),
        entries: Vec::new(),
        managed_markdown: String::new(),
    }
}

fn image_block(alt: &str, path: &str) -> BlockData {
    BlockData::Image {
        alt: alt.into(),
        path: path.into(),
        raw_edit: None,
    }
}

fn video_block(caption: &str, path: &str) -> BlockData {
    BlockData::Video {
        caption: caption.into(),
        path: path.into(),
        raw_edit: None,
    }
}

#[test]
fn given_unsafe_media_uri_schemes_when_exporting_html_then_blocks_src_attribute_for_image_and_video()
{
    let unsafe_uris = [
        "javascript:alert(1)",
        "JAVASCRIPT:alert(1)",
        "  javascript:alert(1)  ",
        "java\tscript:alert(1)",
        "java\nscript:alert(1)",
        "data:image/svg+xml;base64,PHN2Zy8+",
        "data:text/html,<script>alert(1)</script>",
        "vbscript:msgbox(1)",
        "file:///etc/passwd",
        "//evil.example/tracker.png",
        "/\\evil.example/tracker.png",
        "\\evil.example\\share\\x.png",
        "http:javascript:alert(1)",
        "https:evil.example/x.png",
    ];

    for bad_uri in unsafe_uris {
        let doc = DocumentBuffer::from_blocks(vec![
            image_block("Diagram", bad_uri),
            video_block("Clip", bad_uri),
        ]);

        let html = export_html(&doc, &empty_formatted(), "Essay");
        assert!(
            !html.contains("src=\""),
            "unsafe media URI `{bad_uri}` must not produce a src attribute in exported HTML:\n{html}"
        );
        assert!(
            html.contains("<figcaption>Diagram</figcaption>"),
            "image caption should remain present for `{bad_uri}`"
        );
        assert!(
            html.contains("<figcaption>Clip</figcaption>"),
            "video caption should remain present for `{bad_uri}`"
        );
    }
}

#[test]
fn given_safe_media_uris_when_exporting_html_then_preserves_http_https_and_relative_src() {
    let safe_pairs = [
        (
            "https://cdn.example.org/img/fig1.png",
            "https://cdn.example.org/media/clip1.mp4",
        ),
        (
            "http://example.org/img/fig2.jpg",
            "http://example.org/media/clip.mp4",
        ),
        ("images/diagram.webp", "videos/demo.webm"),
        ("./assets/fig-2.png", "./assets/demo.mp4"),
        ("../shared/photo.png", "../shared/demo.webm"),
        ("/static/photo.jpg", "/static/clip.mov"),
        ("assets/time_12:30.png", "assets/clip_12:30.mp4"),
    ];

    for (good_img, good_vid) in safe_pairs {
        let doc = DocumentBuffer::from_blocks(vec![
            image_block("Good Image", good_img),
            video_block("Good Video", good_vid),
        ]);

        let html = export_html(&doc, &empty_formatted(), "Essay");
        let expected_img = format!("<img src=\"{good_img}\" alt=\"Good Image\" />");
        let expected_vid = format!("<video controls src=\"{good_vid}\"></video>");
        assert!(
            html.contains(&expected_img),
            "safe image URI `{good_img}` must render `{expected_img}`, got:\n{html}"
        );
        assert!(
            html.contains(&expected_vid),
            "safe video URI `{good_vid}` must render `{expected_vid}`, got:\n{html}"
        );
    }
}

#[test]
fn given_single_quotes_in_text_and_attributes_when_exporting_html_then_escapes_to_numeric_entity() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("O'Brien's 'quoted' essay"),
        image_block("Author's 'figure'", "images/author's.png"),
    ]);
    let formatted = FormattedDocumentCitations {
        placement: BibliographyPlacement::Bibliography,
        heading_title: "Author's References".into(),
        inline_labels: Vec::new(),
        inline_markdown_labels: Vec::new(),
        entries: vec![FormattedBibEntry {
            cite_key: "obrien2024".into(),
            number: 1,
            formatted_text: "O'Brien, 'Notes on Security' (2024).".into(),
            formatted_markdown: "O'Brien, 'Notes on Security' (2024).".into(),
        }],
        managed_markdown: String::new(),
    };

    let html = export_html(&doc, &formatted, "O'Brien's Title");
    assert!(
        html.contains("<title>O&#39;Brien&#39;s Title</title>"),
        "title must escape single quotes: {html}"
    );
    assert!(
        html.contains("<p>O&#39;Brien&#39;s &#39;quoted&#39; essay</p>"),
        "body text must escape single quotes: {html}"
    );
    assert!(
        html.contains("src=\"images/author&#39;s.png\" alt=\"Author&#39;s &#39;figure&#39;\""),
        "media attributes must escape single quotes: {html}"
    );
    assert!(
        html.contains("<h2>Author&#39;s References</h2>"),
        "bibliography heading must escape single quotes: {html}"
    );
    assert!(
        html.contains("<li>O&#39;Brien, &#39;Notes on Security&#39; (2024).</li>"),
        "bibliography items must escape single quotes: {html}"
    );

    let bib_only = export_bibliography_html(&formatted, "O'Brien's Bib");
    assert!(bib_only.contains("<title>O&#39;Brien&#39;s Bib</title>"));
    assert!(bib_only.contains("<li>O&#39;Brien, &#39;Notes on Security&#39; (2024).</li>"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_non_http_schemes_never_produce_media_src_in_export_html(
        scheme in "[a-zA-Z][a-zA-Z0-9+.-]{0,12}"
            .prop_filter("exclude http/https", |s| !s.eq_ignore_ascii_case("http") && !s.eq_ignore_ascii_case("https")),
        rest in "[a-zA-Z0-9_./,:;?=+-]{1,40}",
    ) {
        let uri = format!("{scheme}:{rest}");
        let doc = DocumentBuffer::from_blocks(vec![
            image_block("Alt", &uri),
            video_block("Cap", &uri),
        ]);
        let html = export_html(&doc, &empty_formatted(), "Title");
        prop_assert!(!html.contains("src=\""), "unexpected src in HTML: {html}");
    }

    #[test]
    fn pbt_single_quotes_in_document_text_are_always_escaped_in_export_html(
        left in "[a-zA-Z0-9 ]{1,16}",
        right in "[a-zA-Z0-9 ]{1,16}",
    ) {
        let text = format!("{left}'{right}");
        let doc = DocumentBuffer::from_blocks(vec![BlockData::text(&text)]);
        let html = export_html(&doc, &empty_formatted(), &text);
        let body_start = html.find("<body>").expect("body tag");
        let body_slice = &html[body_start..];
        prop_assert!(!body_slice.contains('\''), "unescaped single quote in body: {body_slice}");
        prop_assert!(body_slice.contains("&#39;"), "expected escaped &#39; in body: {body_slice}");
    }
}
