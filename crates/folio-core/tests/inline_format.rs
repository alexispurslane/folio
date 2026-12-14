use folio_core::{
    BlockData, DocPos, DocumentBuffer, InlineFormatKind, InlineKind, parse_inlines,
    project_block_data,
};

#[test]
fn underline_html_tags_parse_and_project_with_cursor_contextual_markers() {
    let text = "Read <u>this phrase</u> carefully, and ignore <u></u> or <U>caps</U>.";
    let spans = parse_inlines(text, 0);
    let underlines: Vec<&str> = spans
        .iter()
        .filter(|s| s.kind == InlineKind::Underline)
        .map(|s| &text[s.content_range.clone()])
        .collect();
    assert_eq!(underlines, vec!["this phrase", "caps"]);

    let block = BlockData::text(text);
    // Outside cursor: `<u>` and `</u>` markers are hidden and inner run has `is_underline()`.
    let proj_hidden = project_block_data(&block, None, |_| None);
    assert_eq!(
        proj_hidden.display_text,
        "Read this phrase carefully, and ignore <u></u> or caps."
    );
    assert!(
        proj_hidden
            .runs
            .iter()
            .any(|r| r.style.is_underline() && &proj_hidden.display_text[r.display_range.clone()] == "this phrase")
    );
    assert!(
        proj_hidden
            .runs
            .iter()
            .any(|r| r.style.is_underline() && &proj_hidden.display_text[r.display_range.clone()] == "caps")
    );

    // Cursor inside `<u>this phrase</u>`: reveals `<u>` and `</u>` as syntax markers.
    let proj_revealed = project_block_data(&block, Some(8), |_| None);
    assert!(proj_revealed.display_text.contains("<u>this phrase</u>"));
    assert!(
        proj_revealed
            .runs
            .iter()
            .any(|r| r.style.is_syntax_marker() && &proj_revealed.display_text[r.display_range.clone()] == "<u>")
    );
}

#[test]
fn toggle_inline_format_wraps_unwraps_chains_and_keeps_inner_selection() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("Hello bright world")]);
    let sel0 = DocPos::new(0, 6)..DocPos::new(0, 12); // "bright"
    assert_eq!(doc.extract_range_text(sel0.clone()), "bright");

    // 1. Toggle Bold on -> wraps in `**bright**` and keeps "bright" selected.
    let (_, sel1) = doc.toggle_inline_format(sel0.clone(), InlineFormatKind::Bold, sel0.end);
    assert_eq!(doc.block(0).data, BlockData::text("Hello **bright** world"));
    assert_eq!(doc.extract_range_text(sel1.clone()), "bright");
    let active1 = doc.active_inline_formats(sel1.clone());
    assert!(active1.is_bold());
    assert!(!active1.is_italic());

    // 2. Chain Italic on -> wraps to `***bright***`, both Bold and Italic report active.
    let (_, sel2) = doc.toggle_inline_format(sel1.clone(), InlineFormatKind::Italic, sel1.end);
    assert_eq!(doc.block(0).data, BlockData::text("Hello ***bright*** world"));
    assert_eq!(doc.extract_range_text(sel2.clone()), "bright");
    let active2 = doc.active_inline_formats(sel2.clone());
    assert!(active2.is_bold());
    assert!(active2.is_italic());

    // 3. Toggle Bold off while Italic stays active -> `*bright*`.
    let (_, sel3) = doc.toggle_inline_format(sel2.clone(), InlineFormatKind::Bold, sel2.end);
    assert_eq!(doc.block(0).data, BlockData::text("Hello *bright* world"));
    assert_eq!(doc.extract_range_text(sel3.clone()), "bright");
    let active3 = doc.active_inline_formats(sel3.clone());
    assert!(!active3.is_bold());
    assert!(active3.is_italic());
}

#[test]
fn toggle_inline_format_unwraps_nested_and_verbatim_marker_selections() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("Hello *bright* world")]);
    let sel3 = DocPos::new(0, 7)..DocPos::new(0, 13);

    // 4. Chain Underline + Strikethrough, verify all three active, then unwrap each cleanly.
    let (_, sel4) = doc.toggle_inline_format(sel3.clone(), InlineFormatKind::Underline, sel3.end);
    let (_, sel5) =
        doc.toggle_inline_format(sel4.clone(), InlineFormatKind::Strikethrough, sel4.end);
    assert_eq!(doc.extract_range_text(sel5.clone()), "bright");
    let active5 = doc.active_inline_formats(sel5.clone());
    assert!(active5.is_italic());
    assert!(active5.is_underline());
    assert!(active5.is_strikethrough());
    assert!(!active5.is_bold());

    // Unwrap outer Italic even while Underline and Strikethrough wrap inner text!
    let (_, sel6) = doc.toggle_inline_format(sel5.clone(), InlineFormatKind::Italic, sel5.end);
    assert_eq!(doc.extract_range_text(sel6.clone()), "bright");
    let active6 = doc.active_inline_formats(sel6.clone());
    assert!(!active6.is_italic());
    assert!(active6.is_underline());
    assert!(active6.is_strikethrough());

    let (_, sel7) = doc.toggle_inline_format(sel6.clone(), InlineFormatKind::Underline, sel6.end);
    let (_, sel8) =
        doc.toggle_inline_format(sel7.clone(), InlineFormatKind::Strikethrough, sel7.end);
    assert_eq!(doc.block(0).data, BlockData::text("Hello bright world"));
    assert_eq!(doc.extract_range_text(sel8), "bright");

    // 5. Selecting the raw `**bright**` delimiters verbatim also cleanly unwraps.
    let mut raw_doc = DocumentBuffer::from_blocks(vec![BlockData::text("Hello **bright** world")]);
    let raw_sel = DocPos::new(0, 6)..DocPos::new(0, 16);
    assert!(raw_doc.active_inline_formats(raw_sel.clone()).is_bold());
    let (_, unwrapped) =
        raw_doc.toggle_inline_format(raw_sel.clone(), InlineFormatKind::Bold, raw_sel.end);
    assert_eq!(raw_doc.block(0).data, BlockData::text("Hello bright world"));
    assert_eq!(raw_doc.extract_range_text(unwrapped), "bright");
}

