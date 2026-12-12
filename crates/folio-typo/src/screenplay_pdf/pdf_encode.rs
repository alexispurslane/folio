//! PDF 1.4 binary assembly, page content stream encoding, WinAnsi escaping, and
//! FlateDecode-compressed TrueType (`/FontFile2`) Courier Prime embedding.

use super::{
    CHAR_WIDTH_PT, DrawCmd, FONT_SIZE_PT, LEFT_MARGIN_PT, PageLayoutSpec, STYLE_BOLD, STYLE_ITALIC,
    STYLE_UNDERLINE,
};
use crate::fonts::CourierPrimePdfFonts;
use flate2::{Compression, write::ZlibEncoder};
use skrifa::raw::TableProvider;
use std::fmt::Write as _;
use std::io::Write as _;

const FONT_RESOURCE_NAMES: [&str; 4] = ["/F1", "/F2", "/F3", "/F4"];
const TRUETYPE_BASE_NAMES: [&str; 4] = [
    "CourierPrime",
    "CourierPrime-Bold",
    "CourierPrime-Italic",
    "CourierPrime-BoldItalic",
];
const STANDARD14_BASE_NAMES: [&str; 4] = [
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
];
const FIRST_CHAR: u16 = 32;
const LAST_CHAR: u16 = 255;
const MONO_WIDTH_10CPI: i32 = 600;

struct TrueTypePdfMetrics {
    bbox: [i32; 4],
    ascent: i32,
    descent: i32,
    cap_height: i32,
    italic_angle: f64,
    flags: u32,
    stem_v: i32,
}

enum PreparedFont<'a> {
    Embedded {
        base_name: &'static str,
        metrics: TrueTypePdfMetrics,
        raw_ttf: &'a [u8],
    },
    Standard14 {
        base_name: &'static str,
    },
}

struct FontSlotPlan<'a> {
    slot: usize,
    font_obj_id: usize,
    prepared: PreparedFont<'a>,
}

fn style_slot(style: u8) -> usize {
    match (style & STYLE_BOLD != 0, style & STYLE_ITALIC != 0) {
        (false, false) => 0,
        (true, false) => 1,
        (false, true) => 2,
        (true, true) => 3,
    }
}

fn font_resource_for_style(style: u8) -> &'static str {
    FONT_RESOURCE_NAMES[style_slot(style)]
}

fn write_pdf_escaped_winansi(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\x20'..='\x7E' => out.push(ch),
            '\u{2018}' => out.push_str("\\221"),
            '\u{2019}' => out.push_str("\\222"),
            '\u{201C}' => out.push_str("\\223"),
            '\u{201D}' => out.push_str("\\224"),
            '\u{2013}' => out.push_str("\\226"),
            '\u{2014}' => out.push_str("\\227"),
            '\u{2026}' => out.push_str("\\205"),
            '\u{00A0}'..='\u{00FF}' => {
                let b = ch as u8;
                let _ = write!(out, "\\{b:03o}");
            }
            _ => out.push('?'),
        }
    }
}

