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
/// every page's content stream text (inflating `/FlateDecode` streams), `/ToUnicode` maps,
/// and any embedded `/FontFile2` streams.
struct ParsedPdf {
    page_streams: Vec<String>,
    page_streams_compressed: Vec<bool>,
    media_boxes: Vec<String>,
    font_file2_streams: Vec<(usize, Vec<u8>)>,
    to_unicode_by_font: std::collections::HashMap<String, std::collections::HashMap<u16, String>>,
    raw: String,
}

fn parse_object_stream_bytes<'a>(obj_bytes: &'a [u8], obj_str: &str) -> (&'a [u8], bool) {
    let l_pos = obj_str.find("/Length ").expect("missing /Length");
    let stream_len: usize = obj_str[l_pos + "/Length ".len()..]
        .split_whitespace()
        .next()
        .expect("missing /Length value")
        .parse()
        .expect("invalid /Length value");
    let marker = b"stream\n";
    let s_pos = obj_bytes
        .windows(marker.len())
        .position(|w| w == marker)
        .expect("missing stream keyword")
        + marker.len();
    let slice = &obj_bytes[s_pos..s_pos + stream_len];
    assert_eq!(
        &obj_bytes[s_pos + stream_len..s_pos + stream_len + b"\nendstream".len()],
        b"\nendstream",
        "/Length must match exact stream byte count"
    );
    let flate = obj_str[..s_pos].contains("/Filter /FlateDecode");
    (slice, flate)
}

fn inflate_flate(data: &[u8]) -> Vec<u8> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .expect("FlateDecode stream must inflate cleanly");
    out
}

fn parse_tounicode_cmap(cmap: &str) -> std::collections::HashMap<u16, String> {
    let mut map = std::collections::HashMap::new();
    let mut in_bfchar = false;
    for line in cmap.lines() {
        let t = line.trim();
        if t.ends_with("beginbfchar") {
            in_bfchar = true;
            continue;
        }
        if t == "endbfchar" {
            in_bfchar = false;
            continue;
        }
        if !in_bfchar {
            continue;
        }
        let parts: Vec<&str> = t.split_whitespace().collect();
        if parts.len() == 2
            && let (Some(src), Some(dst)) = (
                parts[0].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
                parts[1].strip_prefix('<').and_then(|s| s.strip_suffix('>')),
            )
            && let Ok(gid) = u16::from_str_radix(src, 16)
        {
            let mut units = Vec::new();
            for chunk in dst.as_bytes().as_chunks::<4>().0 {
                if let Ok(hex_str) = std::str::from_utf8(chunk)
                    && let Ok(u) = u16::from_str_radix(hex_str, 16)
                {
                    units.push(u);
                }
            }
            if let Ok(decoded) = String::from_utf16(&units) {
                map.insert(gid, decoded);
            }
        }
    }
    map
}

fn decode_pdf_stream_unicode(parsed: &ParsedPdf, page_idx: usize) -> String {
    let stream = &parsed.page_streams[page_idx];
    let mut cur_font = String::from("/F1");
    let mut lines = Vec::new();
    for line in stream.lines() {
        let t = line.trim();
        if t.starts_with("/F") && t.ends_with(" Tf") {
            if let Some(fname) = t.split_whitespace().next() {
                cur_font = fname.to_owned();
            }
            continue;
        }
        if let Some(open) = t.find('<')
            && let Some(close) = t.rfind("> Tj")
            && open < close
        {
            let hex_str = &t[open + 1..close];
            let cmap = parsed.to_unicode_by_font.get(&cur_font);
            let mut decoded = String::new();
            for chunk in hex_str.as_bytes().as_chunks::<4>().0 {
                let s = std::str::from_utf8(chunk).unwrap();
                let gid = u16::from_str_radix(s, 16).unwrap();
                if let Some(ch_str) = cmap.and_then(|m| m.get(&gid)) {
                    decoded.push_str(ch_str);
                } else {
                    decoded.push('\u{FFFD}');
                }
            }
            lines.push(decoded);
        } else if let Some(open) = t.find('(')
            && let Some(close) = t.rfind(") Tj")
            && open < close
        {
            lines.push(
                t[open + 1..close]
                    .replace("\\(", "(")
                    .replace("\\)", ")")
                    .replace("\\\\", "\\"),
            );
        }
    }
    lines.join("\n")
}

fn extract_page_font_resources(
    obj_str: &str,
    font_res_obj_ids: &mut std::collections::HashMap<String, usize>,
) {
    let Some(f_pos) = obj_str.find("/Font << ") else {
        return;
    };
    let Some(f_end) = obj_str[f_pos + 9..].find(">>") else {
        return;
    };
    let tokens: Vec<&str> = obj_str[f_pos + 9..f_pos + 9 + f_end]
        .split_whitespace()
        .collect();
    for &[name, id_s, gen_s, r_s] in tokens.as_chunks::<4>().0 {
        if name.starts_with("/F")
            && gen_s == "0"
            && r_s == "R"
            && let Ok(fid) = id_s.parse::<usize>()
        {
            font_res_obj_ids.insert(name.to_owned(), fid);
        }
    }
}