#[test]
fn apply_inline_link_wraps_updates_and_removes_links_preserving_selection_and_undo() {
    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text("Visit Folio docs today")]);
    let sel0 = DocPos::new(0, 6)..DocPos::new(0, 16); // "Folio docs"
    assert_eq!(doc.active_inline_formats(sel0.clone()).link_url, None);

    // 1. Apply link wraps selection and keeps label selected.
    let (_, sel1) = doc.apply_inline_link(sel0.clone(), "https://folio.dev", sel0.end);
    assert_eq!(
        doc.block(0).data,
        BlockData::text("Visit [Folio docs](https://folio.dev) today")
    );
    assert_eq!(doc.extract_range_text(sel1.clone()), "Folio docs");
    assert_eq!(
        doc.active_inline_formats(sel1.clone()).link_url.as_deref(),
        Some("https://folio.dev")
    );

    // 2. Updating URL replaces destination without double-wrapping brackets.
    let (_, sel2) = doc.apply_inline_link(sel1.clone(), "https://example.org/guide", sel1.end);
    assert_eq!(
        doc.block(0).data,
        BlockData::text("Visit [Folio docs](https://example.org/guide) today")
    );
    assert_eq!(doc.extract_range_text(sel2.clone()), "Folio docs");
    assert_eq!(
        doc.active_inline_formats(sel2.clone()).link_url.as_deref(),
        Some("https://example.org/guide")
    );

    // 3. Clearing URL unwraps link back to plain text while keeping selection.
    let (_, sel3) = doc.apply_inline_link(sel2.clone(), "   ", sel2.end);
    assert_eq!(doc.block(0).data, BlockData::text("Visit Folio docs today"));
    assert_eq!(doc.extract_range_text(sel3), "Folio docs");

    // 4. Undo restores the previous link in one step.
    let _ = doc.undo();
    assert_eq!(
        doc.block(0).data,
        BlockData::text("Visit [Folio docs](https://example.org/guide) today")
    );
}

