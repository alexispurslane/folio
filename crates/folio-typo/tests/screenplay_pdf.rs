use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, DocumentBuffer,
    ScriptElementKind, TitlePageMeta,
};
use folio_typo::{PaperSize, ScreenplayPdfOptions, export_screenplay_pdf};
use std::time::Instant;

/// Minimal structural PDF 1.4 verifier that validates header, `xref` byte offsets,
/// `/Catalog`, `/Pages`, `/Font` resources, `trailer`, `startxref`, `%%EOF`, and extracts
/// every page's content stream text.
struct ParsedPdf {
    page_streams: Vec<String>,
    media_boxes: Vec<String>,
    raw: String,
}

fn verify_and_parse_pdf(bytes: &[u8]) -> ParsedPdf {
    assert!(
        bytes.starts_with(b"%PDF-1.4\n"),
        "PDF must start with %PDF-1.4 header"
    );
    let raw = String::from_utf8_lossy(bytes).into_owned();
    assert!(
        raw.trim_end().ends_with("%%EOF"),
        "PDF must end with %%EOF"
    );

    // Parse startxref offset and verify xref table at exact byte offset.
    let startxref_pos = raw.rfind("startxref\n").expect("missing startxref");
    let after_startxref = &raw[startxref_pos + "startxref\n".len()..];
    let xref_offset: usize = after_startxref
        .lines()
        .next()
        .expect("missing startxref number")
        .trim()
        .parse()
        .expect("invalid startxref offset");
    assert!(
        bytes.get(xref_offset..xref_offset + 4) == Some(b"xref"),
        "startxref offset {xref_offset} must point directly to 'xref'"
    );

    let xref_tail = std::str::from_utf8(&bytes[xref_offset..]).expect("xref table must be UTF-8");
    let mut lines = xref_tail.lines();
    assert_eq!(lines.next(), Some("xref"));
    let header_line = lines.next().expect("missing xref subsection header");
    let mut parts = header_line.split_whitespace();
    let first_obj: usize = parts.next().unwrap().parse().unwrap();
    let obj_count: usize = parts.next().unwrap().parse().unwrap();
    assert_eq!(first_obj, 0);
    assert!(obj_count >= 7, "expected catalog, pages, 4 fonts, and >= 1 page");

    let mut offsets = Vec::with_capacity(obj_count);
    for idx in 0..obj_count {
        let entry = lines.next().expect("missing xref entry");
        let off: usize = entry[..10].parse().expect("invalid xref byte offset");
        let status = &entry[17..18];
        if idx == 0 {
            assert_eq!(status, "f");
        } else {
            assert_eq!(status, "n");
            let expected_head = format!("{idx} 0 obj");
            assert!(
                bytes.get(off..off + expected_head.len()) == Some(expected_head.as_bytes()),
                "xref offset {off} for object {idx} did not match '{expected_head}'"
            );
        }
        offsets.push(off);
    }

    assert!(raw.contains("/Type /Catalog"));
    assert!(raw.contains("/Type /Pages"));
    assert!(raw.contains("/BaseFont /Courier\n") || raw.contains("/BaseFont /Courier "));
    assert!(raw.contains("/BaseFont /Courier-Bold"));
    assert!(raw.contains("/BaseFont /Courier-Oblique"));
    assert!(raw.contains("/BaseFont /Courier-BoldOblique"));
    assert!(raw.contains("trailer"));

    // Extract page streams and MediaBoxes in object order.
    let mut page_streams = Vec::new();
    let mut media_boxes = Vec::new();
    for (idx, &off) in offsets.iter().enumerate().skip(1) {
        let end = offsets
            .get(idx + 1)
            .copied()
            .unwrap_or(xref_offset)
            .min(bytes.len());
        let obj_str = String::from_utf8_lossy(&bytes[off..end]);
        if obj_str.contains("/Type /Page\n") || obj_str.contains("/Type /Page ") {
            if let Some(mb_start) = obj_str.find("/MediaBox [")
                && let Some(mb_end) = obj_str[mb_start..].find(']')
            {
                media_boxes.push(obj_str[mb_start..mb_start + mb_end + 1].to_owned());
            }
        } else if let Some(s_pos) = obj_str.find("stream\n")
            && let Some(e_pos) = obj_str[s_pos + 7..].find("\nendstream")
        {
            page_streams.push(obj_str[s_pos + 7..s_pos + 7 + e_pos].to_owned());
        }
    }

    ParsedPdf {
        page_streams,
        media_boxes,
        raw,
    }
}