fn extract_tounicode_maps(
    bytes: &[u8],
    offsets: &[usize],
    xref_offset: usize,
    font_res_obj_ids: &std::collections::HashMap<String, usize>,
) -> std::collections::HashMap<String, std::collections::HashMap<u16, String>> {
    let obj_slice = |id: usize| -> &[u8] {
        let off = offsets[id];
        let end = offsets
            .get(id + 1)
            .copied()
            .unwrap_or(xref_offset)
            .min(bytes.len());
        &bytes[off..end]
    };
    let mut to_unicode_by_font = std::collections::HashMap::new();
    for (fname, &fid) in font_res_obj_ids {
        let f_str = String::from_utf8_lossy(obj_slice(fid));
        let Some(tu_pos) = f_str.find("/ToUnicode ") else {
            continue;
        };
        let Some(tu_id) = f_str[tu_pos + "/ToUnicode ".len()..]
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<usize>().ok())
        else {
            continue;
        };
        let tu_bytes = obj_slice(tu_id);
        let tu_str = String::from_utf8_lossy(tu_bytes);
        let (raw_cmap, flate) = parse_object_stream_bytes(tu_bytes, &tu_str);
        let cmap_text = if flate {
            String::from_utf8_lossy(&inflate_flate(raw_cmap)).into_owned()
        } else {
            String::from_utf8_lossy(raw_cmap).into_owned()
        };
        to_unicode_by_font.insert(fname.clone(), parse_tounicode_cmap(&cmap_text));
    }
    to_unicode_by_font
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

    let obj_slice = |id: usize| -> &[u8] {
        let off = offsets[id];
        let end = offsets
            .get(id + 1)
            .copied()
            .unwrap_or(xref_offset)
            .min(bytes.len());
        &bytes[off..end]
    };

    let mut content_ids = Vec::new();
    let mut media_boxes = Vec::new();
    let mut font_file2_streams = Vec::new();
    let mut font_res_obj_ids = std::collections::HashMap::new();
    for idx in 1..offsets.len() {
        let obj_bytes = obj_slice(idx);
        let obj_str = String::from_utf8_lossy(obj_bytes);
        if obj_str.contains("/Type /Page\n") || obj_str.contains("/Type /Page ") {
            if let Some(mb_start) = obj_str.find("/MediaBox [")
                && let Some(mb_end) = obj_str[mb_start..].find(']')
            {
                media_boxes.push(obj_str[mb_start..mb_start + mb_end + 1].to_owned());
            }
            extract_page_font_resources(&obj_str, &mut font_res_obj_ids);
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
            let (stream_slice, _flate) = parse_object_stream_bytes(obj_bytes, &obj_str);
            font_file2_streams.push((length1, stream_slice.to_vec()));
        }
    }

    let to_unicode_by_font =
        extract_tounicode_maps(bytes, &offsets, xref_offset, &font_res_obj_ids);

    let mut page_streams = Vec::with_capacity(content_ids.len());
    let mut page_streams_compressed = Vec::with_capacity(content_ids.len());
    for cid in content_ids {
        let obj_bytes = obj_slice(cid);
        let obj_str = String::from_utf8_lossy(obj_bytes);
        let (stream_slice, flate) = parse_object_stream_bytes(obj_bytes, &obj_str);
        page_streams_compressed.push(flate);
        if flate {
            page_streams.push(String::from_utf8_lossy(&inflate_flate(stream_slice)).into_owned());
        } else {
            page_streams.push(String::from_utf8_lossy(stream_slice).into_owned());
        }
    }

    ParsedPdf {
        page_streams,
        page_streams_compressed,
        media_boxes,
        font_file2_streams,
        to_unicode_by_font,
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
            "Spoken line long enough to wrap neatly onto two lines.",
        ));
        let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(b), &opts);
        let p = verify_and_parse_pdf(&out.bytes);
        let p1_text = page_joined_text(&p.page_streams[0]);
        assert_eq!(
            p1_text.contains("INT. DIALTEST - DAY"),
            exp_on_p1,
            "SceneHeading+Dialogue at row {rows}"
        );
        assert_eq!(
            p1_text.contains("MARA"),
            exp_on_p1,
            "SceneHeading+Dialogue must keep MARA on the same page as SceneHeading at row {rows}"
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

    // 4. Mid-turn Parenthetical must NEVER be stranded at bottom of page 1:
    // 4a. Turn = [Char, D1, D2, (beat), D3, D4] (6 lines) at row 49 (avail = 5 -> max_split = 4):
    // split_at = 4 has prev = (beat) (Parenthetical -> forbidden!), so it backs up to split_at = 3
    // (before (beat), with 2 dialogue lines before and 2 after): clean split keeping (beat) on p2!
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
    let p_p1 = page_joined_text(&p_p.page_streams[0]);
    let p_p2 = page_joined_text(&p_p.page_streams[1]);
    assert!(p_p1.contains("MARA") && p_p1.contains("Two.") && p_p1.contains("(MORE)"));
    assert!(!p_p1.contains("(beat)"), "Parenthetical must never be stranded before (MORE)");
    assert!(p_p2.contains("MARA (CONT'D)") && p_p2.contains("(beat)") && p_p2.contains("Three."));

    // 4b. Turn = [Char, D1, (beat), D2, D3] at row 50 (avail = 4 -> max_split = 3):
    // split_at = 3 has prev = (beat) (forbidden) and split_at = 2 has dial_before = 1 (< 2),
    // so whole turn moves cleanly to p2!
    let mut b_paren_whole = fill_rows_with_beats(50);
    b_paren_whole.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    b_paren_whole.push(BlockData::script(ScriptElementKind::Dialogue, "One."));
    b_paren_whole.push(BlockData::script(ScriptElementKind::Parenthetical, "(beat)"));
    b_paren_whole.push(BlockData::script(ScriptElementKind::Dialogue, "Two."));
    b_paren_whole.push(BlockData::script(ScriptElementKind::Dialogue, "Three."));
    let out_pw = export_screenplay_pdf(&DocumentBuffer::from_blocks(b_paren_whole), &opts);
    assert_eq!(out_pw.page_count, 2);
    let p_pw = verify_and_parse_pdf(&out_pw.bytes);
    assert!(
        !page_joined_text(&p_pw.page_streams[0]).contains("MARA"),
        "turn with only 1 dialogue line before Parenthetical must move whole to p2"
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
    assert!(parsed.raw.contains("/Subtype /Type0"));
    assert!(parsed.raw.contains("/Subtype /CIDFontType2"));
    assert!(parsed.raw.contains("+CourierPrime "));
    assert!(parsed.raw.contains("+CourierPrime-Bold "));
    assert!(!parsed.raw.contains("CourierPrime-Italic"));
    assert!(!parsed.raw.contains("CourierPrime-BoldItalic"));
    assert!(!parsed.raw.contains("/BaseFont /Courier "));
    assert!(parsed.raw.contains("/Encoding /Identity-H"));
    assert!(parsed.raw.contains("/CIDToGIDMap /Identity"));
    assert!(parsed.raw.contains("/DW 600"));
    assert!(parsed.raw.contains("/ToUnicode "));
    assert!(parsed.raw.contains("/FontDescriptor "));
    assert!(parsed.raw.contains("/FontFile2 "));
    assert!(parsed.raw.contains("/Filter /FlateDecode"));
    assert!(parsed.page_streams_compressed.iter().all(|&c| c));
    assert_eq!(
        parsed.font_file2_streams.len(),
        2,
        "only Regular and Bold subsetted TTF streams should be embedded"
    );

    // Decompress each /FontFile2 stream and verify it is a valid, smaller subsetted TTF.
    let expected_faces = [
        courier.regular.as_ref().unwrap().as_slice(),
        courier.bold.as_ref().unwrap().as_slice(),
    ];
    for ((length1, compressed), full_ttf) in parsed
        .font_file2_streams
        .iter()
        .zip(expected_faces.iter())
    {
        let inflated = inflate_flate(compressed);
        assert_eq!(*length1, inflated.len());
        assert!(skrifa::FontRef::new(&inflated).is_ok());
        assert!(
            inflated.len() < full_ttf.len(),
            "subsetted TTF ({} bytes) must be smaller than full TTF ({} bytes)",
            inflated.len(),
            full_ttf.len()
        );
    }

    // Verify smart quotes & em-dash round-trip verbatim through the embedded /ToUnicode CMap.
    let decoded0 = decode_pdf_stream_unicode(&parsed, 0);
    assert!(decoded0.contains("\u{201C}Wait\u{201D}"), "{decoded0}");
    assert!(decoded0.contains("\u{2014}"), "{decoded0}");
    assert!(decoded0.contains("Mara\u{2019}s"), "{decoded0}");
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
    assert!(parsed_all.raw.contains("+CourierPrime "));
    assert!(parsed_all.raw.contains("+CourierPrime-Bold "));
    assert!(parsed_all.raw.contains("+CourierPrime-Italic "));
    assert!(parsed_all.raw.contains("+CourierPrime-BoldItalic "));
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
                .find(|l| {
                    l.split_whitespace()
                        .next()
                        .is_some_and(|col| col == name || col.ends_with(&format!("+{name}")))
                })
                .unwrap_or_else(|| panic!("missing {name} in pdffonts output:\n{stdout}"));
            let cols: Vec<&str> = line.split_whitespace().collect();
            // Columns: name "CID" "TrueType" Identity-H emb(yes) sub(yes) uni(yes) object ID
            assert_eq!(cols.get(1).copied(), Some("CID"), "line: {line}");
            assert_eq!(cols.get(2).copied(), Some("TrueType"), "line: {line}");
            assert_eq!(cols.get(3).copied(), Some("Identity-H"), "line: {line}");
            assert_eq!(cols.get(4).copied(), Some("yes"), "emb must be yes: {line}");
            assert_eq!(cols.get(5).copied(), Some("yes"), "sub must be yes: {line}");
            assert_eq!(cols.get(6).copied(), Some("yes"), "uni must be yes: {line}");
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

        // Verify pagination invariants across every exported page:
        // 1. Every body line fits inside the right margin (including A4).
        // 2. No non-final page ends with an orphaned SceneHeading.
        // 3. No body page >= 2 starts with an orphaned CUT TO: (unless preceded by another Transition).
        let pdf = export_screenplay_pdf(&doc, &opts);
        let parsed = verify_and_parse_pdf(&pdf.bytes);
        let (page_w, page_h) = opts.paper.dimensions_pt();
        let right_edge = page_w - 72.0;
        let max_body_y = page_h - 60.0;
        let last_page_idx = parsed.page_streams.len().saturating_sub(1);
        let mut prev_page_ended_with_transition = false;
        for (p_idx, stream) in parsed.page_streams.iter().enumerate() {
            let body: Vec<_> = extract_positioned_text(stream)
                .into_iter()
                .filter(|(_, y, _)| *y <= max_body_y)
                .collect();
            for (x, _, text) in &body {
                let line_right = x + (text.chars().count() as f32) * 7.2;
                proptest::prop_assert!(
                    line_right <= right_edge + 0.05,
                    "page {} line overflowed right margin ({right_edge}): x={x}, right={line_right}, text={text:?}",
                    p_idx + 1
                );
            }
            if p_idx < last_page_idx && let Some((_, _, last_text)) = body.last() {
                proptest::prop_assert!(
                    !SCENES.contains(&last_text.as_str()),
                    "page {} ended with orphaned SceneHeading {:?}",
                    p_idx + 1,
                    last_text
                );
            }
            if p_idx > 0
                && !prev_page_ended_with_transition
                && let Some((_, _, first_text)) = body.first()
            {
                proptest::prop_assert!(
                    first_text != "CUT TO:",
                    "page {} started with orphaned Transition CUT TO:",
                    p_idx + 1
                );
            }
            prev_page_ended_with_transition = body
                .last()
                .is_some_and(|(_, _, t)| t.as_str() == "CUT TO:");
        }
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

fn assert_embedded_font_descriptor_and_kids(parsed: &ParsedPdf, page_count: usize) {
    // 3. Embedded FontDescriptor flags (35 upright, 99 italic), scaled metrics, and /DW 600.
    assert!(parsed.raw.contains("+CourierPrime /Flags 35 "), "missing upright Flags 35");
    assert!(parsed.raw.contains("+CourierPrime-Italic /Flags 99 "), "missing italic Flags 99");
    assert!(parsed.raw.contains("/DW 600"), "CIDFontType2 must declare /DW 600");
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
    assert_eq!(kid_ids.len(), page_count);
    for id in kid_ids {
        let needle = format!("{id} 0 obj\n<< /Type /Page ");
        assert!(
            parsed.raw.contains(&needle),
            "/Kids referenced non-page object {id}"
        );
    }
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

    // Standard-14 WinAnsi escaping verification on the exact same document.
    let std14_out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    let parsed_std14 = verify_and_parse_pdf(&std14_out.bytes);
    let std14_title = &parsed_std14.page_streams[0];
    assert!(std14_title.contains("84.00 Tm\n(Rev 2) Tj"), "{std14_title}");
    assert!(std14_title.contains("72.00 Tm\n(Dec 12) Tj"), "{std14_title}");
    let std14_body1 = &parsed_std14.page_streams[1];
    assert!(std14_body1.contains("PROSE HEADING FALLBACK"), "{std14_body1}");
    assert!(
        std14_body1.contains("C:\\\\a \\(b\\) \\221q\\222 \\226 \\205 caf\\351"),
        "{std14_body1}"
    );

    // Embedded Type0 TrueType verification: Unicode /ToUnicode round-trip, underlines,
    // FontDescriptor flags/metrics, /DW 600, and /Pages /Kids object IDs.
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
    assert!(title_stream.contains("84.00 Tm\n<"), "{title_stream}");
    assert!(title_stream.contains("72.00 Tm\n<"), "{title_stream}");
    let title_decoded = decode_pdf_stream_unicode(&parsed, 0);
    assert!(title_decoded.contains("Rev 2"), "{title_decoded}");
    assert!(title_decoded.contains("Dec 12"), "{title_decoded}");

    // 2. Prose heading fallback, Unicode round-trip, and exact underline coords.
    let body1 = &parsed.page_streams[1];
    let body1_decoded = decode_pdf_stream_unicode(&parsed, 1);
    assert!(body1_decoded.contains("PROSE HEADING FALLBACK"), "{body1_decoded}");
    assert!(
        body1_decoded.contains("Path C:\\a (b) \u{2018}q\u{2019} \u{2013} \u{2026} caf\u{00E9}"),
        "{body1_decoded}"
    );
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

    assert_embedded_font_descriptor_and_kids(&parsed, out.page_count);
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

fn build_minimal_cff_otf_bytes() -> Vec<u8> {
    // Valid OTTO OpenType CFF container with head, hhea, maxp, OS/2, and CFF tables (NO glyf).
    let mut head = vec![0u8; 54];
    head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes()); // magicNumber
    head[18..20].copy_from_slice(&1000u16.to_be_bytes()); // unitsPerEm
    head[36..38].copy_from_slice(&0i16.to_be_bytes()); // xMin
    head[38..40].copy_from_slice(&(-200i16).to_be_bytes()); // yMin
    head[40..42].copy_from_slice(&600i16.to_be_bytes()); // xMax
    head[42..44].copy_from_slice(&800i16.to_be_bytes()); // yMax

    let mut hhea = vec![0u8; 36];
    hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
    hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
    hhea[34..36].copy_from_slice(&1u16.to_be_bytes());

    let mut maxp = vec![0u8; 6];
    maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes()); // CFF maxp v0.5
    maxp[4..6].copy_from_slice(&1u16.to_be_bytes());

    let cff = vec![1u8, 0, 4, 1]; // minimal CFF header

    let tables: [([u8; 4], Vec<u8>); 4] = [
        (*b"CFF ", cff),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"maxp", maxp),
    ];

    let num_tables = tables.len() as u16;
    let mut out = Vec::new();
    out.extend_from_slice(b"OTTO");
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&64u16.to_be_bytes()); // searchRange
    out.extend_from_slice(&2u16.to_be_bytes()); // entrySelector
    out.extend_from_slice(&0u16.to_be_bytes()); // rangeShift

    let mut offset = 12 + tables.len() * 16;
    for (tag, data) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }
    assert!(
        skrifa::FontRef::new(&out).is_ok(),
        "synthetic CFF OTF must parse cleanly with skrifa"
    );
    out
}

