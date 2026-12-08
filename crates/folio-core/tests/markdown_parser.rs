use folio_core::{
    BIBLIOGRAPHY_END, BIBLIOGRAPHY_START, BlockKind, CitationToken, DocumentBuffer, InlineKind,
    InlineObject, TableAlign, detect_active_citation_trigger, extract_document_citations,
    extract_headings, parse_block, project_block, upsert_managed_bibliography,
};

#[test]
fn parses_headings_tables_display_math_code_blocks_frontmatter_and_footnotes() {
    assert_eq!(
        parse_block("## Chapter Two\n").kind,
        BlockKind::Heading {
            level: 2,
            prefix_bytes: 3,
        }
    );

    let table_md = "| Name | Score |\n| :--- | ---: |\n| Ada | 99 |\n| Alan | 98 |";
    assert_eq!(
        parse_block(table_md).kind,
        BlockKind::Table {
            headers: vec!["Name".into(), "Score".into()],
            alignments: vec![TableAlign::Left, TableAlign::Right],
            rows: vec![
                vec!["Ada".into(), "99".into()],
                vec!["Alan".into(), "98".into()],
            ],
        }
    );

    assert_eq!(
        parse_block("$$\n\\int_0^1 x^2 dx = \\frac{1}{3}\n$$").kind,
        BlockKind::DisplayMath {
            tex: "\\int_0^1 x^2 dx = \\frac{1}{3}".into(),
        }
    );

    assert_eq!(
        parse_block("```rust\nlet x = 1;\n```").kind,
        BlockKind::CodeBlock {
            lang: "rust".into(),
            code: "let x = 1;".into(),
        }
    );

    assert_eq!(
        parse_block("---\ntitle: Draft\n---").kind,
        BlockKind::Frontmatter {
            raw_yaml: "title: Draft".into(),
        }
    );

    assert_eq!(
        parse_block("[^n1]: Footnote body text.").kind,
        BlockKind::FootnoteDef { label: "n1".into() }
    );
}

#[test]
fn parses_inline_emphasis_links_images_math_and_pandoc_citations() {
    let text = "Read *italic*, **bold**, `code`, $E=mc^2$, ![fig](a.png), [site](https://x.io), and [@smith2020, p. 42; @jones2021].";
    let parsed = parse_block(text);

    assert!(parsed.inlines.iter().any(|s| s.kind == InlineKind::Emphasis));
    assert!(parsed.inlines.iter().any(|s| s.kind == InlineKind::Strong));
    assert!(parsed.inlines.iter().any(|s| s.kind == InlineKind::Code));
    assert!(parsed.inlines.iter().any(|s| s.kind == InlineKind::InlineMath { tex: "E=mc^2".into() }));
    assert!(parsed.inlines.iter().any(|s| {
        s.kind == InlineKind::Image {
            alt: "fig".into(),
            path: "a.png".into(),
        }
    }));
    assert!(parsed.inlines.iter().any(|s| {
        s.kind == InlineKind::Link {
            url: "https://x.io".into(),
        }
    }));
    assert!(parsed.inlines.iter().any(|s| {
        s.kind == InlineKind::Citation {
            items: vec![
                CitationToken {
                    key: "smith2020".into(),
                    locator: Some("p. 42".into()),
                },
                CitationToken {
                    key: "jones2021".into(),
                    locator: None,
                },
            ],
        }
    }));
}

#[test]
fn live_preview_hides_markers_outside_cursor_and_reveals_raw_markdown_when_cursor_enters() {
    let raw = "Hello **bold** and [@smith2020] plus $x^2$.";
    let parsed = parse_block(raw);

    // Cursor at byte 0 (outside all inline spans): delimiters hide, citation resolves to MLA,
    // inline math becomes U+FFFC inline object.
    let outside = project_block(raw, &parsed, Some(0), |_| Some("(Smith 2020)".into()));
    outside.check_invariants();
    assert_eq!(outside.display_text, "Hello bold and (Smith 2020) plus \u{FFFC}.");
    assert!(outside.runs.iter().any(|r| r.style.bold && &outside.display_text[r.display_range.clone()] == "bold"));
    assert!(outside.runs.iter().any(|r| r.style.citation && &outside.display_text[r.display_range.clone()] == "(Smith 2020)"));
    assert!(outside.runs.iter().any(|r| r.object == Some(InlineObject::Math { tex: "x^2".into() })));

    // Bidirectional byte map stays consistent across hidden markers.
    let raw_b = raw.find("bold").unwrap();
    let disp_b = outside.raw_to_display(raw_b);
    assert_eq!(&outside.display_text[disp_b..disp_b + 4], "bold");
    assert_eq!(outside.display_to_raw(disp_b), raw_b);

    // Cursor inside `**bold**` reveals `**bold**` while keeping `[@smith2020]` rendered as `(Smith 2020)`.
    let inside_bold = project_block(raw, &parsed, Some(raw_b + 2), |_| Some("(Smith 2020)".into()));
    inside_bold.check_invariants();
    assert_eq!(inside_bold.display_text, "Hello **bold** and (Smith 2020) plus \u{FFFC}.");

    // Cursor inside `[@smith2020]` expands raw citation syntax while hiding `**`.
    let raw_cite = raw.find("[@smith2020]").unwrap() + 3;
    let inside_cite = project_block(raw, &parsed, Some(raw_cite), |_| Some("(Smith 2020)".into()));
    inside_cite.check_invariants();
    assert_eq!(inside_cite.display_text, "Hello bold and [@smith2020] plus \u{FFFC}.");
}