/// Extracts `(x, y, text)` entries from `1 0 0 1 <x> <y> Tm ... (<text>) Tj` sequences.
fn extract_positioned_text(stream: &str) -> Vec<(f32, f32, String)> {
    let mut out = Vec::new();
    let mut cur_x = 0.0_f32;
    let mut cur_y = 0.0_f32;
    for line in stream.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("1 0 0 1 ")
            && let Some(coords) = rest.strip_suffix(" Tm")
        {
            let mut it = coords.split_whitespace();
            if let (Some(xs), Some(ys)) = (it.next(), it.next()) {
                cur_x = xs.parse().unwrap_or(0.0);
                cur_y = ys.parse().unwrap_or(0.0);
            }
        }
        if let Some(open) = t.find('(')
            && let Some(close) = t.rfind(") Tj")
            && open < close
        {
            let unescaped = t[open + 1..close]
                .replace("\\(", "(")
                .replace("\\)", ")")
                .replace("\\\\", "\\");
            out.push((cur_x, cur_y, unescaped));
        }
    }
    out
}

fn page_joined_text(stream: &str) -> String {
    extract_positioned_text(stream)
        .into_iter()
        .map(|(_, _, s)| s)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn pdf_1_4_structure_xref_offsets_and_paper_sizes() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Action, "Beakers bubble gently."),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
    ]);

    let us = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_eq!(us.page_count, 1);
    assert!(!us.has_title_page);
    let parsed_us = verify_and_parse_pdf(&us.bytes);
    assert_eq!(parsed_us.page_streams.len(), 1);
    assert_eq!(parsed_us.media_boxes, vec!["/MediaBox [0 0 612 792]"]);

    let a4 = export_screenplay_pdf(
        &doc,
        &ScreenplayPdfOptions {
            paper: PaperSize::A4,
            ..ScreenplayPdfOptions::default()
        },
    );
    assert_eq!(a4.page_count, 1);
    let parsed_a4 = verify_and_parse_pdf(&a4.bytes);
    assert_eq!(parsed_a4.media_boxes, vec!["/MediaBox [0 0 595.28 841.89]"]);
}

#[test]
fn title_page_and_page_numbering_start_at_page_2() {
    let mut blocks = vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. ARCHIVE - NIGHT",
    )];
    // Enough action paragraphs to produce 3 script body pages.
    for i in 0..45 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!(
                "Paragraph {i}: Rain streaks down the tall arched windows while dust drifts across the reading tables in slow amber shafts of light."
            ),
        ));
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    doc.set_title_page(Some(TitlePageMeta {
        title: Some("The Glass Meridian".into()),
        subtitle: Some("A Feature Screenplay".into()),
        credit: Some("Written by".into()),
        author: Some("Alexis Example".into()),
        draft: Some("First Draft".into()),
        date: Some("December 2026".into()),
        contact: Some("agency@example.com".into()),
    }));

    let with_tp = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert!(with_tp.has_title_page);
    assert!(with_tp.page_count >= 4, "got {} pages", with_tp.page_count);
    let parsed = verify_and_parse_pdf(&with_tp.bytes);
    assert_eq!(parsed.page_streams.len(), with_tp.page_count);

    // Page 0: Title page has metadata and NO page numbers.
    let tp_text = page_joined_text(&parsed.page_streams[0]);
    assert!(tp_text.contains("THE GLASS MERIDIAN"));
    assert!(tp_text.contains("Written by"));
    assert!(tp_text.contains("Alexis Example"));
    assert!(tp_text.contains("agency@example.com"));
    assert!(tp_text.contains("First Draft"));
    assert!(!tp_text.lines().any(|l| l.trim() == "1." || l.trim() == "2."));

    // Body Page 1 (index 1): never numbered.
    let body1_items = extract_positioned_text(&parsed.page_streams[1]);
    assert!(
        !body1_items
            .iter()
            .any(|(_, y, t)| *y > 730.0 && (t.trim() == "1." || t.trim() == "2.")),
        "body page 1 must not carry a page number"
    );

    // Body Page 2 (index 2): numbered "2." in top-right header.
    let body2_items = extract_positioned_text(&parsed.page_streams[2]);
    assert!(
        body2_items
            .iter()
            .any(|(x, y, t)| *y > 730.0 && *x > 480.0 && t.trim() == "2."),
        "body page 2 must display '2.' in top-right"
    );

    // Body Page 3 (index 3): numbered "3." in top-right header.
    let body3_items = extract_positioned_text(&parsed.page_streams[3]);
    assert!(
        body3_items
            .iter()
            .any(|(x, y, t)| *y > 730.0 && *x > 480.0 && t.trim() == "3."),
        "body page 3 must display '3.' in top-right"
    );

    // Disabling title page drops exactly 1 page and keeps body numbering identical.
    let no_tp = export_screenplay_pdf(
        &doc,
        &ScreenplayPdfOptions {
            include_title_page: false,
            ..ScreenplayPdfOptions::default()
        },
    );
    assert!(!no_tp.has_title_page);
    assert_eq!(no_tp.page_count, with_tp.page_count - 1);
}