#[test]
fn inline_format_handles_verbatim_markers_empty_delimiters_and_invalid_ranges() {
    // Plain text has all four format flags false.
    let plain = DocumentBuffer::from_blocks(vec![BlockData::text("Hello bright world")]);
    let p_active = plain.active_inline_formats(DocPos::new(0, 6)..DocPos::new(0, 12));
    assert!(!p_active.is_bold());
    assert!(!p_active.is_italic());
    assert!(!p_active.is_underline());
    assert!(!p_active.is_strikethrough());

    // Verbatim selection of each wrapper kind unwraps cleanly back to inner text.
    for (raw, kind) in [
        ("Hello <u>bright</u> world", InlineFormatKind::Underline),
        ("Hello ~~bright~~ world", InlineFormatKind::Strikethrough),
        ("Hello *bright* world", InlineFormatKind::Italic),
    ] {
        let mut d = DocumentBuffer::from_blocks(vec![BlockData::text(raw)]);
        let end = raw.len() - " world".len();
        let sel = DocPos::new(0, 6)..DocPos::new(0, end);
        assert!(d.active_inline_formats(sel.clone()).has(kind), "raw={raw}");
        let (_, unwrapped) = d.toggle_inline_format(sel.clone(), kind, sel.end);
        assert_eq!(d.block(0).data, BlockData::text("Hello bright world"));
        assert_eq!(d.extract_range_text(unwrapped), "bright");
    }

    // Verbatim link selection detects URL and removes link cleanly.
    let mut link_doc =
        DocumentBuffer::from_blocks(vec![BlockData::text("Go [Folio](https://folio.dev) now")]);
    let link_sel = DocPos::new(0, 3)..DocPos::new(0, "Go [Folio](https://folio.dev)".len());
    assert_eq!(
        link_doc.active_inline_formats(link_sel.clone()).link_url.as_deref(),
        Some("https://folio.dev")
    );
    let (_, after_unlink) = link_doc.apply_inline_link(link_sel.clone(), "", link_sel.end);
    assert_eq!(link_doc.block(0).data, BlockData::text("Go Folio now"));
    assert_eq!(link_doc.extract_range_text(after_unlink), "Folio");

    // Empty or malformed wrappers are not misclassified as active formats.
    for raw in [
        "<u></u>",
        "~~~~",
        "****",
        "**",
        "[](https://folio.dev)",
        "[x](bad)url)",
        "<u>open",
        "~~open",
    ] {
        let d = DocumentBuffer::from_blocks(vec![BlockData::text(raw)]);
        let active = d.active_inline_formats(DocPos::ZERO..DocPos::new(0, raw.len()));
        assert_eq!(active.flags, 0, "malformed {raw:?} should have no active flags");
        assert_eq!(active.link_url, None, "malformed {raw:?} should have no link");
    }

    // Unpaired outward markers around a selection do not report active.
    for (raw, start, end) in [
        ("<u>word", 3, 7),
        ("word</u>", 0, 4),
        ("~~word", 2, 6),
        ("word~~", 0, 4),
    ] {
        let d = DocumentBuffer::from_blocks(vec![BlockData::text(raw)]);
        let active = d.active_inline_formats(DocPos::new(0, start)..DocPos::new(0, end));
        assert_eq!(active.flags, 0, "unpaired {raw:?} should not activate");
    }

    // Invalid ranges (empty, cross-block, non-prose code) and blank link on plain text are no-ops.
    let mut multi = DocumentBuffer::from_blocks(vec![
        BlockData::text("First"),
        BlockData::text("Second"),
        BlockData::code("rs", "let x = 1;"),
    ]);
    let v0 = multi.version();
    let _ = multi.toggle_inline_format(DocPos::new(0, 2)..DocPos::new(0, 2), InlineFormatKind::Bold, DocPos::new(0, 2));
    let _ = multi.toggle_inline_format(DocPos::new(0, 1)..DocPos::new(1, 2), InlineFormatKind::Bold, DocPos::new(1, 2));
    let _ = multi.toggle_inline_format(DocPos::new(2, 0)..DocPos::new(2, 3), InlineFormatKind::Bold, DocPos::new(2, 3));
    let _ = multi.apply_inline_link(DocPos::new(0, 0)..DocPos::new(0, 5), "   ", DocPos::new(0, 5));
    assert_eq!(multi.version(), v0);
}

#[test]
fn regression_selecting_single_or_double_asterisk_never_panics_on_inline_format_or_link() {
    for (text, start, end) in [
        ("a * b", 2, 3),
        ("*", 0, 1),
        ("**", 0, 2),
        ("***", 0, 3),
        ("****", 0, 4),
    ] {
        for kind in [
            InlineFormatKind::Bold,
            InlineFormatKind::Italic,
            InlineFormatKind::Underline,
            InlineFormatKind::Strikethrough,
        ] {
            let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(text)]);
            let sel = DocPos::new(0, start)..DocPos::new(0, end);
            let active = doc.active_inline_formats(sel.clone());
            assert!(
                !active.is_italic(),
                "delimiter-only {text:?}[{start}..{end}] must not report italic active"
            );
            let (_, next_sel) = doc.toggle_inline_format(sel.clone(), kind, sel.end);
            assert!(next_sel.start <= next_sel.end);
            doc.check_invariants();
        }
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(text)]);
        let sel = DocPos::new(0, start)..DocPos::new(0, end);
        let (_, next_sel) = doc.apply_inline_link(sel.clone(), "https://example.com", sel.end);
        assert!(next_sel.start <= next_sel.end);
        doc.check_invariants();
    }
}

proptest::proptest! {
    #[test]
    fn pbt_inline_format_and_link_never_panic_on_arbitrary_markdown_slices(
        text in "[*~\\[\\]()<>/uUa-c ]{1,24}",
        raw_a in 0usize..25,
        raw_b in 0usize..25,
        kind_idx in 0usize..5,
    ) {
        let len = text.len();
        let a = raw_a.min(len);
        let b = raw_b.min(len);
        let (start, end) = if a <= b { (a, b) } else { (b, a) };
        let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(&text)]);
        let sel = DocPos::new(0, start)..DocPos::new(0, end);
        let _ = doc.active_inline_formats(sel.clone());
        let (_, next_sel) = match kind_idx {
            0 => doc.toggle_inline_format(sel.clone(), InlineFormatKind::Bold, sel.end),
            1 => doc.toggle_inline_format(sel.clone(), InlineFormatKind::Italic, sel.end),
            2 => doc.toggle_inline_format(sel.clone(), InlineFormatKind::Underline, sel.end),
            3 => doc.toggle_inline_format(sel.clone(), InlineFormatKind::Strikethrough, sel.end),
            _ => doc.apply_inline_link(sel.clone(), "https://example.com", sel.end),
        };
        proptest::prop_assert!(next_sel.start <= next_sel.end);
        doc.check_invariants();
    }
}
