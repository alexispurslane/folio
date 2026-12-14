use flate2::read::ZlibDecoder;
use folio_core::{
    AnnotatedBlock, BlockAnnotations, BlockComment, BlockData, BlockFlags, DocIndexSubscriber,
    DocPos, DocumentBuffer, DocumentIndexHub, DocumentMetadata, EditOrigin, ScriptElementKind,
    SharedDocument,
};
use folio_typo::{
    FontLibrary, PaperSize, ScreenplayPageBreakMap, ScreenplayPaginationWorker,
    ScreenplayPdfOptions, compute_screenplay_page_breaks, export_screenplay_pdf,
    export_screenplay_pdf_with_fonts,
};
use std::io::Read as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Minimal structural PDF 1.4 verifier that validates header, `xref` byte offsets,
/// `/Catalog`, `/Pages`, `/Font` resources, `trailer`, `startxref`, `%%EOF`, and extracts
/// every page's content stream text plus any embedded `/FontFile2` streams.
struct ParsedPdf {
    page_streams: Vec<String>,
    media_boxes: Vec<String>,
    font_file2_streams: Vec<(usize, Vec<u8>)>,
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
    assert!(obj_count >= 5, "expected catalog, pages, >=1 font, and >=1 page");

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
    assert!(raw.contains("/Type /Font"));
    assert!(raw.contains("trailer"));

    // Extract page content streams (via /Contents N 0 R), MediaBoxes, and FontFile2 streams.
    let mut content_ids = Vec::new();
    let mut media_boxes = Vec::new();
    let mut font_file2_streams = Vec::new();
    for (idx, &off) in offsets.iter().enumerate().skip(1) {
        let end = offsets
            .get(idx + 1)
            .copied()
            .unwrap_or(xref_offset)
            .min(bytes.len());
        let obj_bytes = &bytes[off..end];
        let obj_str = String::from_utf8_lossy(obj_bytes);
        if obj_str.contains("/Type /Page\n") || obj_str.contains("/Type /Page ") {
            if let Some(mb_start) = obj_str.find("/MediaBox [")
                && let Some(mb_end) = obj_str[mb_start..].find(']')
            {
                media_boxes.push(obj_str[mb_start..mb_start + mb_end + 1].to_owned());
            }
            if let Some(c_pos) = obj_str.find("/Contents ") {
                let id: usize = obj_str[c_pos + "/Contents ".len()..]
                    .split_whitespace()
                    .next()
                    .expect("missing /Contents object id")
                    .parse()
                    .expect("invalid /Contents object id");
                content_ids.push(id);
            }
        } else if obj_str.contains("/Length1 ") {
            let l1_pos = obj_str.find("/Length1 ").unwrap();
            let length1: usize = obj_str[l1_pos + "/Length1 ".len()..]
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let l_pos = obj_str.find("/Length ").unwrap();
            let comp_len: usize = obj_str[l_pos + "/Length ".len()..]
                .split_whitespace()
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let marker = b"stream\n";
            let s_pos = obj_bytes
                .windows(marker.len())
                .position(|w| w == marker)
                .expect("missing stream in FontFile2")
                + marker.len();
            let stream_slice = &obj_bytes[s_pos..s_pos + comp_len];
            assert_eq!(
                &obj_bytes[s_pos + comp_len..s_pos + comp_len + b"\nendstream".len()],
                b"\nendstream",
                "/Length in FontFile2 must match exact compressed byte count"
            );
            font_file2_streams.push((length1, stream_slice.to_vec()));
        }
    }

    let mut page_streams = Vec::with_capacity(content_ids.len());
    for cid in content_ids {
        let off = offsets[cid];
        let end = offsets
            .get(cid + 1)
            .copied()
            .unwrap_or(xref_offset)
            .min(bytes.len());
        let obj_str = String::from_utf8_lossy(&bytes[off..end]);
        let s_pos = obj_str.find("stream\n").expect("missing page stream");
        let e_pos = obj_str[s_pos + 7..]
            .find("\nendstream")
            .expect("missing endstream");
        page_streams.push(obj_str[s_pos + 7..s_pos + 7 + e_pos].to_owned());
    }

    ParsedPdf {
        page_streams,
        media_boxes,
        font_file2_streams,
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

fn extract_body_positioned_text(stream: &str) -> Vec<(f32, f32, String)> {
    extract_positioned_text(stream)
        .into_iter()
        .filter(|(_, y, _)| *y <= 730.0)
        .collect()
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
fn title_page_has_no_number_and_all_body_pages_render_n_dot() {
    let mut blocks = vec![
        BlockData::document_metadata(DocumentMetadata {
            title: "The Glass Meridian".into(),
            subtitle: "A Feature Screenplay".into(),
            credit: "Written by".into(),
            author: "Alexis Example".into(),
            draft: "First Draft".into(),
            date: "December 2026".into(),
            email: "agency@example.com".into(),
            ..DocumentMetadata::default()
        }),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - NIGHT"),
    ];
    // Enough action paragraphs to produce 3 script body pages.
    for i in 0..45 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!(
                "Paragraph {i}: Rain streaks down the tall arched windows while dust drifts across the reading tables in slow amber shafts of light."
            ),
        ));
    }
    let doc = DocumentBuffer::from_blocks(blocks);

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

    // Body Page 1 (index 1) never leaks DocumentMetadata as Action body text.
    let body1_text = page_joined_text(&parsed.page_streams[1]);
    assert!(
        !body1_text.contains("THE GLASS MERIDIAN") && !body1_text.contains("agency@example.com"),
        "DocumentMetadata must never leak into body page 1"
    );

    // Every body page 1..=N renders its top-right "N." header cleanly above body row 0 (y=720).
    let body_page_count = with_tp.page_count - 1;
    for body_num in 1..=body_page_count {
        let items = extract_positioned_text(&parsed.page_streams[body_num]);
        let expected_label = format!("{body_num}.");
        let header = items
            .iter()
            .find(|(x, y, t)| *y > 730.0 && *x > 480.0 && t.trim() == expected_label);
        let &(hx, hy, _) = header.unwrap_or_else(|| {
            panic!("body page {body_num} must display '{expected_label}' in top-right header")
        });
        assert!(
            (hy - 756.0).abs() < 0.2,
            "US Letter header y={hy}, expected 756.0 (0.5 in from top, 36 pt above row 0)"
        );
        let expected_x = 540.0 - (expected_label.len() as f32) * 7.2;
        assert!(
            (hx - expected_x).abs() < 0.2,
            "header x={hx}, expected {expected_x}"
        );
        // Header must sit strictly above every body text baseline (no overlap).
        for (_, by, _) in extract_body_positioned_text(&parsed.page_streams[body_num]) {
            assert!(
                hy - by >= 35.0,
                "header y={hy} overlaps or crowds body baseline y={by}"
            );
        }
    }

    // Disabling title page drops exactly 1 page and numbers body page 1 at stream index 0 as "1.".
    let no_tp = export_screenplay_pdf(
        &doc,
        &ScreenplayPdfOptions {
            include_title_page: false,
            ..ScreenplayPdfOptions::default()
        },
    );
    assert!(!no_tp.has_title_page);
    assert_eq!(no_tp.page_count, with_tp.page_count - 1);
    let parsed_no_tp = verify_and_parse_pdf(&no_tp.bytes);
    let first_body_items = extract_positioned_text(&parsed_no_tp.page_streams[0]);
    assert!(
        first_body_items
            .iter()
            .any(|(x, y, t)| *y > 730.0 && *x > 480.0 && t.trim() == "1."),
        "body page 1 without title page must still display '1.' in top-right"
    );

    // Single-page A4 screenplay renders "1." cleanly at A4 top-right header coordinates.
    let single_doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "A single short scene.",
    )]);
    let a4_out = export_screenplay_pdf(
        &single_doc,
        &ScreenplayPdfOptions {
            paper: PaperSize::A4,
            ..ScreenplayPdfOptions::default()
        },
    );
    let parsed_a4 = verify_and_parse_pdf(&a4_out.bytes);
    let a4_items = extract_positioned_text(&parsed_a4.page_streams[0]);
    assert!(
        a4_items
            .iter()
            .any(|(x, y, t)| (*y - (841.89 - 36.0)).abs() < 0.2 && *x > 480.0 && t.trim() == "1."),
        "single-page A4 screenplay must display '1.' at A4 top-right header"
    );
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

    blocks.insert(
        0,
        BlockData::document_metadata(DocumentMetadata {
            title: "CONDUIT".into(),
            credit: "Written by".into(),
            author: "Feature Benchmark".into(),
            ..DocumentMetadata::default()
        }),
    );
    let doc = DocumentBuffer::from_blocks(blocks);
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