#[test]
fn keep_with_next_prevents_orphaned_scene_heading_and_character() {
    // 26 single-line Action blocks occupy 1 + 25*2 = 51 lines on page 1 (rows 0..51).
    // Next SceneHeading needs 2 blank + 1 heading + 1 blank + 2 action = 6 lines -> must push to page 2!
    let mut blocks = Vec::new();
    for i in 0..26 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Beat {i} happens briskly."),
        ));
    }
    blocks.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "EXT. HARBOR - DAWN",
    ));
    blocks.push(BlockData::script(
        ScriptElementKind::Action,
        "Fog rolls over the wooden pier as the ferry horn echoes across the bay.",
    ));

    let doc = DocumentBuffer::from_blocks(blocks);
    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_eq!(out.page_count, 2);
    let parsed = verify_and_parse_pdf(&out.bytes);
    assert!(!page_joined_text(&parsed.page_streams[0]).contains("EXT. HARBOR - DAWN"));
    assert!(page_joined_text(&parsed.page_streams[1]).contains("EXT. HARBOR - DAWN"));
    assert!(page_joined_text(&parsed.page_streams[1]).contains("Fog rolls over"));

    // Now test Character keep-with-next at bottom of page 1 (26 beats = 51 rows, 4 rows left:
    // 1 gap + 1 char + 1 paren + 2 dialogue = 5 > 4 -> entire cue moves to page 2).
    let mut char_blocks = Vec::new();
    for i in 0..26 {
        char_blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Beat {i} happens briskly."),
        ));
    }
    char_blocks.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    char_blocks.push(BlockData::script(
        ScriptElementKind::Parenthetical,
        "(softly)",
    ));
    char_blocks.push(BlockData::script(
        ScriptElementKind::Dialogue,
        "We leave before the tide turns and closes the channel.",
    ));

    let doc2 = DocumentBuffer::from_blocks(char_blocks);
    let out2 = export_screenplay_pdf(&doc2, &ScreenplayPdfOptions::default());
    assert_eq!(out2.page_count, 2);
    let parsed2 = verify_and_parse_pdf(&out2.bytes);
    assert!(!page_joined_text(&parsed2.page_streams[0]).contains("MARA"));
    let p2 = page_joined_text(&parsed2.page_streams[1]);
    assert!(p2.contains("MARA"));
    assert!(p2.contains("(softly)"));
}

#[test]
fn long_dialogue_splits_with_more_and_contd_across_page_break() {
    // Fill ~44 rows on page 1 (22 single-line beats = 1 + 21*2 = 43 rows), leaving 12 rows.
    let mut blocks = Vec::new();
    for i in 0..22 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Action line {i}."),
        ));
    }
    blocks.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    blocks.push(BlockData::script(
        ScriptElementKind::Dialogue,
        "First sentence of a very long monologue that definitely wraps past thirty-five characters per line. \
         Second sentence keeps explaining the mechanism in careful detail across several more lines. \
         Third sentence describes the northern lighthouse and the missing shipping manifest from last winter. \
         Fourth sentence warns Elias that the harbor master already checked every crate on the dock. \
         Fifth sentence concludes the speech cleanly on the following page.",
    ));

    let doc = DocumentBuffer::from_blocks(blocks);
    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_eq!(out.page_count, 2);
    let parsed = verify_and_parse_pdf(&out.bytes);
    let p1 = page_joined_text(&parsed.page_streams[0]);
    let p2 = page_joined_text(&parsed.page_streams[1]);
    assert!(p1.contains("MARA"), "page 1 must contain initial cue");
    assert!(p1.contains("(MORE)"), "page 1 must end split dialogue with (MORE)");
    assert!(
        p2.contains("MARA (CONT'D)"),
        "page 2 must resume with MARA (CONT'D), got:\n{p2}"
    );
}