#[test]
fn typo14_scene_heading_never_orphans_before_3line_action_dialogue_dual_or_chained_shot() {
    let opts = ScreenplayPdfOptions::default();

    // 1. SceneHeading at row 49 + 3-line Action (cannot split since len < 4):
    // SceneHeading must move together with the 3-line Action onto page 2.
    let three_line_action = "\
Alpha line one takes fifty-five characters to fill line one. \
Bravo line two takes fifty-five characters to fill line two. \
Charlie three finishes the three-line action block cleanly.";
    let mut b1 = fill_rows_with_beats(49);
    b1.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. THREE-LINE ACTION - DAY",
    ));
    b1.push(BlockData::script(
        ScriptElementKind::Action,
        three_line_action,
    ));
    let out1 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b1), &opts);
    assert_eq!(out1.page_count, 2);
    let p1 = verify_and_parse_pdf(&out1.bytes);
    assert!(
        !page_joined_text(&p1.page_streams[0]).contains("INT. THREE-LINE ACTION - DAY"),
        "SceneHeading must not orphan at page 1 bottom before a 3-line Action"
    );
    assert!(page_joined_text(&p1.page_streams[1]).contains("INT. THREE-LINE ACTION - DAY"));
    assert!(page_joined_text(&p1.page_streams[1]).contains("Alpha line one"));

    // 2. SceneHeading at row 48 + DialogueTurn with 1 Char + 3 Dialogue lines (4 lines, unbreakable):
    let mut b2 = fill_rows_with_beats(48);
    b2.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. THREE-LINE DIALOGUE - DAY",
    ));
    b2.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    for k in 1..=3 {
        b2.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Spoken line {k}."),
        ));
    }
    let out2 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b2), &opts);
    assert_eq!(out2.page_count, 2);
    let p2 = verify_and_parse_pdf(&out2.bytes);
    assert!(
        !page_joined_text(&p2.page_streams[0]).contains("INT. THREE-LINE DIALOGUE - DAY"),
        "SceneHeading must not orphan before a 3-line DialogueTurn"
    );
    assert!(page_joined_text(&p2.page_streams[1]).contains("INT. THREE-LINE DIALOGUE - DAY"));
    assert!(page_joined_text(&p2.page_streams[1]).contains("MARA"));

    // 3. SceneHeading at row 48 + DialogueTurn with 1 Char + 5 Dialogue lines (needs avail >= 4 for split):
    // Row 48 + 2 lead + 1 heading + 1 blank = row 52 -> avail = 3 < 4 -> must push to page 2.
    let mut b3 = fill_rows_with_beats(48);
    b3.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. FIVE-LINE DIALOGUE - DAY",
    ));
    b3.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    for k in 1..=5 {
        b3.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Longer line {k}."),
        ));
    }
    let out3 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b3), &opts);
    assert_eq!(out3.page_count, 2);
    let p3 = verify_and_parse_pdf(&out3.bytes);
    assert!(
        !page_joined_text(&p3.page_streams[0]).contains("INT. FIVE-LINE DIALOGUE - DAY"),
        "SceneHeading must not orphan before a 5-line DialogueTurn when avail < 4"
    );
    assert!(page_joined_text(&p3.page_streams[1]).contains("INT. FIVE-LINE DIALOGUE - DAY"));

    // 4. SceneHeading at row 48 + 5-line DualDialogue (never splits when row > 0):
    let mut b4 = fill_rows_with_beats(48);
    b4.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. TALL DUAL - DAY",
    ));
    b4.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    for k in 1..=4 {
        b4.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Left {k}."),
        ));
    }
    b4.push(BlockData::script_dual_character("ELIAS"));
    b4.push(BlockData::script(ScriptElementKind::Dialogue, "Right 1."));
    let out4 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b4), &opts);
    assert_eq!(out4.page_count, 2);
    let p4 = verify_and_parse_pdf(&out4.bytes);
    assert!(
        !page_joined_text(&p4.page_streams[0]).contains("INT. TALL DUAL - DAY"),
        "SceneHeading must not orphan before a 5-line DualDialogue"
    );
    assert!(page_joined_text(&p4.page_streams[1]).contains("INT. TALL DUAL - DAY"));

    // 5. Chained SceneHeading -> Shot -> 2-line Action at row 48:
    // Needs 2 + 1 (SH) + 1 + 1 (Shot) + 1 + 2 (Action) = 8 -> 48 + 8 = 56 > 55 -> all three move to page 2!
    let mut b5 = fill_rows_with_beats(48);
    b5.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. CHAINED HEADING - DAY",
    ));
    b5.push(BlockData::script(
        ScriptElementKind::Shot,
        "ANGLE ON COMPASS",
    ));
    b5.push(BlockData::script(
        ScriptElementKind::Action,
        "This action paragraph is definitely long enough to wrap neatly onto two separate lines.",
    ));
    let out5 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b5), &opts);
    assert_eq!(out5.page_count, 2);
    let p5 = verify_and_parse_pdf(&out5.bytes);
    let p5_1 = page_joined_text(&p5.page_streams[0]);
    let p5_2 = page_joined_text(&p5.page_streams[1]);
    assert!(
        !p5_1.contains("INT. CHAINED HEADING - DAY") && !p5_1.contains("ANGLE ON COMPASS"),
        "chained SceneHeading + Shot must not split or orphan on page 1:\n{p5_1}"
    );
    assert!(p5_2.contains("INT. CHAINED HEADING - DAY"));
    assert!(p5_2.contains("ANGLE ON COMPASS"));
    assert!(p5_2.contains("This action paragraph"));
}