fn fill_rows_with_beats(target_rows: usize) -> Vec<BlockData> {
    // Each 1-line Action adds 1 row if first, or 2 rows (1 blank + 1 line) thereafter:
    // n beats occupy 2*n - 1 rows (odd). To reach an even row count, make beat 0 a 2-line action.
    assert!(target_rows >= 1);
    let mut blocks = Vec::new();
    let (mut rows, start_i) = if target_rows.is_multiple_of(2) {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW",
        ));
        (2usize, 1usize)
    } else {
        blocks.push(BlockData::script(ScriptElementKind::Action, "Row zero."));
        (1usize, 1usize)
    };
    let mut i = start_i;
    while rows + 2 <= target_rows {
        blocks.push(BlockData::script(ScriptElementKind::Action, format!("Beat {i}.")));
        rows += 2;
        i += 1;
    }
    assert_eq!(rows, target_rows);
    blocks
}

#[test]
fn pdf_pagination_transition_heading_shot_and_prose_visibility_boundaries() {
    // 1. Prose blocks: non-empty text renders, whitespace-only text skipped.
    // Transition: exact right-aligned X, Y spacing (1 blank line after Action, no lead at row 0),
    // and row increment before following Action.
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Transition, "FADE IN:"),
        BlockData::text("   "),
        BlockData::text("Visible prose line."),
        BlockData::script(ScriptElementKind::Shot, "ANGLE ON KEY"),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ROOM - DAY"),
        BlockData::script(ScriptElementKind::Transition, "CUT TO:"),
        BlockData::script(ScriptElementKind::Action, "After cut."),
    ]);
    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_eq!(out.page_count, 1);
    let parsed = verify_and_parse_pdf(&out.bytes);
    let items = extract_body_positioned_text(&parsed.page_streams[0]);
    assert_eq!(items[0].2, "FADE IN:");
    assert!((items[0].0 - (540.0 - 8.0 * 7.2)).abs() < 0.2);
    assert!((items[0].1 - 720.0).abs() < 0.2);
    // Row 2: Visible prose line (whitespace-only skipped; 1 blank line after row 0 -> row 2 -> y = 696.0)
    assert_eq!(items[1].2, "Visible prose line.");
    assert!((items[1].1 - 696.0).abs() < 0.2);
    // Row 4: Shot (lead = 1 -> row 4 -> y = 672.0)
    assert_eq!(items[2].2, "ANGLE ON KEY");
    assert!((items[2].1 - 672.0).abs() < 0.2);
    // Row 7: SceneHeading (lead = 2 -> row 7 -> y = 636.0)
    assert_eq!(items[3].2, "INT. ROOM - DAY");
    assert!((items[3].1 - 636.0).abs() < 0.2);
    // Row 9: CUT TO: (lead = 1 -> row 9 -> y = 612.0, x = 540.0 - 7*7.2 = 489.6)
    assert_eq!(items[4].2, "CUT TO:");
    assert!((items[4].0 - (540.0 - 7.0 * 7.2)).abs() < 0.2);
    assert!((items[4].1 - 612.0).abs() < 0.2);
    // Row 11: After cut (row 9 -> 10 after CUT TO:, +1 lead = row 11 -> y = 588.0)
    assert_eq!(items[5].2, "After cut.");
    assert!((items[5].1 - 588.0).abs() < 0.2);

    // 2. Exact Transition page-break boundary: row 53 + 1 lead + 1 line = 55 (fits p1); row 54 pushes to p2.
    let mut fit_tr = fill_rows_with_beats(53);
    fit_tr.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    let fit_out = export_screenplay_pdf(&DocumentBuffer::from_blocks(fit_tr), &ScreenplayPdfOptions::default());
    assert_eq!(fit_out.page_count, 1);

    let mut push_tr = fill_rows_with_beats(54);
    push_tr.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    let push_out = export_screenplay_pdf(&DocumentBuffer::from_blocks(push_tr), &ScreenplayPdfOptions::default());
    assert_eq!(push_out.page_count, 2);

    // 3. Two-line Transition at row 53 (53 + 1 lead + 2 lines = 56 > 55) must move WHOLE to page 2 (not split).
    let mut two_line_tr = fill_rows_with_beats(53);
    two_line_tr.push(BlockData::script(
        ScriptElementKind::Transition,
        "VERY LONG TRANSITION LINE ONE THAT WRAPS CLEANLY ONTO A SECOND TRANSITION LINE TO:",
    ));
    let out_2tr = export_screenplay_pdf(
        &DocumentBuffer::from_blocks(two_line_tr),
        &ScreenplayPdfOptions::default(),
    );
    assert_eq!(out_2tr.page_count, 2);
    let p_2tr = verify_and_parse_pdf(&out_2tr.bytes);
    assert!(!page_joined_text(&p_2tr.page_streams[0]).contains("VERY LONG TRANSITION"));
    assert!(page_joined_text(&p_2tr.page_streams[1]).contains("VERY LONG TRANSITION"));

    // 4. Oversized >55-line SceneHeading and Transition starting at row 0 must NOT emit an empty page 1.
    let long_56 = (0..58)
        .map(|i| format!("WORD{i:02}XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX"))
        .collect::<Vec<_>>()
        .join(" ");
    let huge_sh = export_screenplay_pdf(
        &DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::SceneHeading,
            long_56.clone(),
        )]),
        &ScreenplayPdfOptions::default(),
    );
    let p_huge_sh = verify_and_parse_pdf(&huge_sh.bytes);
    assert!(page_joined_text(&p_huge_sh.page_streams[0]).contains("WORD00"));

    let huge_tr = export_screenplay_pdf(
        &DocumentBuffer::from_blocks(vec![BlockData::script(
            ScriptElementKind::Transition,
            long_56,
        )]),
        &ScreenplayPdfOptions::default(),
    );
    let p_huge_tr = verify_and_parse_pdf(&huge_tr.bytes);
    assert!(page_joined_text(&p_huge_tr.page_streams[0]).contains("WORD00"));
}

#[test]
fn pdf_pagination_keep_with_next_exact_boundaries_for_all_follower_kinds() {
    let opts = ScreenplayPdfOptions::default();

    // A. SceneHeading + SceneHeading: keep_after = 2 + 1 = 3 -> required = 2 + 1 + 3 = 6.
    // At row 49: 49 + 6 = 55 fits p1; at row 50: 50 + 6 = 56 pushes to p2.
    for (rows, exp_on_p1) in [(49, true), (50, false)] {
        let mut b = fill_rows_with_beats(rows);
        b.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. FIRST - DAY"));
        b.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. SECOND - DAY"));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        let p = verify_and_parse_pdf(&out.bytes);
        assert_eq!(
            page_joined_text(&p.page_streams[0]).contains("INT. FIRST - DAY"),
            exp_on_p1,
            "SceneHeading+SceneHeading at row {rows}"
        );
    }

    // B. SceneHeading + Shot: keep_after = 1 + 1 = 2 -> required = 2 + 1 + 2 = 5.
    // At row 50: 50 + 5 = 55 fits p1; at row 51: 51 + 5 = 56 pushes to p2.
    for (rows, exp_on_p1) in [(50, true), (51, false)] {
        let mut b = fill_rows_with_beats(rows);
        b.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. SHOTTEST - DAY"));
        b.push(BlockData::script(ScriptElementKind::Shot, "CLOSE ON CLOCK"));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        let p = verify_and_parse_pdf(&out.bytes);
        assert_eq!(
            page_joined_text(&p.page_streams[0]).contains("INT. SHOTTEST - DAY"),
            exp_on_p1,
            "SceneHeading+Shot at row {rows}"
        );
    }

    // C. SceneHeading + 2-line Action: keep_after = 1 + 2 = 3 -> required = 6 (row 49 fits, row 50 pushes).
    for (rows, exp_on_p1) in [(49, true), (50, false)] {
        let mut b = fill_rows_with_beats(rows);
        b.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. ACTTEST - DAY"));
        b.push(BlockData::script(
            ScriptElementKind::Action,
            "This action paragraph is definitely long enough to wrap neatly onto two separate lines.",
        ));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        let p = verify_and_parse_pdf(&out.bytes);
        assert_eq!(
            page_joined_text(&p.page_streams[0]).contains("INT. ACTTEST - DAY"),
            exp_on_p1,
            "SceneHeading+Action at row {rows}"
        );
    }

    // D. SceneHeading + DialogueTurn (1 char + 2 dial): keep_after = 1 + 1 + 2 = 4 -> required = 7.
    // At row 48: 48 + 7 = 55 fits p1; at row 49: 49 + 7 = 56 pushes to p2.
    for (rows, exp_on_p1) in [(48, true), (49, false)] {
        let mut b = fill_rows_with_beats(rows);
        b.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. DIALTEST - DAY"));
        b.push(BlockData::script(ScriptElementKind::Character, "MARA"));
        b.push(BlockData::script(
            ScriptElementKind::Dialogue,
            "Spoken line long enough to wrap neatly onto two full dialogue lines.",
        ));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        let p = verify_and_parse_pdf(&out.bytes);
        assert_eq!(
            page_joined_text(&p.page_streams[0]).contains("INT. DIALTEST - DAY"),
            exp_on_p1,
            "SceneHeading+Dialogue at row {rows}"
        );
    }

    // E. SceneHeading + 3-line DualDialogue: keep_after = 1 + 3 = 4 -> required = 7 (row 48 fits, row 49 pushes).
    for (rows, exp_on_p1) in [(48, true), (49, false)] {
        let mut b = fill_rows_with_beats(rows);
        b.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. DUALTEST - DAY"));
        b.push(BlockData::script(ScriptElementKind::Character, "MARA"));
        b.push(BlockData::script(ScriptElementKind::Parenthetical, "(softly)"));
        b.push(BlockData::script(ScriptElementKind::Dialogue, "Left line."));
        b.push(BlockData::script_dual_character("ELIAS"));
        b.push(BlockData::script(ScriptElementKind::Dialogue, "Right line."));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        let p = verify_and_parse_pdf(&out.bytes);
        assert_eq!(
            page_joined_text(&p.page_streams[0]).contains("INT. DUALTEST - DAY"),
            exp_on_p1,
            "SceneHeading+DualDialogue at row {rows}"
        );
    }
}