fn render_page_stream(
    spec: PageLayoutSpec,
    cmds: &[DrawCmd],
    page_number_header: Option<usize>,
) -> String {
    let mut stream = String::with_capacity(cmds.len() * 64 + 64);

    if let Some(num) = page_number_header {
        let label = format!("{num}.");
        let x = (spec.right_edge_x - (label.len() as f32) * CHAR_WIDTH_PT).max(LEFT_MARGIN_PT);
        let y = spec.header_y();
        let _ = writeln!(stream, "BT");
        let _ = writeln!(stream, "/F1 {FONT_SIZE_PT} Tf");
        let _ = writeln!(stream, "1 0 0 1 {x:.2} {y:.2} Tm");
        stream.push('(');
        write_pdf_escaped_winansi(&label, &mut stream);
        stream.push_str(") Tj\nET\n");
    }

    for cmd in cmds {
        let mut cursor_x = cmd.x;
        let mut underlines: Vec<(f32, f32)> = Vec::new();
        let has_text = cmd.segments.iter().any(|s| !s.text.is_empty());
        if !has_text {
            continue;
        }
        stream.push_str("BT\n");
        for seg in &cmd.segments {
            if seg.text.is_empty() {
                continue;
            }
            let seg_w = (seg.text.chars().count() as f32) * CHAR_WIDTH_PT;
            let font = font_resource_for_style(seg.style);
            let _ = writeln!(stream, "{font} {FONT_SIZE_PT} Tf");
            let _ = writeln!(stream, "1 0 0 1 {cursor_x:.2} {:.2} Tm", cmd.y);
            stream.push('(');
            write_pdf_escaped_winansi(&seg.text, &mut stream);
            stream.push_str(") Tj\n");
            if seg.style & STYLE_UNDERLINE != 0 {
                underlines.push((cursor_x, cursor_x + seg_w));
            }
            cursor_x += seg_w;
        }
        stream.push_str("ET\n");
        if !underlines.is_empty() {
            let uy = cmd.y - 1.8;
            stream.push_str("0.6 w\n");
            for (x1, x2) in underlines {
                let _ = writeln!(stream, "{x1:.2} {uy:.2} m {x2:.2} {uy:.2} l S");
            }
        }
    }

    stream
}

fn format_dim(val: f32) -> String {
    if (val - val.round()).abs() < 1e-4 {
        format!("{}", val.round() as i32)
    } else {
        format!("{val:.2}")
    }
}

fn collect_used_styles(
    title_page: Option<&[DrawCmd]>,
    body_pages: &[Vec<DrawCmd>],
    has_any_header: bool,
) -> [bool; 4] {
    let mut used = [false; 4];
    if has_any_header {
        used[0] = true;
    }
    let mark_cmds = |cmds: &[DrawCmd], used: &mut [bool; 4]| {
        for cmd in cmds {
            for seg in &cmd.segments {
                if !seg.text.is_empty() {
                    used[style_slot(seg.style)] = true;
                }
            }
        }
    };
    if let Some(tp) = title_page {
        mark_cmds(tp, &mut used);
    }
    for page in body_pages {
        mark_cmds(page, &mut used);
    }
    if !used.iter().any(|&flag| flag) {
        used[0] = true;
    }
    used
}

fn extract_truetype_metrics(ttf: &[u8], slot: usize) -> Option<TrueTypePdfMetrics> {
    let font = skrifa::FontRef::new(ttf).ok()?;
    let head = font.head().ok()?;
    let upem = head.units_per_em();
    if upem == 0 {
        return None;
    }
    let scale = 1000.0 / f64::from(upem);
    let to_pdf = |val: i16| -> i32 { (f64::from(val) * scale).round() as i32 };

    let bbox = [
        to_pdf(head.x_min()),
        to_pdf(head.y_min()),
        to_pdf(head.x_max()),
        to_pdf(head.y_max()),
    ];

    let os2 = font.os2().ok();
    let hhea = font.hhea().ok();
    let raw_ascent = os2
        .as_ref()
        .map(|t| t.s_typo_ascender())
        .or_else(|| hhea.as_ref().map(|t| t.ascender().to_i16()))
        .unwrap_or(800);
    let raw_descent = os2
        .as_ref()
        .map(|t| t.s_typo_descender())
        .or_else(|| hhea.as_ref().map(|t| t.descender().to_i16()))
        .unwrap_or(-200);
    let ascent = to_pdf(raw_ascent);
    let descent = to_pdf(raw_descent);
    let cap_height = os2
        .as_ref()
        .and_then(|t| t.s_cap_height())
        .map(to_pdf)
        .unwrap_or_else(|| (f64::from(ascent) * 0.72).round() as i32);

    let italic_angle = font
        .post()
        .ok()
        .map(|t| t.italic_angle().to_f64())
        .unwrap_or(0.0);

    let is_bold = matches!(slot, 1 | 3);
    let is_italic = matches!(slot, 2 | 3);
    // FixedPitch (1) | Serif (2) | Nonsymbolic (32) | optional Italic (64).
    let flags = 1 | 2 | 32 | if is_italic { 64 } else { 0 };
    let stem_v = if is_bold { 120 } else { 80 };

    Some(TrueTypePdfMetrics {
        bbox,
        ascent,
        descent,
        cap_height,
        italic_angle,
        flags,
        stem_v,
    })
}