#[test]
fn typo14_transition_never_orphans_alone_at_page_top() {
    let opts = ScreenplayPdfOptions::default();

    // 1. Preceding single-line Action fills row 54 -> Transition must pull preceding beat onto page 2.
    let mut b1 = fill_rows_with_beats(54);
    b1.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    let out1 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b1), &opts);
    assert_eq!(out1.page_count, 2);
    let p1 = verify_and_parse_pdf(&out1.bytes);
    let p1_body2 = extract_body_positioned_text(&p1.page_streams[1]);
    assert!(
        p1_body2.first().is_some_and(|(_, _, t)| t.trim() != "CUT TO:"),
        "Transition must never orphan at row 0 of page 2; got page 2 body: {p1_body2:?}"
    );
    assert!(
        p1_body2.iter().any(|(_, _, t)| t.trim() == "CUT TO:"),
        "Transition must appear on page 2 below the carried beat"
    );

    // 2. 4-line Action ending exactly at row 55 followed by Transition:
    // Action must split 2 lines on page 1 + 2 lines on page 2 ahead of Transition.
    let four_line = "\
Alpha line one takes fifty-five characters to fill line one. \
Bravo line two takes fifty-five characters to fill line two. \
Charlie three takes fifty-five characters to fill line now. \
Delta line four finishes the four-line action block cleanly.";
    let mut b2 = fill_rows_with_beats(50);
    b2.push(BlockData::script(ScriptElementKind::Action, four_line));
    b2.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    let out2 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b2), &opts);
    assert_eq!(out2.page_count, 2);
    let p2 = verify_and_parse_pdf(&out2.bytes);
    let p2_body2 = extract_body_positioned_text(&p2.page_streams[1]);
    assert!(
        p2_body2.first().is_some_and(|(_, _, t)| t.contains("Charlie three")),
        "last 2 lines of preceding 4-line Action must precede Transition on page 2: {p2_body2:?}"
    );
    assert!(p2_body2.iter().any(|(_, _, t)| t.trim() == "CUT TO:"));

    // 3. DialogueTurn ending at row 55 followed by Transition:
    let mut b3 = fill_rows_with_beats(51);
    b3.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    b3.push(BlockData::script(ScriptElementKind::Dialogue, "Line one."));
    b3.push(BlockData::script(ScriptElementKind::Dialogue, "Line two."));
    b3.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    let out3 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b3), &opts);
    assert_eq!(out3.page_count, 2);
    let p3 = verify_and_parse_pdf(&out3.bytes);
    let p3_body2 = extract_body_positioned_text(&p3.page_streams[1]);
    assert!(
        p3_body2.first().is_some_and(|(_, _, t)| t.trim() == "MARA"),
        "DialogueTurn must move with Transition onto page 2 so CUT TO: is never orphaned: {p3_body2:?}"
    );
    assert!(p3_body2.iter().any(|(_, _, t)| t.trim() == "CUT TO:"));

    // 4. SceneHeading -> 2-line Action -> Transition at row 48:
    // Action (2 lines) + Transition (2 lines) won't fit after SceneHeading at row 48,
    // so SceneHeading must NOT orphan on page 1.
    let mut b4 = fill_rows_with_beats(48);
    b4.push(BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. BEFORE TRANSITION - DAY",
    ));
    b4.push(BlockData::script(
        ScriptElementKind::Action,
        "This action paragraph is definitely long enough to wrap neatly onto two separate lines.",
    ));
    b4.push(BlockData::script(ScriptElementKind::Transition, "CUT TO:"));
    let out4 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b4), &opts);
    assert_eq!(out4.page_count, 2);
    let p4 = verify_and_parse_pdf(&out4.bytes);
    assert!(
        !page_joined_text(&p4.page_streams[0]).contains("INT. BEFORE TRANSITION - DAY"),
        "SceneHeading must not orphan when its 2-line Action moves with a following Transition"
    );
    assert!(page_joined_text(&p4.page_streams[1]).contains("INT. BEFORE TRANSITION - DAY"));
}