#[test]
fn pdf_pagination_action_split_widow_orphan_giant_action_and_dual_alignment() {
    let opts = ScreenplayPdfOptions::default();

    // 1. Action at row 0 starts at y = 720.0 (zero lead).
    let single_act = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "First line on page.",
    )]);
    let p_single = verify_and_parse_pdf(&export_screenplay_pdf(&single_act, &opts).bytes);
    let first_item = &extract_body_positioned_text(&p_single.page_streams[0])[0];
    assert!((first_item.1 - 720.0).abs() < 0.2);

    // 2. 5-line Action with avail == 4 (row 50 + 1 lead -> avail = 4):
    // take = min(4, 5 - 2) = 3 lines on p1 (at exact rows 51, 52, 53) and 2 widow lines on p2!
    let five_line_text = "\
Alpha line one takes fifty-five characters to fill line one. \
Bravo line two takes fifty-five characters to fill line two. \
Charlie three takes fifty-five characters to fill line now. \
Delta line four takes fifty-five characters to fill line ok. \
Echo line five finishes the five-line action block cleanly.";
    let mut b_split = fill_rows_with_beats(50);
    b_split.push(BlockData::script(ScriptElementKind::Action, five_line_text));
    let out_split = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_split), &opts);
    assert_eq!(out_split.page_count, 2);
    let p_split = verify_and_parse_pdf(&out_split.bytes);
    let split_p1 = extract_positioned_text(&p_split.page_streams[0]);
    let alpha = split_p1.iter().find(|(_, _, t)| t.contains("Alpha line one")).unwrap();
    let bravo = split_p1.iter().find(|(_, _, t)| t.contains("Bravo line two")).unwrap();
    assert!((alpha.1 - 108.0).abs() < 0.2, "Alpha y={}, expected 108.0 (row 51)", alpha.1);
    assert!((bravo.1 - 96.0).abs() < 0.2, "Bravo y={}, expected 96.0 (row 52)", bravo.1);
    assert!(page_joined_text(&p_split.page_streams[0]).contains("Charlie three"));
    assert!(!page_joined_text(&p_split.page_streams[0]).contains("Delta line four"));
    assert!(page_joined_text(&p_split.page_streams[1]).contains("Delta line four"));
    assert!(page_joined_text(&p_split.page_streams[1]).contains("Echo line five"));

    let four_line_text = "\
Alpha line one takes fifty-five characters to fill line one. \
Bravo line two takes fifty-five characters to fill line two. \
Charlie three takes fifty-five characters to fill line now. \
Delta line four finishes the four-line action block cleanly.";

    // 3. Same 4-line Action with avail == 1 (row 53 + 1 lead -> avail = 1): cannot split, moves whole to p2.
    let mut b_nosplit_avail = fill_rows_with_beats(53);
    b_nosplit_avail.push(BlockData::script(ScriptElementKind::Action, four_line_text));
    let out_no1 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_nosplit_avail), &opts);
    assert_eq!(out_no1.page_count, 2);
    let p_no1 = verify_and_parse_pdf(&out_no1.bytes);
    assert!(!page_joined_text(&p_no1.page_streams[0]).contains("Alpha line one"));
    assert!(page_joined_text(&p_no1.page_streams[1]).contains("Alpha line one"));

    // 4. 3-line Action with avail == 2 (row 52): remaining.len() == 3 < 4 -> moves whole to p2.
    let three_line_text = "\
Echo line one takes fifty-five characters to fill line one. \
Foxtrot two takes fifty-five characters to fill line two now. \
Golf line three finishes the three-line action block.";
    let mut b_nosplit_len = fill_rows_with_beats(52);
    b_nosplit_len.push(BlockData::script(ScriptElementKind::Action, three_line_text));
    let out_no2 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_nosplit_len), &opts);
    assert_eq!(out_no2.page_count, 2);
    let p_no2 = verify_and_parse_pdf(&out_no2.bytes);
    assert!(!page_joined_text(&p_no2.page_streams[0]).contains("Echo line one"));
    assert!(page_joined_text(&p_no2.page_streams[1]).contains("Echo line one"));

    // 5. Giant >55-line Action starting at row 0 splits cleanly across 2 pages (no orphan empty page).
    let giant = (0..70)
        .map(|i| format!("Sentence {i:02} fills a full sixty-character line easily now."))
        .collect::<Vec<_>>()
        .join(" ");
    let giant_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, giant),
        BlockData::script(ScriptElementKind::Action, "Trailing line."),
    ]);
    let giant_out = export_screenplay_pdf(&giant_doc, &opts);
    assert_eq!(giant_out.page_count, 2);
    let p_giant = verify_and_parse_pdf(&giant_out.bytes);
    assert!(page_joined_text(&p_giant.page_streams[0]).contains("Sentence 00"));
    assert!(page_joined_text(&p_giant.page_streams[1]).contains("Trailing line."));
}

#[test]
fn pdf_pagination_dual_dialogue_alignment_oversized_and_boundaries() {
    let opts = ScreenplayPdfOptions::default();

    // Dual Dialogue exact column X offsets (Character indent +6 chars) and exact page-fit boundary.
    let dual_top = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Left line."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Right line."),
    ]);
    let p_dual = verify_and_parse_pdf(&export_screenplay_pdf(&dual_top, &opts).bytes);
    let d_items = extract_positioned_text(&p_dual.page_streams[0]);
    let mara = d_items.iter().find(|(_, _, t)| t == "MARA").unwrap();
    let elias = d_items.iter().find(|(_, _, t)| t == "ELIAS").unwrap();
    let left_d = d_items.iter().find(|(_, _, t)| t == "Left line.").unwrap();
    assert!((mara.0 - (108.0 + 6.0 * 7.2)).abs() < 0.2);
    assert!((elias.0 - (331.2 + 6.0 * 7.2)).abs() < 0.2);
    assert!((mara.1 - 720.0).abs() < 0.2);
    assert!((left_d.1 - 708.0).abs() < 0.2);

    // Dual Dialogue after SceneHeading has 1 blank line lead (row 0 SH -> row 2 Character -> y = 696.0).
    let dual_after_sh = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. BRIDGE - DAY"),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Left."),
        BlockData::script_dual_character("ELIAS"),
        BlockData::script(ScriptElementKind::Dialogue, "Right."),
    ]);
    let p_dsh = verify_and_parse_pdf(&export_screenplay_pdf(&dual_after_sh, &opts).bytes);
    let dsh_items = extract_positioned_text(&p_dsh.page_streams[0]);
    let mara_after = dsh_items.iter().find(|(_, _, t)| t == "MARA").unwrap();
    assert!((mara_after.1 - 696.0).abs() < 0.2, "MARA after SH y={}", mara_after.1);

    // Oversized >55-line DualDialogue starting at row 0 must NOT emit an empty page 1.
    let mut huge_dual = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
    for k in 0..56 {
        huge_dual.push(BlockData::script(ScriptElementKind::Dialogue, format!("L{k}.")));
    }
    huge_dual.push(BlockData::script_dual_character("ELIAS"));
    huge_dual.push(BlockData::script(ScriptElementKind::Dialogue, "R0."));
    let p_hd = verify_and_parse_pdf(&export_screenplay_pdf(&DocumentBuffer::from_blocks(huge_dual), &opts).bytes);
    assert!(page_joined_text(&p_hd.page_streams[0]).contains("MARA"));

    // Dual Dialogue exact boundary: 2-line dual turn at row 52 (+1 lead +2 = 55 -> fits p1); row 53 pushes.
    for (rows, exp_pages) in [(52, 1), (53, 2)] {
        let mut b = fill_rows_with_beats(rows);
        b.push(BlockData::script(ScriptElementKind::Character, "MARA"));
        b.push(BlockData::script(ScriptElementKind::Dialogue, "L."));
        b.push(BlockData::script_dual_character("ELIAS"));
        b.push(BlockData::script(ScriptElementKind::Dialogue, "R."));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        assert_eq!(out.page_count, exp_pages, "DualDialogue boundary at row {rows}");
    }
}