#[test]
fn same_speaker_auto_contd_after_action_resets_at_scene_heading() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDY - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Check the lock."),
        BlockData::script(ScriptElementKind::Action, "Mara checks the window latch."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "It is broken."),
        BlockData::script(ScriptElementKind::Action, "She steps back."),
        BlockData::script(ScriptElementKind::Character, "MARA (CONT'D)"),
        BlockData::script(ScriptElementKind::Dialogue, "Already marked."),
        BlockData::script(ScriptElementKind::SceneHeading, "EXT. STREET - NIGHT"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "New scene, no contd."),
    ]);

    let out_on = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    let parsed_on = verify_and_parse_pdf(&out_on.bytes);
    let text_on = page_joined_text(&parsed_on.page_streams[0]);
    let contd_count = text_on.matches("MARA (CONT'D)").count();
    assert_eq!(
        contd_count, 2,
        "expected exactly 2 MARA (CONT'D) cues (auto + existing, not after SceneHeading), got:\n{text_on}"
    );
    assert!(
        !text_on.contains("(CONT'D) (CONT'D)"),
        "must never duplicate (CONT'D)"
    );

    let out_off = export_screenplay_pdf(
        &doc,
        &ScreenplayPdfOptions {
            auto_contd: false,
            ..ScreenplayPdfOptions::default()
        },
    );
    let parsed_off = verify_and_parse_pdf(&out_off.bytes);
    let text_off = page_joined_text(&parsed_off.page_streams[0]);
    assert_eq!(text_off.matches("MARA (CONT'D)").count(), 1);
}

#[test]
fn dual_dialogue_renders_side_by_side_columns() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. BRIDGE - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Port thrusters now!"),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Starboard thrusters now!"),
    ]);

    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_eq!(out.page_count, 1);
    let parsed = verify_and_parse_pdf(&out.bytes);
    let items = extract_positioned_text(&parsed.page_streams[0]);

    let (lx, ly, _) = items
        .iter()
        .find(|(_, _, t)| t.contains("Port thrusters"))
        .expect("missing left dual dialogue");
    let (rx, ry, _) = items
        .iter()
        .find(|(_, _, t)| t.contains("Starboard thrusters"))
        .expect("missing right dual dialogue");

    assert!((lx - 108.0).abs() < 1.0, "left_x={lx} expected ~108.0");
    assert!((rx - 331.2).abs() < 1.0, "right_x={rx} expected ~331.2");
    assert!((ly - ry).abs() < 0.5, "dual lines must share Y baseline: ly={ly} ry={ry}");

    // Dual dialogue placed at bottom of page 1 (rows 0..53 filled) must move as one unit to page 2.
    let mut padded = Vec::new();
    for i in 0..27 {
        padded.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Beat {i}."),
        ));
    }
    padded.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    padded.push(BlockData::script(
        ScriptElementKind::Dialogue,
        "Move together onto page two!",
    ));
    padded.push(BlockData::script_dual_character("ELIAS"));
    padded.push(BlockData::script(
        ScriptElementKind::Dialogue,
        "Never split the columns!",
    ));
    let padded_doc = DocumentBuffer::from_blocks(padded);
    let padded_out = export_screenplay_pdf(&padded_doc, &ScreenplayPdfOptions::default());
    assert_eq!(padded_out.page_count, 2);
    let parsed_pad = verify_and_parse_pdf(&padded_out.bytes);
    assert!(!page_joined_text(&parsed_pad.page_streams[0]).contains("MARA"));
    let p2_text = page_joined_text(&parsed_pad.page_streams[1]);
    assert!(p2_text.contains("MARA"));
    assert!(p2_text.contains("ELIAS"));
}

#[test]
fn all_omitted_document_still_emits_one_valid_pdf_page() {
    let mut ann = BlockAnnotations::default();
    ann.set_flag(BlockFlags::OMITTED);
    let doc = DocumentBuffer::from_annotated_blocks(vec![AnnotatedBlock {
        data: BlockData::script(ScriptElementKind::Action, "HIDDEN ONLY BLOCK"),
        annotations: ann,
    }]);
    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_eq!(out.page_count, 1);
    assert!(!out.has_title_page);
    let parsed = verify_and_parse_pdf(&out.bytes);
    assert!(!parsed.raw.contains("HIDDEN ONLY BLOCK"));
}