fn plan_font_slots<'a>(
    used_styles: [bool; 4],
    fonts: Option<&'a CourierPrimePdfFonts>,
) -> (Vec<FontSlotPlan<'a>>, usize) {
    let mut plans = Vec::with_capacity(4);
    let mut next_id = 3usize;
    for (slot, &is_used) in used_styles.iter().enumerate() {
        if !is_used {
            continue;
        }
        let is_bold = matches!(slot, 1 | 3);
        let is_italic = matches!(slot, 2 | 3);
        let ttf = fonts.and_then(|f| f.face_for_style(is_bold, is_italic));
        let (prepared, obj_count) = match ttf.and_then(|bytes| {
            extract_truetype_metrics(bytes, slot).map(|metrics| (bytes, metrics))
        }) {
            Some((raw_ttf, metrics)) => (
                PreparedFont::Embedded {
                    base_name: TRUETYPE_BASE_NAMES[slot],
                    metrics,
                    raw_ttf,
                },
                3usize,
            ),
            None => (
                PreparedFont::Standard14 {
                    base_name: STANDARD14_BASE_NAMES[slot],
                },
                1usize,
            ),
        };
        plans.push(FontSlotPlan {
            slot,
            font_obj_id: next_id,
            prepared,
        });
        next_id += obj_count;
    }
    (plans, next_id)
}

fn compress_ttf_flate(raw_ttf: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(raw_ttf.len() / 2), Compression::fast());
    let _ = encoder.write_all(raw_ttf);
    encoder.finish().unwrap_or_default()
}