#[test]
fn pdf_pagination_dialogue_split_exact_boundaries_parenthetical_and_unbreakable_turn() {
    let opts = ScreenplayPdfOptions::default();

    // 1. DialogueTurn at row 0 starts at y = 720.0 (zero lead); after Action has 1 blank line (y = 696.0).
    let d_top = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Top."),
    ]);
    let p_top = verify_and_parse_pdf(&export_screenplay_pdf(&d_top, &opts).bytes);
    assert!((extract_body_positioned_text(&p_top.page_streams[0])[0].1 - 720.0).abs() < 0.2);

    let d_after = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, "Beat."),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Second."),
    ]);
    let p_after = verify_and_parse_pdf(&export_screenplay_pdf(&d_after, &opts).bytes);
    let after_items = extract_body_positioned_text(&p_after.page_streams[0]);
    assert!((after_items[1].1 - 696.0).abs() < 0.2);

    // 2. Exact split threshold: 1 char + 6 dialogue lines (= 7 lines) at row 50 (lead 1 -> avail = 4):
    // max_split = min(4-1, 7-2) = 3 -> 1 char + 2 dial on p1 + (MORE) at row 54 (y = 72.0), never below margin!
    let mut b_split4 = fill_rows_with_beats(50);
    b_split4.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    for k in 1..=6 {
        b_split4.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Line {k}."),
        ));
    }
    let out4 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_split4), &opts);
    assert_eq!(out4.page_count, 2);
    let p4 = verify_and_parse_pdf(&out4.bytes);
    let p4_items = extract_positioned_text(&p4.page_streams[0]);
    let p4_1 = page_joined_text(&p4.page_streams[0]);
    let p4_2 = page_joined_text(&p4.page_streams[1]);
    assert!(p4_1.contains("Line 2."));
    assert!(!p4_1.contains("Line 3."));
    assert!(p4_1.contains("(MORE)"));
    assert!(p4_2.contains("MARA (CONT'D)"));
    assert!(p4_2.contains("Line 3."));
    assert!(p4_2.contains("Line 6."));
    let mara_y = p4_items.iter().find(|(_, _, t)| t == "MARA").unwrap().1;
    let more_y = p4_items.iter().find(|(_, _, t)| t == "(MORE)").unwrap().1;
    assert!((mara_y - 108.0).abs() < 0.2, "MARA y={mara_y}, expected 108.0");
    assert!((more_y - 72.0).abs() < 0.2, "(MORE) y={more_y}, expected 72.0 (row 54)");

    // 3. Same 5-line turn at row 51 (lead 1 -> avail = 3 < 4): cannot split, entire turn moves to p2!
    let mut b_nosplit3 = fill_rows_with_beats(51);
    b_nosplit3.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    for k in 1..=4 {
        b_nosplit3.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Line {k}."),
        ));
    }
    let out3 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_nosplit3), &opts);
    assert_eq!(out3.page_count, 2);
    let p3 = verify_and_parse_pdf(&out3.bytes);
    assert!(!page_joined_text(&p3.page_streams[0]).contains("MARA"));

    // 4. Mid-turn Parenthetical must NEVER be stranded at bottom of page 1 (or right before split):
    // Turn = [Char, D1, D2, (beat), D3, D4] (6 lines) at row 49 (avail = 5 -> max_split = 4):
    // split_at = 4 has prev = (beat) (Parenthetical!) -> must skip 4 and try 3 (next = (beat) -> skip 3!) ->
    // no valid split with >=2 dial before & after, so whole turn moves cleanly to p2!
    let mut b_paren = fill_rows_with_beats(49);
    b_paren.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    b_paren.push(BlockData::script(ScriptElementKind::Dialogue, "One."));
    b_paren.push(BlockData::script(ScriptElementKind::Dialogue, "Two."));
    b_paren.push(BlockData::script(ScriptElementKind::Parenthetical, "(beat)"));
    b_paren.push(BlockData::script(ScriptElementKind::Dialogue, "Three."));
    b_paren.push(BlockData::script(ScriptElementKind::Dialogue, "Four."));
    let out_p = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_paren), &opts);
    assert_eq!(out_p.page_count, 2);
    let p_p = verify_and_parse_pdf(&out_p.bytes);
    assert!(
        !page_joined_text(&p_p.page_streams[0]).contains("MARA"),
        "turn with Parenthetical at split boundary must move whole to p2 (never orphan 1 line)"
    );

    // 5. Unbreakable >55-line turn starting at row 0 (60 Parenthetical lines -> find_clean_dialogue_split
    // returns None, must fall back to hard split at row 0 without looping forever).
    let mut unbreakable = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
    for k in 0..58 {
        unbreakable.push(BlockData::script(
            ScriptElementKind::Parenthetical,
            format!("(beat {k})"),
        ));
    }
    let out_u = export_screenplay_pdf(&DocumentBuffer::from_blocks(unbreakable), &opts);
    assert_eq!(out_u.page_count, 2);
}

#[test]
fn font_library_exposes_all_four_bundled_courier_prime_ttf_faces() {
    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    assert!(
        courier.regular.is_some(),
        "bundled Courier Prime Regular TTF must be loaded"
    );
    assert!(
        courier.bold.is_some(),
        "bundled Courier Prime Bold TTF must be loaded"
    );
    assert!(
        courier.italic.is_some(),
        "bundled Courier Prime Italic TTF must be loaded"
    );
    assert!(
        courier.bold_italic.is_some(),
        "bundled Courier Prime BoldItalic TTF must be loaded"
    );

    // Every loaded face must parse cleanly as a distinct TrueType face via skrifa.
    let reg = courier.regular.as_ref().unwrap();
    let bold = courier.bold.as_ref().unwrap();
    let ital = courier.italic.as_ref().unwrap();
    let bold_ital = courier.bold_italic.as_ref().unwrap();
    assert_ne!(reg.as_slice(), bold.as_slice());
    assert_ne!(reg.as_slice(), ital.as_slice());
    assert_ne!(bold.as_slice(), bold_ital.as_slice());
    assert!(skrifa::FontRef::new(reg).is_ok());
    assert!(skrifa::FontRef::new(bold).is_ok());
    assert!(skrifa::FontRef::new(ital).is_ok());
    assert!(skrifa::FontRef::new(bold_ital).is_ok());
}

#[test]
fn embedded_courier_prime_pdf_embeds_only_used_truetype_styles_with_valid_flate_streams() {
    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    assert!(
        !courier.is_empty(),
        "test requires bundled Courier Prime fonts"
    );

    // 1. Regular + Bold only (SceneHeading is Bold, Action is Regular).
    let reg_bold_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. ARCHIVE - NIGHT"),
        BlockData::script(
            ScriptElementKind::Action,
            "\u{201C}Wait\u{201D} \u{2014} Mara\u{2019}s lantern flickers.",
        ),
    ]);
    let out = export_screenplay_pdf_with_fonts(
        &reg_bold_doc,
        &ScreenplayPdfOptions::default(),
        Some(&courier),
    );
    let parsed = verify_and_parse_pdf(&out.bytes);
    assert!(parsed.raw.contains("/Subtype /TrueType"));
    assert!(parsed.raw.contains("/BaseFont /CourierPrime "));
    assert!(parsed.raw.contains("/BaseFont /CourierPrime-Bold "));
    assert!(!parsed.raw.contains("/BaseFont /CourierPrime-Italic"));
    assert!(!parsed.raw.contains("/BaseFont /CourierPrime-BoldItalic"));
    assert!(!parsed.raw.contains("/BaseFont /Courier "));
    assert!(parsed.raw.contains("/FirstChar 32"));
    assert!(parsed.raw.contains("/LastChar 255"));
    assert!(parsed.raw.contains("/Widths [600 600 "));
    assert!(parsed.raw.contains("/Encoding /WinAnsiEncoding"));
    assert!(parsed.raw.contains("/FontDescriptor "));
    assert!(parsed.raw.contains("/FontFile2 "));
    assert!(parsed.raw.contains("/Filter /FlateDecode"));
    assert_eq!(
        parsed.font_file2_streams.len(),
        2,
        "only Regular and Bold TTF streams should be embedded"
    );

    // Decompress each /FontFile2 stream and verify exact TTF byte round-trip.
    let expected_faces = [
        courier.regular.as_ref().unwrap().as_slice(),
        courier.bold.as_ref().unwrap().as_slice(),
    ];
    for ((length1, compressed), expected_ttf) in parsed
        .font_file2_streams
        .iter()
        .zip(expected_faces.iter())
    {
        assert_eq!(*length1, expected_ttf.len());
        let mut decoder = ZlibDecoder::new(compressed.as_slice());
        let mut inflated = Vec::new();
        decoder
            .read_to_end(&mut inflated)
            .expect("FlateDecode stream must inflate cleanly");
        assert_eq!(inflated.as_slice(), *expected_ttf);
    }

    // Verify WinAnsi smart quotes & em-dash escapes are present in the page stream.
    let stream0 = &parsed.page_streams[0];
    assert!(stream0.contains("\\223Wait\\224"));
    assert!(stream0.contains("\\227"));
    assert!(stream0.contains("Mara\\222s"));
}

