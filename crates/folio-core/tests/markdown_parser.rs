use folio_core::{
    BIBLIOGRAPHY_END, BIBLIOGRAPHY_START, BibliographyEntrySpec, BlockData, BlockKind, BlockType,
    CitationToken, DocPos, DocumentBuffer, InlineKind, InlineObject, TableAlign,
    detect_active_citation_trigger, extract_document_citations, extract_headings, parse_block,
    project_block, reconcile_bibliography,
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

    assert!(
        parsed
            .inlines
            .iter()
            .any(|s| s.kind == InlineKind::Emphasis)
    );
    assert!(parsed.inlines.iter().any(|s| s.kind == InlineKind::Strong));
    assert!(parsed.inlines.iter().any(|s| s.kind == InlineKind::Code));
    assert!(parsed.inlines.iter().any(|s| s.kind
        == InlineKind::InlineMath {
            tex: "E=mc^2".into()
        }));
    assert!(parsed.inlines.iter().any(|s| {
        s.kind
            == InlineKind::Image {
                alt: "fig".into(),
                path: "a.png".into(),
            }
    }));
    assert!(parsed.inlines.iter().any(|s| {
        s.kind
            == InlineKind::Link {
                url: "https://x.io".into(),
            }
    }));
    assert!(parsed.inlines.iter().any(|s| {
        s.kind
            == InlineKind::Citation {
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
    assert_eq!(
        outside.display_text,
        "Hello bold and (Smith 2020) plus \u{FFFC}."
    );
    assert!(
        outside
            .runs
            .iter()
            .any(|r| r.style.is_bold() && &outside.display_text[r.display_range.clone()] == "bold")
    );
    assert!(outside.runs.iter().any(|r| r.style.is_citation()
        && &outside.display_text[r.display_range.clone()] == "(Smith 2020)"));
    assert_eq!(outside.citations.len(), 1);
    assert_eq!(outside.citations[0].keys, vec!["smith2020"]);
    assert_eq!(
        &outside.display_text[outside.citations[0].display_range.clone()],
        "(Smith 2020)"
    );
    assert!(
        outside
            .runs
            .iter()
            .any(|r| r.object == Some(InlineObject::Math { tex: "x^2".into() }))
    );

    // Bidirectional byte map stays consistent across hidden markers.
    let raw_b = raw.find("bold").unwrap();
    let disp_b = outside.raw_to_display(raw_b);
    assert_eq!(&outside.display_text[disp_b..disp_b + 4], "bold");
    assert_eq!(outside.display_to_raw(disp_b), raw_b);

    // Cursor inside `**bold**` reveals `**bold**` while keeping `[@smith2020]` rendered as `(Smith 2020)`.
    let inside_bold = project_block(raw, &parsed, Some(raw_b + 2), |_| {
        Some("(Smith 2020)".into())
    });
    inside_bold.check_invariants();
    assert_eq!(
        inside_bold.display_text,
        "Hello **bold** and (Smith 2020) plus \u{FFFC}."
    );

    // Cursor inside `[@smith2020]` expands raw citation syntax while hiding `**`.
    let raw_cite = raw.find("[@smith2020]").unwrap() + 3;
    let inside_cite = project_block(raw, &parsed, Some(raw_cite), |_| {
        Some("(Smith 2020)".into())
    });
    inside_cite.check_invariants();
    assert_eq!(
        inside_cite.display_text,
        "Hello bold and [@smith2020] plus \u{FFFC}."
    );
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

fn assert_bib_entry(doc: &DocumentBuffer, idx: usize, expected_key: &str, expected_substr: &str) {
    assert_eq!(
        doc.block(idx).data.block_type(),
        BlockType::BibliographyEntry
    );
    let BlockData::BibliographyEntry { cite_key, text } = &doc.block(idx).data else {
        panic!("expected BibliographyEntry at block {idx}");
    };
    assert_eq!(cite_key, expected_key);
    assert!(text.to_string().contains(expected_substr));
}

#[test]
fn reconciles_bibliography_heading_and_entry_blocks_without_polluting_undo() {
    let mut doc = DocumentBuffer::from_markdown("Essay body.");
    // Insert a citation as a real user edit so we have an undoable edit in the stack.
    let end = doc.end_pos();
    doc.replace_range(end..end, " See [@smith2020].", end);
    let v_after_edit = doc.version();
    assert_eq!(extract_document_citations(&doc).len(), 1);

    let smith = BibliographyEntrySpec {
        cite_key: "smith2020".into(),
        formatted_markdown: "Smith, Jane. *Craft*. 2020.".into(),
    };
    let knuth = BibliographyEntrySpec {
        cite_key: "knuth1984".into(),
        formatted_markdown: "Knuth, Donald. *The TeXbook*. 1984.".into(),
    };

    // 1. Reconciling adds a Level-2 Heading + one BibliographyEntry block per cited source.
    assert!(reconcile_bibliography(
        &mut doc,
        "Works Cited",
        std::slice::from_ref(&smith)
    ));
    doc.check_invariants();
    assert_eq!(doc.block_count(), 3);
    assert_eq!(doc.block(1).data.block_type(), BlockType::Heading2);
    assert_eq!(doc.block(1).data.editable_text(), "Works Cited");
    assert_bib_entry(&doc, 2, "smith2020", "Smith, Jane.");
    let v1 = doc.version();
    assert!(v1 > v_after_edit);

    // 2. Repeating the identical spec is an O(1)-diff no-op (zero version bump).
    assert!(!reconcile_bibliography(
        &mut doc,
        "Works Cited",
        std::slice::from_ref(&smith)
    ));
    assert_eq!(doc.version(), v1);

    // 3. Adding a second entry and switching heading updates in place cleanly.
    assert!(reconcile_bibliography(
        &mut doc,
        "Bibliography",
        &[knuth.clone(), smith.clone()],
    ));
    doc.check_invariants();
    assert_eq!(doc.block_count(), 4);
    assert_eq!(doc.block(1).data.editable_text(), "Bibliography");
    assert_bib_entry(&doc, 2, "knuth1984", "Knuth, Donald.");
    assert_bib_entry(&doc, 3, "smith2020", "Smith, Jane.");

    // 4. Undo must undo the prose citation edit directly, NOT fight the derived bibliography!
    let _ = doc.undo();
    assert!(!doc.block(0).data.editable_text().contains("[@smith2020]"));
    assert!(extract_document_citations(&doc).is_empty());

    // 5. Reconciling with zero entries removes BOTH all BibliographyEntry blocks AND the heading.
    assert!(reconcile_bibliography(&mut doc, "Bibliography", &[]));
    doc.check_invariants();
    assert_eq!(doc.block_count(), 1);
    assert_eq!(doc.text(), "Essay body.");
}

#[test]
fn converting_prose_with_citation_to_code_clears_citations_and_scales_to_200k_words() {
    let mut doc = DocumentBuffer::from_markdown("See [@smith2020] in prose.");
    assert_eq!(extract_document_citations(&doc).len(), 1);

    // Converting to a Code block must immediately exclude its citations from extraction.
    doc.convert_block_type(0, BlockType::Code, DocPos::ZERO);
    doc.check_invariants();
    assert!(extract_document_citations(&doc).is_empty());

    // Build a 3,000-block (~200k-word) document with only 30 cited blocks scattered throughout.
    let filler = "Typography organizes visual space so that every paragraph balances optical margin rhythm, ligatures, and readable cadence across long essays. ".repeat(4);
    let mut big = String::with_capacity(1_800_000);
    for i in 0..3000 {
        if i % 100 == 0 {
            big.push_str(&format!(
                "Cited passage number {i} referencing [@ref{i}].\n\n"
            ));
        } else {
            big.push_str(&filler);
            big.push_str("\n\n");
        }
    }
    let big_doc = DocumentBuffer::from_markdown(&big);
    assert_eq!(extract_document_citations(&big_doc).len(), 30);

    let t0 = std::time::Instant::now();
    let mut found_len = 0;
    for _ in 0..20 {
        found_len = extract_document_citations(&big_doc).len();
    }
    let avg_us = (t0.elapsed().as_secs_f64() * 1_000_000.0) / 20.0;
    assert_eq!(found_len, 30);
    let budget_us = if cfg!(debug_assertions) {
        25_000.0
    } else {
        2_500.0
    };
    assert!(
        avg_us < budget_us,
        "Parallel citation scan took {avg_us:.1} us avg (budget < {budget_us:.1} us)"
    );
    assert!(BIBLIOGRAPHY_START.contains("folio") && BIBLIOGRAPHY_END.contains("folio"));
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

#[test]
fn citation_trigger_accepts_long_urls_and_dois_while_rejecting_long_prose() {
    let long_url = "https://link.springer.com/article/10.1007/s00236-020-00375-5?utm_source=research&section=microtypography#abstract";
    assert!(long_url.len() > 80);
    let line = format!("See [@{long_url}");
    let trig = detect_active_citation_trigger(&line, line.len())
        .expect("long URL after [@ must keep citation trigger active");
    assert_eq!(trig.query, long_url);
    assert_eq!(trig.replace_range, 4..line.len());

    // Bare domain with path > 80 chars also stays active while typing or pasting.
    let bare_long = "en.wikipedia.org/wiki/Knuth_Plass_line_breaking_algorithm_for_proportional_digital_typography";
    let line_bare = format!("Compare [@{bare_long}");
    let trig_bare = detect_active_citation_trigger(&line_bare, line_bare.len())
        .expect("long scheme-less URL after [@ must stay active");
    assert_eq!(trig_bare.query, bare_long);

    // Runaway plain prose > 80 chars with spaces still terminates cleanly.
    let runaway = "See [@this is a very long unclosed prose sentence that clearly is not a citation query or a link at all anywhere in the paragraph";
    assert!(detect_active_citation_trigger(runaway, runaway.len()).is_none());
}

#[test]
fn parallel_markdown_parser_matches_sequential_across_fences_math_tables_and_legacy_bib() {
    use folio_core::document::parse_markdown_to_blocks_sequential;

    let mut md = String::with_capacity(420_000);
    for i in 0..700usize {
        let nl = if i % 3 == 0 { "\r\n" } else { "\n" };
        md.push_str(&format!("# Chapter {i}{nl}{nl}"));
        md.push_str(&format!(
            "First line of paragraph {i} with citation [@ref{i}].{nl}Continuation line {i}.{nl}{nl}"
        ));
        md.push_str(&format!(
            "```rust{nl}fn f_{i}() {{{nl}{nl}    // # fake heading inside fence{nl}    // $${nl}    let x = 1;{nl}}}{nl}```{nl}{nl}"
        ));
        md.push_str(&format!("~~~python{nl}# comment{nl}{nl}---{nl}~~~{nl}{nl}"));
        md.push_str(&format!("$${nl}\\int_0^{i} x dx{nl}{nl}+ y{nl}$${nl}{nl}"));
        md.push_str(&format!("$$E = m c^2 + {i}$${nl}{nl}"));
        md.push_str(&format!(
            "| Col A | Col B |{nl}| :---: | ---: |{nl}| v{i} | w{i} |{nl}{nl}"
        ));
        md.push_str(&format!(
            "> Quote line 1 for {i}{nl}> Quote line 2 for {i}{nl}{nl}"
        ));
        md.push_str(&format!("- Bullet {i}{nl}1. Numbered {i}{nl}{nl}"));
        md.push_str(&format!("![Alt {i}](img_{}.png){nl}{nl}", i % 4));
        md.push_str(&format!("* * *{nl}{nl}"));
        if i % 50 == 0 {
            md.push_str(&format!(
                "{BIBLIOGRAPHY_START}{nl}{nl}## Legacy References{nl}{nl}Old line{nl}{BIBLIOGRAPHY_END}{nl}{nl}"
            ));
        }
    }
    assert!(
        md.len() > 300_000,
        "fixture must exceed parallel chunk threshold"
    );

    let seq_blocks = parse_markdown_to_blocks_sequential(&md);
    let par_blocks = folio_core::parse_markdown_to_blocks(&md);
    assert_eq!(
        par_blocks, seq_blocks,
        "parallel parse_markdown_to_blocks must match sequential parsing block-for-block"
    );

    let seq_doc = DocumentBuffer::from_blocks(seq_blocks);
    let par_doc = DocumentBuffer::from_markdown(&md);
    par_doc.check_invariants();
    assert_eq!(par_doc.block_count(), seq_doc.block_count());
    assert_eq!(par_doc.total_words(), seq_doc.total_words());
    assert_eq!(par_doc.heading_count(), seq_doc.heading_count());
    for idx in 0..seq_doc.block_count() {
        let a = par_doc.block(idx);
        let b = seq_doc.block(idx);
        assert_eq!(a.id, b.id, "block {idx} id mismatch");
        assert_eq!(a.data, b.data, "block {idx} data mismatch");
        assert_eq!(
            a.word_count, b.word_count,
            "block {idx} word_count mismatch"
        );
        assert!(
            (a.height() - b.height()).abs() < 1e-4,
            "block {idx} height mismatch"
        );
    }
}

#[test]
fn gfm_callouts_parse_serialize_roundtrip_and_convert_via_typing_shortcuts() {
    use folio_core::CalloutKind;

    let md = "\
> [!NOTE]
> Useful context for skimmers.

> [!tip]
> Prefer **explicit** invariants.
> Second line joins cleanly.

> [!IMPORTANT] Crucial information on one line.

> [!WARNING]

> [!CAUTION]
> Irreversible operation.

> [!UNKNOWN]
> Stays a normal blockquote.
";

    let doc = DocumentBuffer::from_markdown(md);
    doc.check_invariants();
    assert_eq!(doc.block_count(), 6);
    assert_eq!(
        doc.block(0).data,
        BlockData::callout(CalloutKind::Note, "Useful context for skimmers.")
    );
    assert_eq!(
        doc.block(1).data,
        BlockData::callout(
            CalloutKind::Tip,
            "Prefer **explicit** invariants. Second line joins cleanly."
        )
    );
    assert_eq!(
        doc.block(2).data,
        BlockData::callout(CalloutKind::Important, "Crucial information on one line.")
    );
    assert_eq!(doc.block(3).data, BlockData::callout(CalloutKind::Warning, ""));
    assert_eq!(
        doc.block(4).data,
        BlockData::callout(CalloutKind::Caution, "Irreversible operation.")
    );
    assert_eq!(
        doc.block(5).data.block_type(),
        BlockType::Quote,
        "unrecognized [!UNKNOWN] tag must remain a regular Quote"
    );

    // Markdown export produces canonical GFM alert syntax and round-trips losslessly.
    let exported = doc.to_markdown();
    assert!(exported.contains("> [!NOTE]\n> Useful context for skimmers."));
    assert!(exported.contains("> [!WARNING]"));
    let reparsed = DocumentBuffer::from_markdown(&exported);
    assert_eq!(reparsed.block_count(), doc.block_count());
    for i in 0..doc.block_count() {
        assert_eq!(reparsed.block(i).data, doc.block(i).data);
    }
}

#[test]
fn gfm_callouts_convert_via_live_typing_shortcuts() {
    use folio_core::CalloutKind;

    // Live typing flow 1: `> ` turns Text into Quote, then `[!warning] ` turns Quote into Warning Callout.
    let mut live = DocumentBuffer::from_markdown("");
    live.insert_text(DocPos::ZERO, "> ");
    let out1 = live
        .try_markdown_prefix_shortcut(DocPos::new(0, 2))
        .expect("> shortcut");
    assert_eq!(live.block(0).data.block_type(), BlockType::Quote);
    live.insert_text(out1.new_cursor, "[!warning] ");
    let out2 = live
        .try_markdown_prefix_shortcut(DocPos::new(0, 11))
        .expect("[!warning] shortcut in Quote");
    assert_eq!(out2.new_cursor, DocPos::ZERO);
    assert_eq!(live.block(0).data, BlockData::callout(CalloutKind::Warning, ""));

    // Live typing flow 2: `> ` then `[!tip]` and Enter inside Quote converts to empty Tip Callout.
    let mut live_enter = DocumentBuffer::from_blocks(vec![BlockData::quote("[!tip]")]);
    let enter_out = live_enter.smart_enter(DocPos::new(0, 6), None);
    assert_eq!(enter_out.new_cursor, DocPos::ZERO);
    assert_eq!(
        live_enter.block(0).data,
        BlockData::callout(CalloutKind::Tip, "")
    );

    // Live typing flow 3: direct shorthand `!caution ` in a Text paragraph.
    let mut live_short = DocumentBuffer::from_markdown("");
    live_short.insert_text(DocPos::ZERO, "!caution ");
    let out3 = live_short
        .try_markdown_prefix_shortcut(DocPos::new(0, 9))
        .expect("!caution shorthand");
    assert_eq!(out3.new_cursor, DocPos::ZERO);
    assert_eq!(
        live_short.block(0).data,
        BlockData::callout(CalloutKind::Caution, "")
    );

    // Pressing Enter inside an empty Callout downgrades it to Text; Backspace at offset 0 of a
    // non-empty Callout downgrades it to Text preserving body copy.
    let _ = live_short.smart_enter(DocPos::ZERO, None);
    assert_eq!(live_short.block(0).data.block_type(), BlockType::Text);

    let mut back = DocumentBuffer::from_blocks(vec![BlockData::callout(CalloutKind::Note, "Keep")]);
    let _ = back.smart_backspace(DocPos::ZERO, None);
    assert_eq!(back.block(0).data, BlockData::text("Keep"));
}

#[test]
fn block_typing_shortcuts_respect_marker_and_length_boundaries() {
    use folio_core::CalloutKind;

    // Lock in CalloutKind labels, Enter shortcuts, and prefix shortcut boundaries.
    assert_eq!(
        CalloutKind::ALL.map(CalloutKind::label),
        ["Note", "Tip", "Important", "Warning", "Caution"]
    );
    for rule in ["---", "***", "___"] {
        let mut d = DocumentBuffer::from_blocks(vec![BlockData::text("lead"), BlockData::text(rule)]);
        let o = d.smart_enter(DocPos::new(1, 3), None);
        assert_eq!(d.block(1).data, BlockData::Divider);
        assert_eq!(o.new_cursor, DocPos::new(2, 0));
    }
    let mut d_math = DocumentBuffer::from_blocks(vec![BlockData::text("$$")]);
    let _ = d_math.smart_enter(DocPos::new(0, 2), None);
    assert_eq!(d_math.block(0).data.block_type(), BlockType::Latex);

    let mut d_code = DocumentBuffer::from_blocks(vec![BlockData::text("```rust")]);
    let _ = d_code.smart_enter(DocPos::new(0, 7), None);
    assert_eq!(d_code.block(0).data.block_type(), BlockType::Code);
    let mut d_inline_ticks = DocumentBuffer::from_blocks(vec![BlockData::text("```a`b")]);
    let _ = d_inline_ticks.smart_enter(DocPos::new(0, 6), None);
    assert_eq!(d_inline_ticks.block(0).data.block_type(), BlockType::Text);

    let mut d_gt_enter = DocumentBuffer::from_blocks(vec![BlockData::text("> [!NOTE] body")]);
    let _ = d_gt_enter.smart_enter(DocPos::new(0, 14), None);
    assert_eq!(d_gt_enter.block(0).data, BlockData::callout(CalloutKind::Note, "body"));

    let mut d_gt_space = DocumentBuffer::from_markdown("");
    d_gt_space.insert_text(DocPos::ZERO, "> [!important] ");
    assert!(d_gt_space.try_markdown_prefix_shortcut(DocPos::new(0, 15)).is_some());
    assert_eq!(d_gt_space.block(0).data, BlockData::callout(CalloutKind::Important, ""));

    for (pfx, expected) in [
        ("# ", BlockType::Heading1),
        ("## ", BlockType::Heading2),
        ("### ", BlockType::Heading3),
        ("#### ", BlockType::Heading4),
        ("##### ", BlockType::Heading5),
        ("###### ", BlockType::Heading6),
        ("1. ", BlockType::NumberedItem),
    ] {
        let mut d = DocumentBuffer::from_markdown("");
        d.insert_text(DocPos::ZERO, pfx);
        assert!(d.try_markdown_prefix_shortcut(DocPos::new(0, pfx.len())).is_some());
        assert_eq!(d.block(0).data.block_type(), expected);
    }
    let mut d_dot = DocumentBuffer::from_markdown("");
    d_dot.insert_text(DocPos::ZERO, ". ");
    assert!(d_dot.try_markdown_prefix_shortcut(DocPos::new(0, 2)).is_none());

    // Long text/quote blocks above the shortcut cap split normally on Enter.
    let long_callout = format!("> [!NOTE] {}", "x".repeat(70));
    let mut d_long = DocumentBuffer::from_blocks(vec![BlockData::text(&long_callout)]);
    let _ = d_long.smart_enter(DocPos::new(0, long_callout.len()), None);
    assert_eq!(d_long.block(0).data.block_type(), BlockType::Text);
    let long_quote = format!("[!NOTE]{}", " ".repeat(30));
    let mut d_long_q = DocumentBuffer::from_blocks(vec![BlockData::quote(&long_quote)]);
    let _ = d_long_q.smart_enter(DocPos::new(0, long_quote.len()), None);
    assert_eq!(d_long_q.block(0).data.block_type(), BlockType::Quote);
}

#[test]
fn regression_parse_inlines_stays_linear_on_repeated_unclosed_openers() {
    use std::time::{Duration, Instant};

    let n = 8_000;
    let cases = [
        ("unclosed_u", "<u>".repeat(n)),
        ("unclosed_bracket", "[".repeat(n)),
        ("unclosed_image", "![".repeat(n)),
        ("unclosed_citation", "[@".repeat(n)),
        ("unclosed_footnote", "[^".repeat(n)),
        ("unclosed_angle", "<".repeat(n)),
        ("angle_single_close", format!("{}>", "<".repeat(n))),
        ("bracket_single_close", format!("{}]", "[".repeat(n))),
        ("citation_single_close", format!("{}]", "[@".repeat(n))),
    ];
    for (label, input) in cases {
        let start = Instant::now();
        let spans = folio_core::parse_inlines(&input, 0);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_millis(200),
            "parse_inlines({label}) took {elapsed:?} on n={n} (quadratic regression)"
        );
        if label != "citation_single_close" {
            assert!(spans.is_empty(), "{label} should emit zero spans");
        }
    }
}

#[test]
fn regression_multi_image_and_trailing_paren_paragraphs_stay_text() {
    use folio_core::parse_video_markdown;

    // Multi-image paragraphs and trailing parentheticals must remain Text blocks (never swallowed
    // into one corrupted Image or Video block).
    for line in [
        "![first](a.png) and ![second](b.png)",
        "![logo](logo.png) (copyright 2026)",
        "![logo](logo.png) (see demo.mp4)",
        "![a](x.png) trailing text",
        "![broken](unbalanced(path.png)",
    ] {
        let doc = DocumentBuffer::from_markdown(line);
        doc.check_invariants();
        assert_eq!(doc.block_count(), 1, "expected 1 block for {line:?}");
        assert_eq!(
            doc.block(0).data,
            BlockData::text(line),
            "{line:?} must parse as plain Text, not Image/Video"
        );
        assert_eq!(
            parse_video_markdown(line),
            None,
            "{line:?} must not parse as Video"
        );
        let roundtrip = DocumentBuffer::from_markdown(&doc.to_markdown());
        assert_eq!(roundtrip.block(0).data, BlockData::text(line));
    }

    // Valid standalone images with balanced parens or spaces in local paths still parse as Image.
    for (line, expected_alt, expected_path) in [
        ("![shot](assets/photo (1).png)", "shot", "assets/photo (1).png"),
        (
            "![shot](My Photos/Screenshot 2026.png)",
            "shot",
            "My Photos/Screenshot 2026.png",
        ),
        (r"![bad\]alt](a.png)", "bad]alt", "a.png"),
    ] {
        let doc = DocumentBuffer::from_markdown(line);
        doc.check_invariants();
        assert_eq!(
            doc.block(0).data,
            BlockData::Image {
                alt: expected_alt.into(),
                path: expected_path.into(),
                raw_edit: None,
            },
            "{line:?} should parse as standalone Image"
        );
    }
}

#[test]
fn regression_same_length_and_varying_length_replacement_projection_ranges() {
    use folio_core::{ScriptElementKind, project_block_data};

    // Given a paragraph containing a Pandoc citation whose resolved display text has the exact
    // same byte length as the raw citation ("[@phenomenology]" = 16 bytes -> "(Phenomenology!)" = 16 bytes).
    let raw = "See [@phenomenology] and **phenomenology** today.";
    let parsed = parse_block(raw);
    let cite_start = raw.find("[@phenomenology]").unwrap();
    let cite_end = cite_start + "[@phenomenology]".len();
    let inner_word_start = cite_start + 2; // 'p' inside `[@phenomenology]`
    let inner_word_end = cite_end - 1; // right before ']'

    let same_len_label = "(Phenomenology!)";
    assert_eq!(same_len_label.len(), "[@phenomenology]".len());

    let proj = project_block(raw, &parsed, None, |_| Some(same_len_label.to_owned()));
    proj.check_invariants();
    let label_disp_start = proj.display_text.find(same_len_label).unwrap();
    let label_disp_end = label_disp_start + same_len_label.len();

    // When mapping an interior raw offset of a same-length replacement segment, raw_to_display
    // must snap to the replacement start rather than offsetting linearly (+1 byte into the label).
    assert_eq!(proj.raw_to_display(inner_word_start), label_disp_start);
    assert_eq!(proj.raw_to_display(inner_word_end), label_disp_start);
    assert_eq!(proj.raw_to_display(cite_end), label_disp_end);

    // When mapping a search/spell raw range overlapping the replacement, raw_range_to_display_range
    // must cover the entire replacement label instead of shifting rightward by +1 byte.
    assert_eq!(
        proj.raw_range_to_display_range(inner_word_start..inner_word_end),
        label_disp_start..label_disp_end
    );

    // Different-length replacement ("(Smith 2020)") must also highlight the full resolved label
    // instead of collapsing to a zero-width display range.
    let short_label = "(Smith 2020)";
    let proj_short = project_block(raw, &parsed, None, |_| Some(short_label.to_owned()));
    proj_short.check_invariants();
    let short_start = proj_short.display_text.find(short_label).unwrap();
    let short_end = short_start + short_label.len();
    assert_eq!(
        proj_short.raw_range_to_display_range(inner_word_start..inner_word_end),
        short_start..short_end
    );

    // Verbatim formatted word "**phenomenology**" still maps to exact display bytes.
    let bold_start = raw.rfind("phenomenology").unwrap();
    let bold_end = bold_start + "phenomenology".len();
    let bold_disp = proj.raw_range_to_display_range(bold_start..bold_end);
    assert_eq!(&proj.display_text[bold_disp], "phenomenology");

    // Same-length replacement inside an uppercase screenplay SceneHeading keeps Replacement kind.
    let script_block = BlockData::script(
        ScriptElementKind::SceneHeading,
        "int. hall [@phenomenology] - night",
    );
    let script_proj =
        project_block_data(&script_block, None, |_| Some(same_len_label.to_owned()));
    script_proj.check_invariants();
    let s_cite_start = script_block
        .editable_text()
        .find("[@phenomenology]")
        .unwrap();
    let s_disp_start = script_proj.display_text.find(same_len_label).unwrap();
    assert_eq!(
        script_proj.raw_range_to_display_range((s_cite_start + 2)..(s_cite_start + 15)),
        s_disp_start..(s_disp_start + same_len_label.len())
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_raw_range_to_display_range_respects_boundaries_and_replacements(
        prefix in "[a-zA-Z0-9 ,.;:]{0,16}",
        bold_word in "[a-zA-Z]{1,10}",
        cite_key in "[a-z]{3,12}",
        cite_label_kind in 0u8..4,
        suffix in "[a-zA-Z0-9 .]{0,16}",
    ) {
        let raw_cite = format!("[@{cite_key}]");
        let label = match cite_label_kind {
            // Exact same byte length as `[@{cite_key}]`, starting with `(` instead of `[@`.
            0 => format!("({cite_key}!)"),
            // Multi-byte UTF-8 label with exact same byte length when possible (em-dash = 3 bytes).
            1 => {
                let target = raw_cite.len();
                let mut s = "(\u{2014}".to_owned();
                while s.len() + 1 < target {
                    s.push('x');
                }
                s.push(')');
                s
            }
            // Shorter replacement.
            2 => "(Ref)".to_owned(),
            // Longer replacement.
            _ => format!("(Author {cite_key}, 2026)"),
        };
        let raw = format!("{prefix} **{bold_word}** {raw_cite} {suffix}");
        let parsed = parse_block(&raw);
        let proj = project_block(&raw, &parsed, None, |_| Some(label.clone()));
        proj.check_invariants();

        // Check every valid raw char-boundary subrange of the citation maps to the full label.
        let cite_start = raw.find(&raw_cite).unwrap();
        let cite_end = cite_start + raw_cite.len();
        let disp_cite_start = proj.display_text.find(&label).unwrap();
        let disp_cite_end = disp_cite_start + label.len();

        let inner_key_start = cite_start + 2;
        let inner_key_end = cite_end - 1;
        let mapped_cite = proj.raw_range_to_display_range(inner_key_start..inner_key_end);
        proptest::prop_assert_eq!(mapped_cite, disp_cite_start..disp_cite_end);

        // Check verbatim bold word maps identically to `bold_word`.
        let bold_start = raw.find(&bold_word).unwrap();
        let bold_end = bold_start + bold_word.len();
        let mapped_bold = proj.raw_range_to_display_range(bold_start..bold_end);
        proptest::prop_assert_eq!(&proj.display_text[mapped_bold], bold_word.as_str());

        // Check arbitrary char-boundary ranges produce valid char-boundary display ranges.
        let bounds: Vec<usize> = raw.char_indices().map(|(i, _)| i).chain(std::iter::once(raw.len())).collect();
        for &a in &bounds {
            for &b in bounds.iter().filter(|&&x| x >= a) {
                let dr = proj.raw_range_to_display_range(a..b);
                proptest::prop_assert!(dr.start <= dr.end);
                proptest::prop_assert!(dr.end <= proj.display_text.len());
                proptest::prop_assert!(proj.display_text.is_char_boundary(dr.start));
                proptest::prop_assert!(proj.display_text.is_char_boundary(dr.end));
            }
        }
    }
}