#[test]
fn parses_single_line_display_math_block_without_leaving_dollar_delimiters() {
    let raw = r"$$\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}$$";
    let parsed = parse_block(raw);
    assert_eq!(
        parsed.kind,
        BlockKind::DisplayMath {
            tex: r"\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}".to_owned()
        }
    );
    assert!(parsed.inlines.is_empty());
}

#[test]
fn detects_active_citation_trigger_and_extracts_citations_and_headings() {
    let text = "As noted in [@typog";
    let trig = detect_active_citation_trigger(text, text.len()).expect("should trigger");
    assert_eq!(trig.query, "typog");
    assert_eq!(&text[trig.replace_range], "[@typog");

    // Closed citation with cursor after `]` does not trigger autocomplete.
    let closed = "As noted in [@typog] today";
    assert!(detect_active_citation_trigger(closed, closed.len()).is_none());

    let doc = DocumentBuffer::from_markdown(
        "# First\n\nSee [@a].\n\n```md\n[@ignored-in-code]\n```\n\n## Second\n\nAlso [@b, p. 3].",
    );
    let cites = extract_document_citations(&doc);
    assert_eq!(cites.len(), 2);
    assert_eq!(cites[0].items[0].key, "a");
    assert_eq!(cites[1].items[0].key, "b");
    assert_eq!(cites[1].items[0].locator.as_deref(), Some("p. 3"));

    let headings = extract_headings(&doc);
    assert_eq!(headings.len(), 2);
    assert_eq!(headings[0].level, 1);
    assert_eq!(headings[0].title, "First");
    assert_eq!(headings[1].level, 2);
    assert_eq!(headings[1].title, "Second");
}

#[test]
fn upserts_managed_bibliography_block_idempotently_and_removes_when_empty() {
    let mut doc = DocumentBuffer::from_markdown("Essay body citing [@smith2020].");
    let v0 = doc.version();

    // First insert appends the managed block cleanly.
    assert!(upsert_managed_bibliography(&mut doc, "## Works Cited\n\nSmith, Jane. *Craft*. 2020."));
    doc.check_invariants();
    assert!(doc.text().contains(BIBLIOGRAPHY_START));
    assert!(doc.text().contains("Smith, Jane."));
    assert!(doc.text().contains(BIBLIOGRAPHY_END));
    let v1 = doc.version();
    assert!(v1 > v0);

    // Repeating the identical content is a no-op (no version bump).
    assert!(!upsert_managed_bibliography(&mut doc, "## Works Cited\n\nSmith, Jane. *Craft*. 2020."));
    assert_eq!(doc.version(), v1);

    // Switching style (e.g., MLA -> Chicago) updates in place without duplicating markers.
    assert!(upsert_managed_bibliography(&mut doc, "## Bibliography\n\nSmith, Jane. *Craft*. 2020."));
    doc.check_invariants();
    assert_eq!(doc.text().matches(BIBLIOGRAPHY_START).count(), 1);
    assert!(doc.text().contains("## Bibliography"));
    assert!(!doc.text().contains("## Works Cited"));

    // Empty bibliography removes the managed block cleanly.
    assert!(upsert_managed_bibliography(&mut doc, ""));
    doc.check_invariants();
    assert_eq!(doc.text(), "Essay body citing [@smith2020].");
}

#[test]
fn citation_trigger_ignores_inline_code_backticks_and_prose_after_backtick() {
    let line = "Type `[@` anywhere to search bookmarks and press `Tab`.";
    assert!(detect_active_citation_trigger(line, line.len()).is_none());
    assert!(detect_active_citation_trigger(line, 8).is_none());

    let real = "See [@bring";
    let trig = detect_active_citation_trigger(real, real.len()).expect("active trigger");
    assert_eq!(trig.query, "bring");
}