#[test]
fn embedded_courier_prime_pdf_embeds_all_four_styles_when_used() {
    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    assert!(!courier.is_empty());

    let all_styles_doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(
            ScriptElementKind::Action,
            "Plain, **bold**, *italic*, and ***bold italic*** text.",
        ),
    ]);
    let out_all = export_screenplay_pdf_with_fonts(
        &all_styles_doc,
        &ScreenplayPdfOptions::default(),
        Some(&courier),
    );
    let parsed_all = verify_and_parse_pdf(&out_all.bytes);
    assert!(parsed_all.raw.contains("/BaseFont /CourierPrime "));
    assert!(parsed_all.raw.contains("/BaseFont /CourierPrime-Bold "));
    assert!(parsed_all.raw.contains("/BaseFont /CourierPrime-Italic "));
    assert!(parsed_all.raw.contains("/BaseFont /CourierPrime-BoldItalic "));
    assert_eq!(parsed_all.font_file2_streams.len(), 4);
}

#[test]
fn screenplay_pdf_fallback_uses_standard14_only_for_used_styles_when_fonts_absent() {
    let doc = DocumentBuffer::from_blocks(vec![BlockData::script(
        ScriptElementKind::Action,
        "Only regular text appears here.",
    )]);
    let out = export_screenplay_pdf_with_fonts(&doc, &ScreenplayPdfOptions::default(), None);
    let parsed = verify_and_parse_pdf(&out.bytes);
    assert!(parsed.font_file2_streams.is_empty());
    assert!(parsed.raw.contains("/Subtype /Type1 /BaseFont /Courier "));
    assert!(!parsed.raw.contains("/BaseFont /Courier-Bold"));
    assert!(!parsed.raw.contains("/BaseFont /Courier-Oblique"));
    assert!(!parsed.raw.contains("/BaseFont /Courier-BoldOblique"));
}

#[test]
fn embedded_courier_prime_pdf_passes_poppler_pdffonts_and_pdftotext_when_installed() {
    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    assert!(!courier.is_empty());

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR OFFICE - NIGHT"),
        BlockData::script(
            ScriptElementKind::Action,
            "A **bold** sign, an *italic* whisper, ***both***, and \u{201C}quoted\u{201D} \u{2014} Mara\u{2019}s note.",
        ),
        BlockData::script(ScriptElementKind::Character, "MARA"),
        BlockData::script(ScriptElementKind::Dialogue, "Check the manifest."),
    ]);
    let out = export_screenplay_pdf_with_fonts(&doc, &ScreenplayPdfOptions::default(), Some(&courier));
    let _ = verify_and_parse_pdf(&out.bytes);

    let tmp_path = std::env::temp_dir().join(format!(
        "folio-courier-prime-test-{}.pdf",
        std::process::id()
    ));
    std::fs::write(&tmp_path, &out.bytes).expect("write temp pdf");

    if let Ok(fonts_out) = std::process::Command::new("pdffonts").arg(&tmp_path).output() {
        assert!(
            fonts_out.status.success(),
            "pdffonts failed: {}",
            String::from_utf8_lossy(&fonts_out.stderr)
        );
        let stdout = String::from_utf8_lossy(&fonts_out.stdout);
        let stderr = String::from_utf8_lossy(&fonts_out.stderr);
        assert!(
            stderr.trim().is_empty(),
            "pdffonts reported warnings/errors:\n{stderr}"
        );
        for name in [
            "CourierPrime",
            "CourierPrime-Bold",
            "CourierPrime-Italic",
            "CourierPrime-BoldItalic",
        ] {
            let line = stdout
                .lines()
                .find(|l| l.split_whitespace().next() == Some(name))
                .unwrap_or_else(|| panic!("missing {name} in pdffonts output:\n{stdout}"));
            let cols: Vec<&str> = line.split_whitespace().collect();
            // Columns: name type encoding emb sub uni object ID
            assert_eq!(cols.get(1).copied(), Some("TrueType"), "line: {line}");
            assert_eq!(cols.get(2).copied(), Some("WinAnsi"), "line: {line}");
            assert_eq!(cols.get(3).copied(), Some("yes"), "emb must be yes: {line}");
        }
        eprintln!("pdffonts output:\n{stdout}");
    }

    if let Ok(text_out) = std::process::Command::new("pdftotext")
        .arg(&tmp_path)
        .arg("-")
        .output()
    {
        assert!(
            text_out.status.success(),
            "pdftotext failed: {}",
            String::from_utf8_lossy(&text_out.stderr)
        );
        let extracted = String::from_utf8_lossy(&text_out.stdout);
        assert!(extracted.contains("INT. HARBOR OFFICE - NIGHT"), "{extracted}");
        assert!(extracted.contains("\u{201C}quoted\u{201D}"), "{extracted}");
        assert!(extracted.contains("\u{2014}"), "{extracted}");
        assert!(extracted.contains("Mara\u{2019}s"), "{extracted}");
        assert!(extracted.contains("note."), "{extracted}");
        assert!(extracted.contains("Check the manifest."), "{extracted}");
    }

    let _ = std::fs::remove_file(&tmp_path);
}

fn first_real_body_line_text(
    prev_page_stream: &str,
    page_stream: &str,
    max_body_y: f32,
) -> String {
    let prev_ended_with_more = extract_positioned_text(prev_page_stream)
        .into_iter()
        .rfind(|(_, y, _)| *y <= max_body_y)
        .is_some_and(|(_, _, t)| t.trim() == "(MORE)");
    let mut body_lines = extract_positioned_text(page_stream)
        .into_iter()
        .filter(|(_, y, _)| *y <= max_body_y)
        .map(|(_, _, t)| t);
    let first = body_lines.next().unwrap_or_default();
    if prev_ended_with_more && first.trim().ends_with("(CONT'D)") {
        body_lines.next().unwrap_or_default()
    } else {
        first
    }
}

fn assert_break_map_matches_exported_pdf(doc: &DocumentBuffer, opts: &ScreenplayPdfOptions) {
    let pdf = export_screenplay_pdf(doc, opts);
    let parsed = verify_and_parse_pdf(&pdf.bytes);
    let body_offset = usize::from(pdf.has_title_page);
    let exported_body_pages = pdf.page_count - body_offset;
    let map = compute_screenplay_page_breaks(&doc.snapshot(), opts);

    assert_eq!(map.paper, opts.paper);
    assert_eq!(
        map.total_body_pages, exported_body_pages,
        "break map total_body_pages must match exported PDF body pages"
    );
    assert_eq!(
        map.anchors.len(),
        exported_body_pages.saturating_sub(1),
        "expected one anchor per body page >= 2"
    );
    let max_body_y = opts.paper.dimensions_pt().1 - 60.0;
    for (idx, anchor) in map.anchors.iter().enumerate() {
        let expected_page = idx + 2;
        assert_eq!(anchor.page_num, expected_page);
        assert!(anchor.line_fraction >= 0.0 && anchor.line_fraction < 1.0);
        let prev_stream = &parsed.page_streams[body_offset + expected_page - 2];
        let stream = &parsed.page_streams[body_offset + expected_page - 1];
        let first_line = first_real_body_line_text(prev_stream, stream, max_body_y);
        let blk_text = doc.block(anchor.block_idx).data.editable_text();
        let needle_raw = first_line.trim();
        let needle = if doc.block(anchor.block_idx).data.script_kind()
            == Some(ScriptElementKind::Character)
        {
            needle_raw.strip_suffix(" (CONT'D)").unwrap_or(needle_raw)
        } else {
            needle_raw
        };
        assert!(
            !needle.is_empty()
                && (blk_text.to_uppercase().contains(&needle.to_uppercase())
                    || blk_text.contains(needle)),
            "page {expected_page} first line '{needle}' did not match anchor block {} ('{blk_text}')",
            anchor.block_idx
        );
    }
}