#[test]
fn omitted_blocks_and_annotations_are_stripped_and_inline_styles_rendered() {
    let ann_action = BlockAnnotations::from_parts(
        BlockFlags::EMPTY,
        vec![
            BlockComment::new(BlockFlags::TODO, "SECRET TODO NOTE"),
            BlockComment::new(BlockFlags::CRITIQUE, "SECRET CRITIQUE"),
            BlockComment::new(BlockFlags::SYNOPSIS, "SECRET SYNOPSIS"),
            BlockComment::new(BlockFlags::ALT, "SECRET ALT LINE"),
        ],
    );

    let mut ann_omitted = BlockAnnotations::default();
    ann_omitted.set_flag(BlockFlags::OMITTED);

    let doc = DocumentBuffer::from_annotated_blocks(vec![
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "INT. VAULT - NIGHT",
        )),
        AnnotatedBlock {
            data: BlockData::script(
                ScriptElementKind::Action,
                "A **bold** sign, an *italic* whisper, an _underlined_ clue, and ***both***.",
            ),
            annotations: ann_action,
        },
        AnnotatedBlock {
            data: BlockData::script(
                ScriptElementKind::Action,
                "THIS OMITTED SCENE MUST NEVER APPEAR IN PDF.",
            ),
            annotations: ann_omitted,
        },
    ]);

    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    let parsed = verify_and_parse_pdf(&out.bytes);
    let stream = &parsed.page_streams[0];
    let text = page_joined_text(stream);

    assert!(!parsed.raw.contains("THIS OMITTED SCENE"));
    assert!(!parsed.raw.contains("SECRET TODO NOTE"));
    assert!(!parsed.raw.contains("SECRET CRITIQUE"));
    assert!(!parsed.raw.contains("SECRET SYNOPSIS"));
    assert!(!parsed.raw.contains("SECRET ALT LINE"));

    // Markdown delimiters stripped cleanly.
    assert!(!text.contains("**"));
    assert!(!text.contains('*'));
    assert!(!text.contains('_'));
    assert!(text.contains("bold"));
    assert!(text.contains("italic"));
    assert!(text.contains("underlined"));
    assert!(text.contains("both"));

    // Font switches for bold (/F2), oblique (/F3), bold-oblique (/F4), and underline stroke (`l S`).
    assert!(stream.contains("/F2 12 Tf"));
    assert!(stream.contains("/F3 12 Tf"));
    assert!(stream.contains("/F4 12 Tf"));
    assert!(stream.contains(" l S"));
}

#[test]
fn feature_script_120_pages_exports_under_500ms() {
    // Build a realistic ~120-page (~24,000-word) feature screenplay.
    let mut blocks = Vec::with_capacity(3_000);
    for scene in 0..102 {
        blocks.push(BlockData::script(
            ScriptElementKind::SceneHeading,
            format!("INT. STATION SECTOR {scene} - NIGHT"),
        ));
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            "Sodium lamps hum along the corridor as boots echo off wet concrete. \
             Mara checks the pressure gauge bolted beside the bulkhead door and wipes condensation from the glass.",
        ));
        for beat in 0..7 {
            let speaker = if beat % 2 == 0 { "MARA" } else { "ELIAS" };
            blocks.push(BlockData::script(ScriptElementKind::Character, speaker));
            if beat == 3 {
                blocks.push(BlockData::script(
                    ScriptElementKind::Parenthetical,
                    "(lowering voice)",
                ));
            }
            blocks.push(BlockData::script(
                ScriptElementKind::Dialogue,
                "Every valve along the eastern conduit dropped twenty percent in the last four minutes. \
                 If the bypass manifold fails before dawn, we lose the whole lower deck.",
            ));
        }
        // Add a Dual Dialogue beat every 5 scenes.
        if scene % 5 == 0 {
            blocks.push(BlockData::script(ScriptElementKind::Character, "MARA"));
            blocks.push(BlockData::script(
                ScriptElementKind::Dialogue,
                "Cut the main breaker right now!",
            ));
            blocks.push(BlockData::script_dual_character("ELIAS"));
            blocks.push(BlockData::script(
                ScriptElementKind::Dialogue,
                "Hold on, resetting the relay!",
            ));
        }
        blocks.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    }

    let mut doc = DocumentBuffer::from_blocks(blocks);
    doc.set_title_page(Some(TitlePageMeta {
        title: Some("CONDUIT".into()),
        credit: Some("Written by".into()),
        author: Some("Feature Benchmark".into()),
        ..TitlePageMeta::default()
    }));
    assert!(
        doc.total_words() >= 20_000,
        "expected ~24,000 words, got {}",
        doc.total_words()
    );

    let start = Instant::now();
    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    let elapsed = start.elapsed();
    eprintln!(
        "120-page screenplay PDF export: words={}, pages={}, bytes={}, elapsed={:.2} ms",
        doc.total_words(),
        out.page_count,
        out.bytes.len(),
        elapsed.as_secs_f64() * 1000.0
    );

    assert!(
        out.page_count >= 100 && out.page_count <= 160,
        "expected ~120 pages, got {}",
        out.page_count
    );
    assert!(
        elapsed.as_millis() < 500,
        "120-page screenplay PDF export took {} ms (budget < 500 ms)",
        elapsed.as_millis()
    );
    let _ = verify_and_parse_pdf(&out.bytes);
}