fn write_font_objects(plans: &[FontSlotPlan<'_>], out: &mut Vec<u8>, offsets: &mut [usize]) {
    let width_count = usize::from(LAST_CHAR - FIRST_CHAR) + 1;
    let mut widths_str = String::with_capacity(width_count * 4);
    for idx in 0..width_count {
        if idx > 0 {
            widths_str.push(' ');
        }
        let _ = write!(widths_str, "{MONO_WIDTH_10CPI}");
    }

    for plan in plans {
        match &plan.prepared {
            PreparedFont::Standard14 { base_name } => {
                let id = plan.font_obj_id;
                offsets[id] = out.len();
                let obj = format!(
                    "{id} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /{base_name} /Encoding /WinAnsiEncoding >>\nendobj\n"
                );
                out.extend_from_slice(obj.as_bytes());
            }
            PreparedFont::Embedded {
                base_name,
                metrics,
                raw_ttf,
            } => {
                let font_id = plan.font_obj_id;
                let desc_id = font_id + 1;
                let stream_id = font_id + 2;

                offsets[font_id] = out.len();
                let font_obj = format!(
                    "{font_id} 0 obj\n<< /Type /Font /Subtype /TrueType /BaseFont /{base_name} /FirstChar {FIRST_CHAR} /LastChar {LAST_CHAR} /Widths [{widths_str}] /Encoding /WinAnsiEncoding /FontDescriptor {desc_id} 0 R >>\nendobj\n"
                );
                out.extend_from_slice(font_obj.as_bytes());

                offsets[desc_id] = out.len();
                let [x0, y0, x1, y1] = metrics.bbox;
                let desc_obj = format!(
                    "{desc_id} 0 obj\n<< /Type /FontDescriptor /FontName /{base_name} /Flags {} /FontBBox [{x0} {y0} {x1} {y1}] /ItalicAngle {:.1} /Ascent {} /Descent {} /CapHeight {} /StemV {} /FontFile2 {stream_id} 0 R >>\nendobj\n",
                    metrics.flags,
                    metrics.italic_angle,
                    metrics.ascent,
                    metrics.descent,
                    metrics.cap_height,
                    metrics.stem_v,
                );
                out.extend_from_slice(desc_obj.as_bytes());

                let compressed = compress_ttf_flate(raw_ttf);
                offsets[stream_id] = out.len();
                let stream_head = format!(
                    "{stream_id} 0 obj\n<< /Length {} /Length1 {} /Filter /FlateDecode >>\nstream\n",
                    compressed.len(),
                    raw_ttf.len(),
                );
                out.extend_from_slice(stream_head.as_bytes());
                out.extend_from_slice(&compressed);
                out.extend_from_slice(b"\nendstream\nendobj\n");
            }
        }
    }
}

pub(super) fn encode_pdf_1_4(
    spec: PageLayoutSpec,
    title_page: Option<&[DrawCmd]>,
    body_pages: &[Vec<DrawCmd>],
    fonts: Option<&CourierPrimePdfFonts>,
) -> Vec<u8> {
    let mut rendered_streams: Vec<String> =
        Vec::with_capacity(usize::from(title_page.is_some()) + body_pages.len());
    if let Some(tp_cmds) = title_page {
        rendered_streams.push(render_page_stream(spec, tp_cmds, None));
    }
    let mut has_any_header = false;
    for (body_idx, cmds) in body_pages.iter().enumerate() {
        let header_num = (body_idx >= 1).then_some(body_idx + 1);
        if header_num.is_some() {
            has_any_header = true;
        }
        rendered_streams.push(render_page_stream(spec, cmds, header_num));
    }

    let used_styles = collect_used_styles(title_page, body_pages, has_any_header);
    let (font_plans, first_page_stream_id) = plan_font_slots(used_styles, fonts);

    let total_pages = rendered_streams.len();
    let total_objects = (first_page_stream_id - 1) + total_pages * 2;
    let mut out: Vec<u8> = Vec::with_capacity(total_pages * 2048 + 4096);
    let mut offsets: Vec<usize> = vec![0; total_objects + 1];

    // PDF 1.4 header with binary comment marker.
    out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // 1: Catalog
    offsets[1] = out.len();
    out.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = out.len();
    let mut kids = String::with_capacity(total_pages * 8);
    for p in 0..total_pages {
        let page_obj = first_page_stream_id + p * 2 + 1;
        let _ = write!(kids, "{page_obj} 0 R ");
    }
    let pages_obj = format!(
        "2 0 obj\n<< /Type /Pages /Kids [ {kids}] /Count {total_pages} >>\nendobj\n"
    );
    out.extend_from_slice(pages_obj.as_bytes());

    // 3..(first_page_stream_id): Used font objects (embedded TrueType or Standard-14 fallback).
    write_font_objects(&font_plans, &mut out, &mut offsets);

    let mut font_res = String::with_capacity(font_plans.len() * 14);
    for plan in &font_plans {
        let res_name = FONT_RESOURCE_NAMES[plan.slot];
        let _ = write!(font_res, "{res_name} {} 0 R ", plan.font_obj_id);
    }

    let w_str = format_dim(spec.width_pt);
    let h_str = format_dim(spec.height_pt);

    for (p, stream) in rendered_streams.iter().enumerate() {
        let stream_id = first_page_stream_id + p * 2;
        let page_id = stream_id + 1;

        offsets[stream_id] = out.len();
        let s_head = format!(
            "{stream_id} 0 obj\n<< /Length {} >>\nstream\n",
            stream.len()
        );
        out.extend_from_slice(s_head.as_bytes());
        out.extend_from_slice(stream.as_bytes());
        out.extend_from_slice(b"\nendstream\nendobj\n");

        offsets[page_id] = out.len();
        let p_obj = format!(
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w_str} {h_str}] /Resources << /Font << {font_res}>> >> /Contents {stream_id} 0 R >>\nendobj\n"
        );
        out.extend_from_slice(p_obj.as_bytes());
    }

    let xref_offset = out.len();
    let xref_head = format!("xref\n0 {}\n0000000000 65535 f \n", total_objects + 1);
    out.extend_from_slice(xref_head.as_bytes());
    for &off in &offsets[1..] {
        let entry = format!("{off:010} 00000 n \n");
        out.extend_from_slice(entry.as_bytes());
    }

    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        total_objects + 1
    );
    out.extend_from_slice(trailer.as_bytes());
    out
}