#[test]
fn compute_screenplay_page_breaks_matches_exported_pdf_pages_and_break_locations() {
    let mut blocks = vec![
        AnnotatedBlock::plain(BlockData::document_metadata(DocumentMetadata {
            title: "PARITY SCRIPT".into(),
            author: "Tester".into(),
            ..DocumentMetadata::default()
        })),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "INT. ARCHIVE - NIGHT",
        )),
    ];
    // 23 beats + an omitted beat (omitted must not advance lines or split the run).
    for i in 0..23 {
        blocks.push(AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Action,
            format!("Beat {i} moves steadily down the corridor."),
        )));
    }
    let mut omit_ann = BlockAnnotations::default();
    omit_ann.set_flag(BlockFlags::OMITTED);
    blocks.push(AnnotatedBlock {
        data: BlockData::script(
            ScriptElementKind::Action,
            "OMITTED FILLER THAT MUST NOT COUNT OR SPLIT THE RUN.",
        ),
        annotations: omit_ann,
    });
    // Long monologue that triggers a (MORE) / (CONT'D) mid-block dialogue split onto page 2.
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Character,
        "MARA",
    )));
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Dialogue,
        "First sentence of a very long monologue that definitely wraps past thirty-five characters per line. \
         Second sentence keeps explaining the mechanism in careful detail across several more lines. \
         Third sentence describes the northern lighthouse and the missing shipping manifest from last winter. \
         Fourth sentence warns Elias that the harbor master already checked every crate on the dock. \
         Fifth sentence concludes the speech cleanly on the following page.",
    )));
    // More beats + Dual Dialogue + keep-with-next SceneHeading pushing into page 3.
    for i in 0..24 {
        blocks.push(AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Action,
            format!("Second page beat {i} advances cleanly."),
        )));
    }
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Character,
        "MARA",
    )));
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Dialogue,
        "Port thrusters now!",
    )));
    blocks.push(AnnotatedBlock::plain(BlockData::script_dual_character(
        "ELIAS",
    )));
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Dialogue,
        "Starboard thrusters now!",
    )));
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::SceneHeading,
        "EXT. HARBOR - DAWN",
    )));
    blocks.push(AnnotatedBlock::plain(BlockData::script(
        ScriptElementKind::Action,
        "Fog rolls over the wooden pier as the ferry horn echoes across the bay.",
    )));

    let doc = DocumentBuffer::from_annotated_blocks(blocks);
    assert_break_map_matches_exported_pdf(&doc, &ScreenplayPdfOptions::default());
    assert_break_map_matches_exported_pdf(
        &doc,
        &ScreenplayPdfOptions {
            paper: PaperSize::A4,
            ..ScreenplayPdfOptions::default()
        },
    );
    // Verify the mid-block dialogue split produced a fractional anchor (> 0.0).
    let map = compute_screenplay_page_breaks(&doc.snapshot(), &ScreenplayPdfOptions::default());
    assert!(
        map.anchors.iter().any(|a| a.line_fraction > 0.0),
        "expected a fractional mid-block anchor for the (MORE)/(CONT'D) dialogue split, got {:?}",
        map.anchors
    );
}

#[test]
fn compute_screenplay_page_breaks_handles_hybrid_prose_short_runs_and_omitted_runs() {
    let opts = ScreenplayPdfOptions::default();

    // 1. Pure prose produces zero runs and zero anchors.
    let prose = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Essay"),
        BlockData::text("Just normal prose."),
    ]);
    let prose_map = compute_screenplay_page_breaks(&prose.snapshot(), &opts);
    assert!(prose_map.is_empty());
    assert_eq!(prose_map.total_body_pages, 0);

    // 2. Hybrid: prose -> short 1-page script run -> prose -> multi-page script run -> prose -> all-omitted run.
    let mut blocks = vec![
        AnnotatedBlock::plain(BlockData::text("Opening essay paragraph.")),
        // Run 1: blocks 1..=2 (1 page -> 0 anchors).
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::SceneHeading,
            "INT. CAFE - DAY",
        )),
        AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Action,
            "Short excerpt.",
        )),
        // Prose separator at block 3.
        AnnotatedBlock::plain(BlockData::text("Commentary between excerpts.")),
    ];
    let run2_start = blocks.len();
    for i in 0..35 {
        blocks.push(AnnotatedBlock::plain(BlockData::script(
            ScriptElementKind::Action,
            format!("Run two action beat {i} filling enough lines to cross onto page two."),
        )));
    }
    let run2_end = blocks.len();
    blocks.push(AnnotatedBlock::plain(BlockData::text("Closing prose.")));
    let mut omit_ann = BlockAnnotations::default();
    omit_ann.set_flag(BlockFlags::OMITTED);
    let run3_start = blocks.len();
    blocks.push(AnnotatedBlock {
        data: BlockData::script(ScriptElementKind::Action, "Omitted only run."),
        annotations: omit_ann,
    });
    let run3_end = blocks.len();

    let hybrid = DocumentBuffer::from_annotated_blocks(blocks);
    let map = compute_screenplay_page_breaks(&hybrid.snapshot(), &opts);
    assert_eq!(map.runs.len(), 3);
    assert_eq!((map.runs[0].run_start, map.runs[0].run_end, map.runs[0].body_pages), (1, 3, 1));
    assert_eq!((map.runs[1].run_start, map.runs[1].run_end), (run2_start, run2_end));
    assert!(map.runs[1].body_pages >= 2);
    assert_eq!((map.runs[2].run_start, map.runs[2].run_end, map.runs[2].body_pages), (run3_start, run3_end, 0));
    assert_eq!(map.total_body_pages, 1 + map.runs[1].body_pages);
    assert!(!map.anchors.is_empty());
    for anchor in &map.anchors {
        assert!(
            anchor.block_idx >= run2_start && anchor.block_idx < run2_end,
            "anchors must land strictly inside multi-page screenplay run 2, got {anchor:?}"
        );
        assert_eq!((anchor.run_start, anchor.run_end), (run2_start, run2_end));
        assert!(map.anchors_for_block(anchor.block_idx).contains(anchor));
    }
    assert!(!map.contains_block_in_run(0));
    assert!(map.contains_block_in_run(1));
    assert!(!map.contains_block_in_run(3));
    assert!(map.contains_block_in_run(run2_start));
}

#[test]
fn screenplay_pagination_worker_subscribes_to_hub_and_publishes_uncached_parity() {
    type PublishedBreak = (u64, u64, PaperSize, Arc<ScreenplayPageBreakMap>);

    let hub = DocumentIndexHub::new();
    let worker = Arc::new(ScreenplayPaginationWorker::spawn());
    let latest: Arc<Mutex<Option<PublishedBreak>>> = Arc::new(Mutex::new(None));
    let latest_cb = Arc::clone(&latest);
    worker.set_on_published(Arc::new(move |doc_id, ver, paper, map| {
        *latest_cb.lock().unwrap() = Some((doc_id, ver, paper, map));
    }));
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let mut initial = Vec::new();
    for i in 0..40 {
        initial.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Initial beat {i} spanning across multiple PDF screenplay pages cleanly."),
        ));
    }
    let shared = SharedDocument::new(7, DocumentBuffer::from_blocks(initial), Arc::clone(&hub));
    hub.activate_document(7, shared.snapshot(), 0..40);

    // Burst several edits to exercise cancellation + coalescing.
    for extra in 0..5 {
        shared.edit(EditOrigin::User, |buf| {
            let n = buf.block_count();
            buf.insert_block(
                n,
                BlockData::script(
                    ScriptElementKind::Action,
                    format!("Burst edit {extra} appended at the end."),
                ),
                DocPos::ZERO,
            );
        });
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!worker.has_pending_work());

    let expected_snap = shared.snapshot();
    let expected_map =
        compute_screenplay_page_breaks(&expected_snap, &ScreenplayPdfOptions::default());
    let published = latest
        .lock()
        .unwrap()
        .clone()
        .expect("worker must publish ScreenplayPageBreakMap");
    assert_eq!(published.0, 7);
    assert_eq!(published.1, expected_snap.version);
    assert_eq!(published.2, PaperSize::UsLetter);
    assert_eq!(*published.3, expected_map);
}

fn env_pbt_u32(name: &str, default: u32) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

use proptest::strategy::Strategy as _;

#[derive(Debug, Clone)]
enum GenScriptUnit {
    Scene(u8),
    Action(u8),
    DialogueTurn { speaker: u8, paren: bool, lines: u8 },
    DualTurn { left_lines: u8, right_lines: u8 },
    Transition,
    OmittedAction,
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: env_pbt_u32("FOLIO_PBT_CASES", 32),
        max_shrink_iters: env_pbt_u32("FOLIO_PBT_SHRINK_ITERS", 1024),
        failure_persistence: None,
        ..proptest::test_runner::Config::default()
    })]

    #[test]
    fn proptest_screenplay_page_breaks_match_exported_pdf(
        units in proptest::collection::vec(
            proptest::prop_oneof![
                (0u8..4).prop_map(GenScriptUnit::Scene),
                (1u8..6).prop_map(GenScriptUnit::Action),
                (0u8..3, proptest::prelude::any::<bool>(), 1u8..12).prop_map(|(speaker, paren, lines)| {
                    GenScriptUnit::DialogueTurn { speaker, paren, lines }
                }),
                (1u8..5, 1u8..5).prop_map(|(left_lines, right_lines)| {
                    GenScriptUnit::DualTurn { left_lines, right_lines }
                }),
                proptest::strategy::Just(GenScriptUnit::Transition),
                proptest::strategy::Just(GenScriptUnit::OmittedAction),
            ],
            12..32
        ),
        use_a4 in proptest::prelude::any::<bool>(),
    ) {
        const SPEAKERS: [&str; 3] = ["MARA", "ELIAS", "CAPTAIN"];
        const SCENES: [&str; 4] = [
            "INT. BRIDGE - NIGHT",
            "EXT. HARBOR - DAWN",
            "INT. ENGINE ROOM - DAY",
            "EXT. ROOFTOP - DUSK",
        ];

        let mut blocks = Vec::new();
        for (i, unit) in units.into_iter().enumerate() {
            match unit {
                GenScriptUnit::Scene(s) => {
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::SceneHeading,
                        SCENES[usize::from(s) % SCENES.len()],
                    )));
                }
                GenScriptUnit::Action(n) => {
                    let body = (0..n)
                        .map(|k| format!("Beat {i}-{k} crosses the wet steel deck swiftly."))
                        .collect::<Vec<_>>()
                        .join(" ");
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Action,
                        body,
                    )));
                }
                GenScriptUnit::DialogueTurn { speaker, paren, lines } => {
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Character,
                        SPEAKERS[usize::from(speaker) % SPEAKERS.len()],
                    )));
                    if paren {
                        blocks.push(AnnotatedBlock::plain(BlockData::script(
                            ScriptElementKind::Parenthetical,
                            "(low voice)",
                        )));
                    }
                    let speech = (0..lines)
                        .map(|k| format!("Line {i}-{k} explains the harbor radar signal clearly."))
                        .collect::<Vec<_>>()
                        .join(" ");
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Dialogue,
                        speech,
                    )));
                }
                GenScriptUnit::DualTurn { left_lines, right_lines } => {
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Character,
                        "MARA",
                    )));
                    let left = (0..left_lines)
                        .map(|k| format!("Left {i}-{k} hold steady now."))
                        .collect::<Vec<_>>()
                        .join(" ");
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Dialogue,
                        left,
                    )));
                    blocks.push(AnnotatedBlock::plain(BlockData::script_dual_character("ELIAS")));
                    let right = (0..right_lines)
                        .map(|k| format!("Right {i}-{k} engines full astern."))
                        .collect::<Vec<_>>()
                        .join(" ");
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Dialogue,
                        right,
                    )));
                }
                GenScriptUnit::Transition => {
                    blocks.push(AnnotatedBlock::plain(BlockData::script(
                        ScriptElementKind::Transition,
                        "CUT TO:",
                    )));
                }
                GenScriptUnit::OmittedAction => {
                    let mut ann = BlockAnnotations::default();
                    ann.set_flag(BlockFlags::OMITTED);
                    blocks.push(AnnotatedBlock {
                        data: BlockData::script(
                            ScriptElementKind::Action,
                            format!("Omitted beat {i} never prints."),
                        ),
                        annotations: ann,
                    });
                }
            }
        }

        let doc = DocumentBuffer::from_annotated_blocks(blocks);
        let opts = ScreenplayPdfOptions {
            paper: if use_a4 { PaperSize::A4 } else { PaperSize::UsLetter },
            ..ScreenplayPdfOptions::default()
        };
        assert_break_map_matches_exported_pdf(&doc, &opts);
    }
}