#[test]
fn typo15_winansi_maps_all_27_0x80_to_0x9f_chars_and_normalizes_tabs_and_crlf() {
    let all_19_missing = "€ ‚ ƒ „ † ‡ ˆ ‰ Š ‹ Œ Ž • ˜ ™ š › œ Ÿ";
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::Action, all_19_missing),
        BlockData::script(ScriptElementKind::Action, "cœur €50\tindented\r\nsecond line"),
    ]);

    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    let parsed = verify_and_parse_pdf(&out.bytes);
    let stream = &parsed.page_streams[0];

    assert!(
        !stream.contains('?'),
        "none of the 19 Windows-1252 chars, tabs, or CR may turn into '?':\n{stream}"
    );
    for expected_escape in [
        "\\200", "\\202", "\\203", "\\204", "\\206", "\\207", "\\210", "\\211", "\\212", "\\213",
        "\\214", "\\216", "\\225", "\\230", "\\231", "\\232", "\\233", "\\234", "\\237",
    ] {
        assert!(
            stream.contains(expected_escape),
            "missing WinAnsi octal escape {expected_escape} in stream:\n{stream}"
        );
    }
    assert!(
        stream.contains("c\\234ur \\20050    indented"),
        "expected French ligature, Euro sign, and 4-space tab expansion in:\n{stream}"
    );
    assert!(stream.contains("second line"), "CRLF line break must preserve second line");
}

#[test]
fn typo15_embedded_truetype_uses_type0_unicode_cmap_subsetting_and_flate_streams() {
    let lib = FontLibrary::load_default();
    let courier = lib.courier_prime_pdf_fonts();
    assert!(!courier.is_empty());

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. CAFÉ ŁÓDŹ - NIGHT"),
        BlockData::script(
            ScriptElementKind::Action,
            "French cœur €50, Polish żółć, Czech Příliš, Turkish İstanbul ğş, Math ≠≤≥±, smart \u{201C}quotes\u{201D}.",
        ),
    ]);

    let out = export_screenplay_pdf_with_fonts(
        &doc,
        &ScreenplayPdfOptions::default(),
        Some(&courier),
    );
    let parsed = verify_and_parse_pdf(&out.bytes);

    assert!(parsed.raw.contains("/Subtype /Type0"), "embedded TTF must emit Type0 font");
    assert!(
        parsed.raw.contains("/Subtype /CIDFontType2"),
        "embedded TTF must emit CIDFontType2 descendant"
    );
    assert!(
        parsed.raw.contains("/Encoding /Identity-H"),
        "Type0 font must use /Identity-H encoding"
    );
    assert!(
        parsed.raw.contains("/CIDToGIDMap /Identity"),
        "CIDFontType2 must use /CIDToGIDMap /Identity"
    );
    assert!(parsed.raw.contains("/ToUnicode "), "Type0 font must include /ToUnicode CMap");
    assert!(
        parsed.page_streams_compressed.iter().all(|&c| c),
        "all page content streams must use /FlateDecode compression"
    );

    // Every embedded FontFile2 must be a valid subsetted TrueType font smaller than the full TTF.
    let full_regular_len = courier.regular.as_ref().unwrap().len();
    assert_eq!(parsed.font_file2_streams.len(), 2);
    for (length1, compressed) in &parsed.font_file2_streams {
        let inflated = inflate_flate(compressed);
        assert_eq!(*length1, inflated.len());
        assert!(
            skrifa::FontRef::new(&inflated).is_ok(),
            "subsetted FontFile2 stream must parse cleanly as TrueType"
        );
        assert!(
            inflated.len() < full_regular_len,
            "subsetted TTF ({} bytes) must be smaller than full TTF ({full_regular_len} bytes)",
            inflated.len()
        );
    }

    // Decoded Unicode via /ToUnicode CMap must preserve every Unicode character verbatim.
    let decoded = decode_pdf_stream_unicode(&parsed, 0);
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(collapsed.contains("INT. CAFÉ ŁÓDŹ - NIGHT"), "got:\n{decoded}");
    assert!(collapsed.contains("French cœur €50"), "got:\n{decoded}");
    assert!(collapsed.contains("Polish żółć"), "got:\n{decoded}");
    assert!(collapsed.contains("Czech Příliš"), "got:\n{decoded}");
    assert!(collapsed.contains("Turkish İstanbul ğş"), "got:\n{decoded}");
    assert!(collapsed.contains("Math ≠≤≥±"), "got:\n{decoded}");
    assert!(collapsed.contains("\u{201C}quotes\u{201D}"), "got:\n{decoded}");
}

#[test]
fn typo15_cff_otf_font_without_glyf_is_rejected_and_falls_back_to_standard14() {
    use folio_typo::CourierPrimePdfFonts;

    let cff_otf = Arc::new(build_minimal_cff_otf_bytes());
    let fonts = CourierPrimePdfFonts {
        regular: Some(Arc::clone(&cff_otf)),
        bold: Some(Arc::clone(&cff_otf)),
        italic: None,
        bold_italic: None,
    };
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(ScriptElementKind::SceneHeading, "INT. CFF TEST - DAY"),
        BlockData::script(ScriptElementKind::Action, "Must never emit CFF bytes as FontFile2."),
    ]);

    let out = export_screenplay_pdf_with_fonts(&doc, &ScreenplayPdfOptions::default(), Some(&fonts));
    let parsed = verify_and_parse_pdf(&out.bytes);
    assert!(
        parsed.font_file2_streams.is_empty(),
        "CFF .otf fonts without a glyf table must never be embedded as /FontFile2"
    );
    assert!(
        parsed.raw.contains("/Subtype /Type1 /BaseFont /Courier "),
        "rejected CFF font must fall back to Standard-14 Courier"
    );
}

