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

    // Native .folio JSON round-trip preserves every CalloutKind.
    let json = doc.to_folio_json().expect("serialize .folio");
    let from_json = DocumentBuffer::from_folio_json(&json).expect("deserialize .folio");
    for i in 0..doc.block_count() {
        assert_eq!(from_json.block(i).data, doc.block(i).data);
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
fn todo_block_round_trips_markdown_enforces_single_line_and_supports_shortcuts() {
    let md = "<!-- TODO -->\n\n<!-- TODO: Expand the transition between scenes two and three -->\n\n> [!TODO] Verify archive citation dates\n\n<!-- todolist -->";
    let doc = DocumentBuffer::from_markdown(md);
    assert_eq!(doc.block_count(), 4);
    assert_eq!(doc.block(0).data, BlockData::todo(""));
    assert_eq!(
        doc.block(1).data,
        BlockData::todo("Expand the transition between scenes two and three")
    );
    assert_eq!(
        doc.block(2).data,
        BlockData::todo("Verify archive citation dates")
    );
    // Non-todo HTML comment must not be misparsed as a Todo block.
    assert_eq!(doc.block(3).data.block_type(), BlockType::Text);

    // Markdown round-trip preserves empty and single-line Todo blocks cleanly.
    let saved = doc.to_markdown();
    let reparsed = DocumentBuffer::from_markdown(&saved);
    assert_eq!(reparsed.block(0).data, BlockData::todo(""));
    assert_eq!(
        reparsed.block(1).data,
        BlockData::todo("Expand the transition between scenes two and three")
    );
    assert_eq!(
        reparsed.block(2).data,
        BlockData::todo("Verify archive citation dates")
    );

    // Native .folio JSON round-trip preserves BlockData::Todo.
    let json = doc.to_folio_json().expect("serialize todo json");
    let from_json = DocumentBuffer::from_folio_json(&json).expect("deserialize todo json");
    assert_eq!(from_json.block(0).data, doc.block(0).data);
    assert_eq!(from_json.block(1).data, doc.block(1).data);
}

#[test]
fn todo_block_enforces_single_line_and_supports_live_shortcuts() {
    // Single-line invariant: newlines inside Todo construction or paste flatten to spaces
    // and never split the Todo block into multiple blocks.
    let mut single = DocumentBuffer::from_blocks(vec![BlockData::todo("Line one\nLine two\r\nThree")]);
    assert_eq!(single.block(0).data, BlockData::todo("Line one Line two Three"));
    let _ = single.insert_text(DocPos::new(0, 8), "\nExtra\r\nLine");
    assert_eq!(single.block_count(), 1);
    assert_eq!(single.block(0).data.block_type(), BlockType::Todo);
    assert!(!single.block(0).data.editable_text().contains('\n'));
    assert!(!single.block(0).data.editable_text().contains('\r'));

    // Live typing shortcuts: `/todo `, `!todo `, `> [!todo] `, Quote `[!todo] `, and Enter shortcuts.
    for prefix in ["/todo ", "!todo ", "> [!todo] "] {
        let mut live = DocumentBuffer::from_markdown("");
        live.insert_text(DocPos::ZERO, prefix);
        let out = live
            .try_markdown_prefix_shortcut(DocPos::new(0, prefix.len()))
            .expect("todo prefix shortcut");
        assert_eq!(out.new_cursor, DocPos::ZERO);
        assert_eq!(live.block(0).data, BlockData::todo(""));
    }
    let mut from_quote = DocumentBuffer::from_blocks(vec![BlockData::quote("[!todo] ")]);
    assert!(from_quote.try_markdown_prefix_shortcut(DocPos::new(0, 8)).is_some());
    assert_eq!(from_quote.block(0).data, BlockData::todo(""));

    let mut from_enter = DocumentBuffer::from_blocks(vec![BlockData::text("/todo Fill in climax")]);
    let enter_out = from_enter.smart_enter(DocPos::new(0, 20), None);
    assert_eq!(from_enter.block(0).data, BlockData::todo("Fill in climax"));
    assert_eq!(enter_out.new_cursor, DocPos::new(0, "Fill in climax".len()));

    // Pressing Enter inside an existing Todo keeps the Todo intact and starts a Text block below.
    let mut stay = DocumentBuffer::from_blocks(vec![BlockData::todo("Draft epilogue")]);
    let after = stay.smart_enter(DocPos::new(0, 5), None);
    assert_eq!(stay.block_count(), 2);
    assert_eq!(stay.block(0).data, BlockData::todo("Draft epilogue"));
    assert_eq!(stay.block(1).data, BlockData::text(""));
    assert_eq!(after.new_cursor, DocPos::new(1, 0));

    // Pressing Backspace at offset 0 of a Todo downgrades it to Text preserving its note.
    let mut back = DocumentBuffer::from_blocks(vec![BlockData::todo("Keep this note")]);
    let _ = back.smart_backspace(DocPos::ZERO, None);
    assert_eq!(back.block(0).data, BlockData::text("Keep this note"));

    // Available in both insertable and convertible block-type registries.
    assert!(BlockType::insertable_all().contains(&BlockType::Todo));
    assert!(BlockType::convertible_all().contains(&BlockType::Todo));

    // Boundary checks: exact `/todo`, `!todo`, `<!-- TODO -->`, multi-byte UTF-8 comments, and
    // non-matching prefixes must behave cleanly without panics or false conversions.
    for (input, expected) in [
        ("/todo", Some("")),
        ("!todo", Some("")),
        ("<!-- TODO -->", Some("")),
        ("<!-- TODO space note -->", Some("space note")),
        ("/tod", None),
        ("/nope", None),
        ("/todonote", None),
        ("/éé", None),
        ("<!-- éé -->", None),
        ("<!-- hi -->", None),
    ] {
        let mut d = DocumentBuffer::from_blocks(vec![BlockData::text(input)]);
        let _ = d.smart_enter(DocPos::new(0, input.len()), None);
        match expected {
            Some(note) => assert_eq!(d.block(0).data, BlockData::todo(note), "input={input}"),
            None => assert_eq!(d.block(0).data.block_type(), BlockType::Text, "input={input}"),
        }
    }
}