#[test]
fn courier_prime_pdf_fonts_classifies_exact_family_and_style_weights_and_is_empty() {
    use folio_typo::CourierPrimePdfFonts;
    use skrifa::MetadataProvider as _;
    use std::sync::Arc;

    let dummy = Arc::new(vec![1u8, 2, 3]);
    assert!(CourierPrimePdfFonts::default().is_empty());
    assert!(
        !CourierPrimePdfFonts {
            regular: Some(Arc::clone(&dummy)),
            ..CourierPrimePdfFonts::default()
        }
        .is_empty()
    );
    assert!(
        !CourierPrimePdfFonts {
            bold: Some(Arc::clone(&dummy)),
            ..CourierPrimePdfFonts::default()
        }
        .is_empty()
    );
    assert!(
        !CourierPrimePdfFonts {
            italic: Some(Arc::clone(&dummy)),
            ..CourierPrimePdfFonts::default()
        }
        .is_empty()
    );
    assert!(
        !CourierPrimePdfFonts {
            bold_italic: Some(dummy),
            ..CourierPrimePdfFonts::default()
        }
        .is_empty()
    );

    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    assert!(!courier.is_empty());

    for (expect_bold, expect_italic) in [
        (false, false),
        (true, false),
        (false, true),
        (true, true),
    ] {
        let bytes = courier
            .face_for_style(expect_bold, expect_italic)
            .unwrap_or_else(|| {
                panic!("missing Courier Prime face bold={expect_bold} italic={expect_italic}")
            });
        let font_ref = skrifa::FontRef::new(bytes).expect("valid TTF bytes");
        let family = font_ref
            .localized_strings(skrifa::string::StringId::FAMILY_NAME)
            .english_or_first()
            .map(|s| s.to_string())
            .unwrap_or_default();
        assert!(
            family.to_ascii_lowercase().contains("courier prime"),
            "expected Courier Prime family for bold={expect_bold} italic={expect_italic}, got {family:?}"
        );
        let attrs = font_ref.attributes();
        assert_eq!(
            attrs.weight.value() >= 600.0,
            expect_bold,
            "weight mismatch for bold={expect_bold} italic={expect_italic}: {:?}",
            attrs.weight
        );
        assert_eq!(
            !matches!(attrs.style, skrifa::attribute::Style::Normal),
            expect_italic,
            "style mismatch for bold={expect_bold} italic={expect_italic}: {:?}",
            attrs.style
        );
    }
}

#[test]
fn screenplay_page_break_map_boundaries_and_worker_paper_size() {
    use folio_core::{DocIndexSubscriber, DocumentIndexHub, SharedDocument};
    use folio_typo::ScreenplayPaginationWorker;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    // Pure prose doc with A4 paper preserves PaperSize::A4 and is_empty() == true.
    let prose = DocumentBuffer::from_markdown("Just prose.");
    let a4_opts = ScreenplayPdfOptions {
        paper: PaperSize::A4,
        ..ScreenplayPdfOptions::default()
    };
    let empty_map = compute_screenplay_page_breaks(&prose.snapshot(), &a4_opts);
    assert!(empty_map.is_empty());
    assert_eq!(empty_map.paper, PaperSize::A4);

    // Single-page screenplay has 0 anchors but 1 run -> is_empty() must be false.
    let short_script = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. LAB - DAY"),
        BlockData::script(ScriptElementKind::Action, "Brief beat."),
    ]);
    let short_map = compute_screenplay_page_breaks(&short_script.snapshot(), &a4_opts);
    assert!(!short_map.is_empty());
    assert!(short_map.anchors.is_empty());
    assert_eq!(short_map.runs.len(), 1);
    assert!(short_map.contains_block_in_run(0));
    assert!(short_map.contains_block_in_run(1));
    assert!(
        !short_map.contains_block_in_run(2),
        "run_end is exclusive in contains_block_in_run"
    );

    // Multi-page script verifies anchors_in_range exact inclusive-start / exclusive-end bounds.
    let mut long_blocks = vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. CORRIDOR - NIGHT",
    )];
    for i in 0..40 {
        long_blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Action beat {i} walks steadily down the long concrete tunnel."),
        ));
    }
    let long_doc = DocumentBuffer::from_blocks(long_blocks);
    let long_map = compute_screenplay_page_breaks(&long_doc.snapshot(), &ScreenplayPdfOptions::default());
    let first_anchor = long_map.anchors[0];
    assert_eq!(
        long_map.anchors_in_range(first_anchor.block_idx..(first_anchor.block_idx + 1)),
        &[first_anchor]
    );
    assert!(
        long_map
            .anchors_in_range(0..first_anchor.block_idx)
            .is_empty(),
        "range ending at first_anchor.block_idx is exclusive"
    );

    // Worker honors set_paper_size(PaperSize::A4) and publishes PaperSize::A4 map.
    let worker = Arc::new(ScreenplayPaginationWorker::spawn());
    assert_eq!(worker.paper_size(), PaperSize::UsLetter);
    worker.set_paper_size(PaperSize::A4);
    assert_eq!(worker.paper_size(), PaperSize::A4);

    let published = Arc::new(Mutex::new(None));
    let published_cb = Arc::clone(&published);
    worker.set_on_published(Arc::new(move |_doc_id, _ver, paper, map| {
        *published_cb.lock().unwrap() = Some((paper, map));
    }));
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);
    let shared = SharedDocument::new(42, long_doc, Arc::clone(&hub));
    hub.activate_document(42, shared.snapshot(), 0..20);
    let deadline = Instant::now() + Duration::from_secs(5);
    while (worker.has_pending_work() || published.lock().unwrap().is_none())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (pub_paper, pub_map) = published
        .lock()
        .unwrap()
        .clone()
        .expect("worker must publish A4 pagination map");
    assert_eq!(pub_paper, PaperSize::A4);
    assert_eq!(pub_map.paper, PaperSize::A4);
    assert_eq!(*pub_map, compute_screenplay_page_breaks(&shared.snapshot(), &a4_opts));
}