#[test]
fn typo16_contd_cue_parses_inline_markdown_and_wraps_to_char_chars() {
    let opts = ScreenplayPdfOptions::default();

    // 1. Character cue with inline Markdown (**MARA**) must render bold on page 2, never literal '**'.
    let mut b1 = fill_rows_with_beats(48);
    b1.push(BlockData::script(ScriptElementKind::Character, "**MARA**"));
    for k in 1..=8 {
        b1.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Dialogue beat {k}."),
        ));
    }
    let out1 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b1), &opts);
    assert_eq!(out1.page_count, 2);
    let p1 = verify_and_parse_pdf(&out1.bytes);
    let p1_stream2 = &p1.page_streams[1];
    let p1_text2 = page_joined_text(p1_stream2);
    assert!(
        !p1_text2.contains("**"),
        "(CONT'D) cue must parse inline Markdown instead of leaking literal '**':\n{p1_text2}"
    );
    assert!(
        p1_stream2.contains("/F2 12 Tf"),
        "(CONT'D) cue for **MARA** must switch to bold /F2 on page 2:\n{p1_stream2}"
    );
    assert!(p1_text2.contains("MARA"));
    assert!(p1_text2.contains("(CONT'D)"));

    // 2. Long Character cue whose length + " (CONT'D)" exceeds char_chars must wrap within right margin.
    let mut b2 = fill_rows_with_beats(48);
    b2.push(BlockData::script(
        ScriptElementKind::Character,
        "COMMANDER ALEXANDRA VANCE-STERLING (V.O.)",
    ));
    for k in 1..=8 {
        b2.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Speech line {k}."),
        ));
    }
    let out2 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b2), &opts);
    assert_eq!(out2.page_count, 2);
    let p2 = verify_and_parse_pdf(&out2.bytes);
    for (x, _, text) in extract_body_positioned_text(&p2.page_streams[1]) {
        let right_edge = x + (text.chars().count() as f32) * 7.2;
        assert!(
            right_edge <= 540.0 + 0.05,
            "wrapped (CONT'D) cue overflowed right margin: x={x}, text={text:?}, right={right_edge}"
        );
    }
}

#[test]
fn typo16_parenthetical_clean_split_before_paren_and_alternating_fallback_never_orphans_paren() {
    let opts = ScreenplayPdfOptions::default();

    // 1. [Char, D1, D2, (beat), D3, D4] at row 49 (avail = 5):
    // Clean split BEFORE (beat) keeps D1, D2, (MORE) on p1 and MARA (CONT'D), (beat), D3, D4 on p2.
    let mut b1 = fill_rows_with_beats(49);
    b1.push(BlockData::script(ScriptElementKind::Character, "MARA"));
    b1.push(BlockData::script(ScriptElementKind::Dialogue, "One."));
    b1.push(BlockData::script(ScriptElementKind::Dialogue, "Two."));
    b1.push(BlockData::script(ScriptElementKind::Parenthetical, "(beat)"));
    b1.push(BlockData::script(ScriptElementKind::Dialogue, "Three."));
    b1.push(BlockData::script(ScriptElementKind::Dialogue, "Four."));
    let out1 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b1), &opts);
    assert_eq!(out1.page_count, 2);
    let p1 = verify_and_parse_pdf(&out1.bytes);
    let p1_text1 = page_joined_text(&p1.page_streams[0]);
    let p1_text2 = page_joined_text(&p1.page_streams[1]);
    assert!(p1_text1.contains("One.") && p1_text1.contains("Two.") && p1_text1.contains("(MORE)"));
    assert!(!p1_text1.contains("(beat)"), "Parenthetical must move cleanly onto page 2");
    assert!(p1_text2.contains("MARA (CONT'D)") && p1_text2.contains("(beat)") && p1_text2.contains("Three."));

    // 2. Long >55-line monologue alternating 1-line Dialogue and 1-line Parenthetical:
    // Page 1 must NEVER end with a Parenthetical right before (MORE).
    let mut b2 = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
    for k in 0..32 {
        b2.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Spoken beat {k}."),
        ));
        b2.push(BlockData::script(
            ScriptElementKind::Parenthetical,
            format!("(pause {k})"),
        ));
    }
    b2.push(BlockData::script(ScriptElementKind::Dialogue, "Final line."));
    let out2 = export_screenplay_pdf(&DocumentBuffer::from_blocks(b2), &opts);
    assert!(out2.page_count >= 2);
    let p2 = verify_and_parse_pdf(&out2.bytes);
    let p2_body1 = extract_body_positioned_text(&p2.page_streams[0]);
    assert_eq!(p2_body1.last().map(|(_, _, t)| t.as_str()), Some("(MORE)"));
    let before_more = &p2_body1[p2_body1.len() - 2].2;
    assert!(
        !before_more.starts_with("(pause"),
        "alternating dialogue/parenthetical must never strand a Parenthetical before (MORE), got {before_more:?}"
    );
}

#[test]
fn typo16_multipage_dual_dialogue_emits_more_and_contd() {
    let opts = ScreenplayPdfOptions::default();

    // Both left and right columns exceed 55 lines.
    let mut blocks = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
    for k in 0..58 {
        blocks.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Left line {k}."),
        ));
    }
    blocks.push(BlockData::script_dual_character("ELIAS"));
    for k in 0..58 {
        blocks.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Right line {k}."),
        ));
    }
    let out = export_screenplay_pdf(&DocumentBuffer::from_blocks(blocks), &opts);
    assert_eq!(out.page_count, 2);
    let parsed = verify_and_parse_pdf(&out.bytes);
    let p1 = page_joined_text(&parsed.page_streams[0]);
    let p2 = page_joined_text(&parsed.page_streams[1]);
    assert_eq!(
        p1.matches("(MORE)").count(),
        2,
        "both overflowing Dual Dialogue columns must emit (MORE) on page 1:\n{p1}"
    );
    assert!(p2.contains("MARA (CONT'D)"), "left column must emit MARA (CONT'D) on page 2:\n{p2}");
    assert!(p2.contains("ELIAS (CONT'D)"), "right column must emit ELIAS (CONT'D) on page 2:\n{p2}");

    // Only left column exceeds 55 lines; right finishes on page 1.
    let mut asym = vec![BlockData::script(ScriptElementKind::Character, "MARA")];
    for k in 0..58 {
        asym.push(BlockData::script(
            ScriptElementKind::Dialogue,
            format!("Left only {k}."),
        ));
    }
    asym.push(BlockData::script_dual_character("ELIAS"));
    asym.push(BlockData::script(ScriptElementKind::Dialogue, "Short right."));
    let asym_out = export_screenplay_pdf(&DocumentBuffer::from_blocks(asym), &opts);
    assert_eq!(asym_out.page_count, 2);
    let p_asym = verify_and_parse_pdf(&asym_out.bytes);
    let ap1 = page_joined_text(&p_asym.page_streams[0]);
    let ap2 = page_joined_text(&p_asym.page_streams[1]);
    assert_eq!(
        ap1.matches("(MORE)").count(),
        1,
        "only the overflowing left column should emit (MORE)"
    );
    assert!(ap2.contains("MARA (CONT'D)"));
    assert!(!ap2.contains("ELIAS (CONT'D)"));
}

#[test]
fn typo16_a4_body_and_character_lines_stay_within_right_margin() {
    let a4_opts = ScreenplayPdfOptions {
        paper: PaperSize::A4,
        ..ScreenplayPdfOptions::default()
    };
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(
            ScriptElementKind::Action,
            "WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW",
        ),
        BlockData::script(
            ScriptElementKind::Character,
            "XXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXXX",
        ),
        BlockData::script(ScriptElementKind::Dialogue, "Short line."),
    ]);
    let out = export_screenplay_pdf(&doc, &a4_opts);
    let parsed = verify_and_parse_pdf(&out.bytes);
    let a4_right_edge = 595.28_f32 - 72.0;
    let a4_max_body_y = 841.89_f32 - 60.0;
    let body_lines: Vec<_> = extract_positioned_text(&parsed.page_streams[0])
        .into_iter()
        .filter(|(_, y, _)| *y <= a4_max_body_y)
        .collect();
    assert!(
        body_lines.len() >= 4,
        "expected wrapped A4 Action + Character + Dialogue lines, got {body_lines:?}"
    );
    for (x, _, text) in body_lines {
        let line_right = x + (text.chars().count() as f32) * 7.2;
        assert!(
            line_right <= a4_right_edge + 0.01,
            "A4 line overflowed right margin ({a4_right_edge}): x={x}, chars={}, right={line_right}, text={text:?}",
            text.chars().count()
        );
    }
}

#[test]
fn typo17_worker_late_callback_and_paper_size_change_publish_cleanly() {
    let worker = Arc::new(ScreenplayPaginationWorker::spawn());
    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let mut blocks = vec![BlockData::script(
        ScriptElementKind::SceneHeading,
        "INT. WORKER TEST - NIGHT",
    )];
    for i in 0..40 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Beat {i} spans multiple pages so paper size changes shift breaks cleanly."),
        ));
    }
    let shared = SharedDocument::new(91, DocumentBuffer::from_blocks(blocks), Arc::clone(&hub));

    // 1. Activate BEFORE set_on_published is registered.
    hub.activate_document(91, shared.snapshot(), 0..20);
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!worker.has_pending_work());

    // Now register callback and re-activate the exact same document: must NOT be suppressed!
    let (tx, rx) = std::sync::mpsc::channel();
    worker.set_on_published(Arc::new(move |doc_id, ver, paper, map| {
        let _ = tx.send((doc_id, ver, paper, map));
    }));
    hub.activate_document(91, shared.snapshot(), 0..20);
    let (doc_id, _ver, paper, map_us) = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("completion before set_on_published must not suppress later publish");
    assert_eq!(doc_id, 91);
    assert_eq!(paper, PaperSize::UsLetter);
    assert_eq!(map_us.paper, PaperSize::UsLetter);

    // 2. Changing paper size on the worker must immediately repaginate open screenplay docs.
    worker.set_paper_size(PaperSize::A4);
    let (doc_id2, _ver2, paper2, map_a4) = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("set_paper_size must trigger immediate repagination of open screenplay docs");
    assert_eq!(doc_id2, 91);
    assert_eq!(paper2, PaperSize::A4);
    assert_eq!(
        *map_a4,
        compute_screenplay_page_breaks(
            &shared.snapshot(),
            &ScreenplayPdfOptions {
                paper: PaperSize::A4,
                ..ScreenplayPdfOptions::default()
            }
        )
    );
}

/// Extracts horizontal stroke segments `(x1, y, x2)` from PDF `x1 y m x2 y l S` commands.
fn extract_horizontal_strokes(stream: &str) -> Vec<(f32, f32, f32)> {
    let mut out = Vec::new();
    for line in stream.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() == 7
            && parts[2] == "m"
            && parts[5] == "l"
            && parts[6] == "S"
            && let (Ok(x1), Ok(y1), Ok(x2), Ok(y2)) = (
                parts[0].parse::<f32>(),
                parts[1].parse::<f32>(),
                parts[3].parse::<f32>(),
                parts[4].parse::<f32>(),
            )
            && (y1 - y2).abs() < 0.05
        {
            out.push((x1, y1, x2));
        }
    }
    out
}

#[test]
fn typo18_inline_parser_preserves_intraword_underscores_renders_strikethrough_and_caps_nesting() {
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::script(
            ScriptElementKind::SceneHeading,
            "INT. FILE_NAME_HERE - NIGHT",
        ),
        BlockData::script(
            ScriptElementKind::Action,
            "Check raw_var_name beside _underlined_ and <u>html</u> and ~~struck~~ text.",
        ),
        BlockData::script(
            ScriptElementKind::Action,
            format!(
                "{}core{}",
                "[".repeat(120),
                "](https://example.com)".repeat(120)
            ),
        ),
        BlockData::script(
            ScriptElementKind::Action,
            format!(
                "Unmatched {} {} {} {}",
                "* ".repeat(400),
                "_ ".repeat(400),
                "< ".repeat(400),
                "[ ".repeat(400),
            ),
        ),
    ]);

    let start = Instant::now();
    let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "inline parsing with unmatched markers and deep nesting took {:?}",
        start.elapsed()
    );
    let parsed = verify_and_parse_pdf(&out.bytes);
    let all_text: String = parsed
        .page_streams
        .iter()
        .map(|s| page_joined_text(s))
        .collect::<Vec<_>>()
        .join("\n");

    // 1. Intraword underscores preserved verbatim without stripping or underlining.
    assert!(
        all_text.contains("INT. FILE_NAME_HERE - NIGHT"),
        "intraword underscores must be preserved in SceneHeading, got:\n{all_text}"
    );
    assert!(
        all_text.contains("raw_var_name"),
        "intraword underscores must be preserved in Action, got:\n{all_text}"
    );
    // 2. Real underline and strikethrough delimiters are stripped.
    assert!(all_text.contains("underlined"));
    assert!(!all_text.contains("_underlined_"));
    assert!(all_text.contains("html"));
    assert!(!all_text.contains("<u>"));
    assert!(all_text.contains("struck"));
    assert!(!all_text.contains("~~"));

    // 3. Strikethrough emits a horizontal stroke ABOVE the baseline (y > baseline),
    //    distinct from underline strokes BELOW the baseline (y < baseline).
    let page0 = &parsed.page_streams[0];
    let items = extract_positioned_text(page0);
    let (_, struck_y, _) = items
        .iter()
        .find(|(_, _, t)| t.contains("struck"))
        .expect("must find 'struck' segment");
    let (_, under_y, _) = items
        .iter()
        .find(|(_, _, t)| t.contains("underlined"))
        .expect("must find 'underlined' segment");
    let strokes = extract_horizontal_strokes(page0);
    assert!(
        strokes
            .iter()
            .any(|&(_, sy, _)| sy > *struck_y + 1.0 && sy < *struck_y + 7.0),
        "strikethrough must draw a horizontal stroke above baseline {struck_y}; strokes={strokes:?}"
    );
    assert!(
        strokes
            .iter()
            .any(|&(_, uy, _)| uy < *under_y - 0.5 && uy > *under_y - 4.0),
        "underline must draw a horizontal stroke below baseline {under_y}; strokes={strokes:?}"
    );
}

fn assert_title_page_geometry_clean(
    paper: PaperSize,
    stream: &str,
    expected_title_substr: &str,
) {
    let (width_pt, height_pt) = paper.dimensions_pt();
    let left_margin = 108.0_f32;
    let right_edge = width_pt - 72.0;
    let top_row_y = height_pt - 72.0;
    let bottom_margin = 72.0_f32;
    let char_w = 7.2_f32;

    let items = extract_positioned_text(stream);
    assert!(!items.is_empty(), "title page must emit text items");

    // 1. Every item stays within page margins horizontally and vertically.
    for &(x, y, ref txt) in &items {
        let w = (txt.chars().count() as f32) * char_w;
        assert!(
            x >= left_margin - 0.5,
            "title page item '{txt}' overflows left margin: x={x} < {left_margin}"
        );
        assert!(
            x + w <= right_edge + 0.5,
            "title page item '{txt}' overflows right margin: right={} > {right_edge}",
            x + w
        );
        assert!(
            y >= bottom_margin - 0.5 && y <= top_row_y + 0.5,
            "title page item '{txt}' outside vertical margins: y={y}"
        );
    }

    // 2. No two items on the same baseline overlap horizontally.
    for (i, &(x1, y1, ref t1)) in items.iter().enumerate() {
        let r1 = x1 + (t1.chars().count() as f32) * char_w;
        for &(x2, y2, ref t2) in &items[i + 1..] {
            if (y1 - y2).abs() < 4.0 {
                let r2 = x2 + (t2.chars().count() as f32) * char_w;
                assert!(
                    r1 <= x2 + 0.5 || r2 <= x1 + 0.5,
                    "title page horizontal overlap at y={y1}: '{t1}' [{x1:.1}..{r1:.1}] vs '{t2}' [{x2:.1}..{r2:.1}]"
                );
            }
        }
    }

    if !expected_title_substr.is_empty() {
        let joined = page_joined_text(stream);
        assert!(joined.contains(expected_title_substr));
    }
}