#[test]
fn screenplay_pdf_encodes_winansi_underlines_title_meta_and_embedded_font_descriptor() {
    let meta = DocumentMetadata {
        title: "HARBOR".into(),
        author: "A. Writer".into(),
        draft: "Rev 2".into(),
        date: "Dec 12".into(),
        ..DocumentMetadata::default()
    };

    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::DocumentMetadata(Box::new(meta)),
        BlockData::Heading {
            level: 1,
            text: "Prose Heading Fallback".into(),
        },
        BlockData::script(
            ScriptElementKind::Action,
            "Path C:\\a (b) \u{2018}q\u{2019} \u{2013} \u{2026} caf\u{00E9}",
        ),
        BlockData::script(
            ScriptElementKind::Action,
            "**Bold** _under_ *ital* plain",
        ),
    ]);
    // Add enough action lines for 2 body pages so `/Kids` multi-page object IDs are verified.
    for i in 0..32 {
        let _ = doc.insert_block(
            doc.block_count(),
            BlockData::script(
                ScriptElementKind::Action,
                format!("Extra beat {i} pushes screenplay cleanly across page two."),
            ),
            folio_core::DocPos::ZERO,
        );
    }

    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    let out = export_screenplay_pdf_with_fonts(
        &doc,
        &ScreenplayPdfOptions::default(),
        Some(&courier),
    );
    let parsed = verify_and_parse_pdf(&out.bytes);
    assert!(out.has_title_page);
    assert!(out.page_count >= 3);

    // 1. Title page draft + date right-aligned at y = 84.00 and y = 72.00.
    let title_stream = &parsed.page_streams[0];
    assert!(title_stream.contains("84.00 Tm\n(Rev 2) Tj"), "{title_stream}");
    assert!(title_stream.contains("72.00 Tm\n(Dec 12) Tj"), "{title_stream}");

    // 2. Prose heading fallback, WinAnsi escapes, and exact underline coords.
    let body1 = &parsed.page_streams[1];
    assert!(body1.contains("PROSE HEADING FALLBACK"), "{body1}");
    assert!(body1.contains("C:\\\\a \\(b\\) \\221q\\222 \\226 \\205 caf\\351"), "{body1}");
    // **Bold** (4 chars * 7.2 = 28.8 -> 108 + 28.8 = 136.8), " " (+7.2 = 144.0), "_under_" (5 chars * 7.2 = 36.0 -> 180.0).
    assert!(body1.contains("1 0 0 1 108.00 "), "{body1}");
    assert!(body1.contains("1 0 0 1 144.00 "), "{body1}");
    assert!(body1.contains("1 0 0 1 180.00 "), "{body1}");
    // Underline stroke must cover only "_under_" (144.00 .. 180.00) at baseline - 1.8.
    let under_line_y: f32 = body1
        .lines()
        .find_map(|l| {
            let rest = l.strip_prefix("1 0 0 1 144.00 ")?;
            rest.strip_suffix(" Tm")?.parse::<f32>().ok()
        })
        .expect("find Tm for underlined segment");
    let expected_stroke = format!(
        "144.00 {:.2} m 180.00 {:.2} l S",
        under_line_y - 1.8,
        under_line_y - 1.8
    );
    assert!(body1.contains(&expected_stroke), "missing `{expected_stroke}` in:\n{body1}");
    assert_eq!(
        body1.matches(" l S").count(),
        1,
        "only the underlined segment should emit an underline stroke"
    );

    // 3. Embedded FontDescriptor flags (35 upright, 99 italic), scaled metrics, and 224-entry /Widths.
    assert!(parsed.raw.contains("/FontName /CourierPrime /Flags 35 "), "missing upright Flags 35");
    assert!(parsed.raw.contains("/FontName /CourierPrime-Italic /Flags 99 "), "missing italic Flags 99");
    let widths_start = parsed.raw.find("/Widths [").expect("/Widths array") + "/Widths [".len();
    let widths_end = widths_start + parsed.raw[widths_start..].find(']').expect("closing ]");
    let widths: Vec<&str> = parsed.raw[widths_start..widths_end].split_whitespace().collect();
    assert_eq!(widths.len(), 224, "WinAnsi 32..=255 must emit 224 widths");
    assert!(widths.iter().all(|&w| w == "600"));
    for key in ["/Ascent ", "/Descent ", "/CapHeight "] {
        let pos = parsed.raw.find(key).unwrap() + key.len();
        let val: i32 = parsed.raw[pos..]
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .expect("integer PDF font metric");
        match key {
            "/Ascent " => assert!((500..=1100).contains(&val), "unexpected Ascent {val}"),
            "/Descent " => assert!((-500..=-100).contains(&val), "unexpected Descent {val}"),
            _ => assert!((400..=900).contains(&val), "unexpected CapHeight {val}"),
        }
    }

    // 4. `/Pages /Kids` entries must match every `/Type /Page` object ID.
    let kids_start = parsed.raw.find("/Kids [ ").expect("/Kids array") + "/Kids [ ".len();
    let kids_end = kids_start + parsed.raw[kids_start..].find(']').expect("closing ]");
    let kid_ids: Vec<usize> = parsed.raw[kids_start..kids_end]
        .split(" 0 R")
        .filter_map(|s| s.trim().parse::<usize>().ok())
        .collect();
    assert_eq!(kid_ids.len(), out.page_count);
    for id in kid_ids {
        let needle = format!("{id} 0 obj\n<< /Type /Page ");
        assert!(
            parsed.raw.contains(&needle),
            "/Kids referenced non-page object {id}"
        );
    }
}

#[test]
fn screenplay_worker_suppresses_empty_prose_publishes_and_deduplicates_unchanged_maps() {
    use folio_core::{DocIndexSubscriber, DocPos, DocumentIndexHub, EditOrigin, SharedDocument};
    use folio_typo::ScreenplayPaginationWorker;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let worker = Arc::new(ScreenplayPaginationWorker::spawn());
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let (tx, rx) = std::sync::mpsc::channel();
    worker.set_on_published(Arc::new(move |doc_id, ver, _paper, map| {
        let _ = tx.send((doc_id, ver, map));
    }));

    let wait_settled = |w: &ScreenplayPaginationWorker| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while w.has_pending_work() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!w.has_pending_work(), "screenplay worker did not settle");
    };

    // Prose-only document and prose edits must never publish empty page-break maps.
    let shared = SharedDocument::new(
        42,
        DocumentBuffer::from_markdown("Pure prose paragraph."),
        Arc::clone(&hub),
    );
    hub.activate_document(42, shared.snapshot(), 0..1);
    wait_settled(&worker);
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 4), " calm");
    });
    wait_settled(&worker);
    assert!(
        rx.try_recv().is_err(),
        "prose-only edits must not emit empty screenplay page-break maps"
    );

    // A short single-page screenplay (non-empty runs, empty page-break anchors) must publish once.
    shared.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_block(
            1,
            BlockData::script(ScriptElementKind::Action, "A lantern flickers."),
            DocPos::new(1, 0),
        );
    });
    let (doc_id, _ver, map) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("single-page screenplay must publish its non-empty run map");
    assert_eq!(doc_id, 42);
    assert_eq!(map.runs.len(), 1);
    assert!(map.anchors.is_empty());
    wait_settled(&worker);

    // Editing prose without changing screenplay runs/anchors must not re-publish an identical map.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 0), "More ");
    });
    wait_settled(&worker);
    assert!(
        rx.try_recv().is_err(),
        "unchanged screenplay page-break map must not re-publish"
    );

    // Deleting the screenplay block must publish one clearing map; further prose edits stay silent.
    shared.edit(EditOrigin::User, |doc| {
        let _ = doc.delete_block(1, DocPos::new(0, 0));
    });
    let (_doc_id, _ver, cleared) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("removing last screenplay block must publish one clearing map");
    assert!(cleared.runs.is_empty() && cleared.anchors.is_empty());
    wait_settled(&worker);

    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 0), "Again ");
    });
    wait_settled(&worker);
    assert!(
        rx.try_recv().is_err(),
        "subsequent prose edit after clearing must stay silent"
    );
}

#[test]
fn screenplay_worker_forget_doc_evicts_last_published_state() {
    use folio_core::{DocIndexSubscriber, DocumentIndexHub, SharedDocument};
    use folio_typo::ScreenplayPaginationWorker;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    let worker = Arc::new(ScreenplayPaginationWorker::spawn());
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let (tx, rx) = std::sync::mpsc::channel();
    worker.set_on_published(Arc::new(move |doc_id, ver, _paper, map| {
        let _ = tx.send((doc_id, ver, map));
    }));

    let wait_settled = |w: &ScreenplayPaginationWorker| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while w.has_pending_work() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!w.has_pending_work(), "screenplay worker did not settle");
    };

    let mut buf = DocumentBuffer::from_markdown("");
    let _ = buf.insert_block(
        0,
        BlockData::script(ScriptElementKind::Action, "Rain taps the glass."),
        folio_core::DocPos::ZERO,
    );
    let shared = SharedDocument::new(77, buf, Arc::clone(&hub));
    hub.activate_document(77, shared.snapshot(), 0..1);
    let (doc_id, _ver, map1) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("initial screenplay activation must publish");
    assert_eq!(doc_id, 77);
    assert_eq!(map1.runs.len(), 1);
    wait_settled(&worker);

    // Re-activating the exact same document without forgetting is deduplicated.
    hub.activate_document(77, shared.snapshot(), 0..1);
    wait_settled(&worker);
    assert!(rx.try_recv().is_err());

    // After forget_doc(77), last_published is evicted so re-submitting the same doc_id and map
    // publishes again.
    worker.forget_doc(77);
    wait_settled(&worker);
    hub.activate_document(77, shared.snapshot(), 0..1);
    let (doc_id2, _ver2, map2) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("re-submitting after forget_doc must publish again");
    assert_eq!(doc_id2, 77);
    assert_eq!(map2.runs.len(), 1);
    wait_settled(&worker);
}