#[test]
fn typo18_title_page_wraps_footers_to_half_columns_and_clamps_centered_stack_above_footer() {
    let meta = DocumentMetadata {
        title: "A Very Long Feature Screenplay Title About Unbounded Horizons".into(),
        subtitle: (0..18)
            .map(|i| format!("Subtitle clause {i} describing the dramatic arc across acts."))
            .collect::<Vec<_>>()
            .join(" "),
        credit: "Written by".into(),
        author: "Alexis Example and Collaborators".into(),
        contact: "Represented by Literary Agency International, 1234 Wilshire Boulevard Suite 9000, Los Angeles CA 90017\ncontact-very-long-address@agency-example.org".into(),
        draft: "Fourth Revised Production Shooting Draft Blue Pages".into(),
        date: "December Fourteenth, Twenty Twenty-Six Revision".into(),
        ..DocumentMetadata::default()
    };
    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::document_metadata(meta),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. STUDIO - DAY"),
    ]);

    for paper in [PaperSize::UsLetter, PaperSize::A4] {
        let out = export_screenplay_pdf(
            &doc,
            &ScreenplayPdfOptions {
                paper,
                ..ScreenplayPdfOptions::default()
            },
        );
        assert!(out.has_title_page);
        let parsed = verify_and_parse_pdf(&out.bytes);
        assert_title_page_geometry_clean(paper, &parsed.page_streams[0], "A VERY LONG");
    }
}

#[test]
fn typo19_show_first_page_number_false_omits_page_1_header_and_numbers_from_page_2() {
    let mut blocks = vec![
        BlockData::document_metadata(DocumentMetadata {
            title: "WGA Convention Test".into(),
            author: "Writer".into(),
            ..DocumentMetadata::default()
        }),
        BlockData::script(ScriptElementKind::SceneHeading, "INT. OFFICE - DAY"),
    ];
    for i in 0..40 {
        blocks.push(BlockData::script(
            ScriptElementKind::Action,
            format!("Beat {i}: Long descriptive action sentence that wraps cleanly across body pages."),
        ));
    }
    let doc = DocumentBuffer::from_blocks(blocks);

    for (paper, include_title_page) in [
        (PaperSize::UsLetter, true),
        (PaperSize::UsLetter, false),
        (PaperSize::A4, false),
    ] {
        let out = export_screenplay_pdf(
            &doc,
            &ScreenplayPdfOptions {
                paper,
                include_title_page,
                show_first_page_number: false,
                ..ScreenplayPdfOptions::default()
            },
        );
        let parsed = verify_and_parse_pdf(&out.bytes);
        let body_start = usize::from(include_title_page);
        let body_pages = &parsed.page_streams[body_start..];
        assert!(body_pages.len() >= 2, "expected >= 2 body pages");

        let header_threshold = paper.dimensions_pt().1 - 60.0;
        let p1_headers: Vec<_> = extract_positioned_text(&body_pages[0])
            .into_iter()
            .filter(|(_, y, _)| *y > header_threshold)
            .collect();
        assert!(
            p1_headers.is_empty(),
            "body page 1 must omit page number header when show_first_page_number=false, got {p1_headers:?}"
        );

        for (idx, stream) in body_pages.iter().enumerate().skip(1) {
            let expected = format!("{}.", idx + 1);
            let items = extract_positioned_text(stream);
            assert!(
                items
                    .iter()
                    .any(|(_, y, t)| *y > header_threshold && t.trim() == expected),
                "body page {} must render '{expected}' header",
                idx + 1
            );
        }
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    #[test]
    fn prop_typo18_inline_markdown_pdf_preserves_intraword_underscores_and_never_overflows(
        tokens in proptest::collection::vec(
            proptest::prop_oneof![
                proptest::prelude::Just("word"),
                proptest::prelude::Just("ALPHA_BETA_GAMMA"),
                proptest::prelude::Just("**bold**"),
                proptest::prelude::Just("*ital*"),
                proptest::prelude::Just("_under_"),
                proptest::prelude::Just("<u>html</u>"),
                proptest::prelude::Just("~~strike~~"),
                proptest::prelude::Just("[link](https://example.com)"),
                proptest::prelude::Just("*"),
                proptest::prelude::Just("_"),
                proptest::prelude::Just("["),
                proptest::prelude::Just("~~"),
            ],
            1..18,
        ),
    ) {
        let line = format!("{} ALPHA_BETA_GAMMA", tokens.join(" "));
        let doc = DocumentBuffer::from_blocks(vec![
            BlockData::script(ScriptElementKind::Action, line),
        ]);
        let out = export_screenplay_pdf(&doc, &ScreenplayPdfOptions::default());
        let parsed = verify_and_parse_pdf(&out.bytes);
        let joined = parsed
            .page_streams
            .iter()
            .map(|s| page_joined_text(s))
            .collect::<Vec<_>>()
            .join(" ");
        let collapsed = joined.replace('\n', " ");
        proptest::prop_assert!(
            collapsed.contains("ALPHA_BETA_GAMMA"),
            "intraword token corrupted in PDF text: {collapsed:?}"
        );
    }

    #[test]
    fn prop_typo18_title_page_never_overlaps_or_overflows_margins(
        title_words in 1usize..16,
        subtitle_words in 0usize..80,
        contact_lines in 1usize..8,
        contact_len in 5usize..70,
        draft_len in 0usize..65,
        date_len in 0usize..65,
        is_a4 in proptest::prelude::any::<bool>(),
    ) {
        let paper = if is_a4 { PaperSize::A4 } else { PaperSize::UsLetter };
        let make_phrase = |n: usize, word: &str| {
            std::iter::repeat_n(word, n).collect::<Vec<_>>().join(" ")
        };
        let make_chars = |n: usize, ch: char| {
            (0..n).map(|i| if i % 9 == 8 { ' ' } else { ch }).collect::<String>()
        };
        let contact = (0..contact_lines)
            .map(|i| format!("L{i} {}", make_chars(contact_len, 'c')))
            .collect::<Vec<_>>()
            .join("\n");
        let meta = DocumentMetadata {
            title: make_phrase(title_words, "TITLE"),
            subtitle: make_phrase(subtitle_words, "subword"),
            credit: "Written by".into(),
            author: "Jane Doe".into(),
            contact,
            draft: make_chars(draft_len, 'd'),
            date: make_chars(date_len, 't'),
            ..DocumentMetadata::default()
        };
        let doc = DocumentBuffer::from_blocks(vec![
            BlockData::document_metadata(meta),
            BlockData::script(ScriptElementKind::Action, "Fade in."),
        ]);
        let out = export_screenplay_pdf(
            &doc,
            &ScreenplayPdfOptions {
                paper,
                ..ScreenplayPdfOptions::default()
            },
        );
        let parsed = verify_and_parse_pdf(&out.bytes);
        assert_title_page_geometry_clean(paper, &parsed.page_streams[0], "");
    }
}
