//! PDF 1.4 binary assembly, FlateDecode-compressed page content streams, complete Windows-1252
//! escaping for Standard-14 fallback, and Type0 + `CIDFontType2` (`/Identity-H` + `/ToUnicode` +
//! subsetted `/FontFile2`) Unicode TrueType Courier Prime embedding.

use super::ttf_subset::{subset_prefix_tag, subset_truetype_preserve_gids};
use super::{
    CHAR_WIDTH_PT, DrawCmd, FONT_SIZE_PT, LEFT_MARGIN_PT, PageLayoutSpec, STYLE_BOLD, STYLE_ITALIC,
    STYLE_STRIKETHROUGH, STYLE_UNDERLINE,
};
use crate::fonts::CourierPrimePdfFonts;
use flate2::{Compression, write::ZlibEncoder};
use skrifa::raw::TableProvider;
use skrifa::raw::types::Tag;
use skrifa::{GlyphId, MetadataProvider as _};
use std::collections::{BTreeMap, BTreeSet, HashMap};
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
const MONO_WIDTH_10CPI: i32 = 600;

struct TrueTypePdfMetrics {
    upem: u16,
    bbox: [i32; 4],
    ascent: i32,
    descent: i32,
    cap_height: i32,
    italic_angle: f64,
    flags: u32,
    stem_v: i32,
}

struct EmbeddedSlotState<'a> {
    base_name: &'static str,
    metrics: TrueTypePdfMetrics,
    raw_ttf: &'a [u8],
    char_to_gid: HashMap<char, u16>,
    used_gids: BTreeSet<u16>,
    to_unicode: BTreeMap<u16, char>,
}

impl EmbeddedSlotState<'_> {
    fn map_char_to_gid(&mut self, ch: char) -> u16 {
        if let Some(&gid) = self.char_to_gid.get(&ch) {
            return gid;
        }
        let gid = skrifa::FontRef::new(self.raw_ttf)
            .ok()
            .and_then(|font| font.charmap().map(ch))
            .and_then(|g| u16::try_from(g.to_u32()).ok())
            .unwrap_or(0);
        self.char_to_gid.insert(ch, gid);
        gid
    }

    fn record_glyph(&mut self, ch: char, gid: u16) {
        self.used_gids.insert(gid);
        if gid == 0 {
            return;
        }
        match self.to_unicode.get(&gid) {
            None => {
                self.to_unicode.insert(gid, ch);
            }
            Some(&'\u{00A0}') if ch == ' ' => {
                self.to_unicode.insert(gid, ch);
            }
            Some(_) => {}
        }
    }

    fn write_hex_glyphs(&mut self, text: &str, out: &mut String) {
        out.push('<');
        for ch in text.chars() {
            match ch {
                '\r' => {}
                '\t' => {
                    let gid = self.map_char_to_gid(' ');
                    self.record_glyph(' ', gid);
                    for _ in 0..4 {
                        let _ = write!(out, "{gid:04X}");
                    }
                }
                _ => {
                    let gid = self.map_char_to_gid(ch);
                    self.record_glyph(ch, gid);
                    let _ = write!(out, "{gid:04X}");
                }
            }
        }
        out.push_str("> Tj\n");
    }
}

enum PreparedFont<'a> {
    Embedded(EmbeddedSlotState<'a>),
    Standard14 { base_name: &'static str },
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

fn winansi_0x80_to_0x9f(ch: char) -> Option<&'static str> {
    match ch {
        '\u{20AC}' => Some("\\200"),
        '\u{201A}' => Some("\\202"),
        '\u{0192}' => Some("\\203"),
        '\u{201E}' => Some("\\204"),
        '\u{2026}' => Some("\\205"),
        '\u{2020}' => Some("\\206"),
        '\u{2021}' => Some("\\207"),
        '\u{02C6}' => Some("\\210"),
        '\u{2030}' => Some("\\211"),
        '\u{0160}' => Some("\\212"),
        '\u{2039}' => Some("\\213"),
        '\u{0152}' => Some("\\214"),
        '\u{017D}' => Some("\\216"),
        '\u{2018}' => Some("\\221"),
        '\u{2019}' => Some("\\222"),
        '\u{201C}' => Some("\\223"),
        '\u{201D}' => Some("\\224"),
        '\u{2022}' => Some("\\225"),
        '\u{2013}' => Some("\\226"),
        '\u{2014}' => Some("\\227"),
        '\u{02DC}' => Some("\\230"),
        '\u{2122}' => Some("\\231"),
        '\u{0161}' => Some("\\232"),
        '\u{203A}' => Some("\\233"),
        '\u{0153}' => Some("\\234"),
        '\u{017E}' => Some("\\236"),
        '\u{0178}' => Some("\\237"),
        _ => None,
    }
}

fn write_pdf_escaped_winansi(s: &str, out: &mut String) {
    for ch in s.chars() {
        match ch {
            '\r' => {}
            '\t' => out.push_str("    "),
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            '\x20'..='\x7E' => out.push(ch),
            '\u{00A0}'..='\u{00FF}' => {
                let b = ch as u8;
                let _ = write!(out, "\\{b:03o}");
            }
            _ => {
                if let Some(esc) = winansi_0x80_to_0x9f(ch) {
                    out.push_str(esc);
                } else {
                    out.push('?');
                }
            }
        }
    }
}

fn write_text_tj(
    plans: &mut [FontSlotPlan<'_>],
    slot_to_plan: &[Option<usize>; 4],
    slot: usize,
    text: &str,
    out: &mut String,
) {
    if let Some(plan_idx) = slot_to_plan[slot]
        && let PreparedFont::Embedded(ref mut emb) = plans[plan_idx].prepared
    {
        emb.write_hex_glyphs(text, out);
        return;
    }
    out.push('(');
    write_pdf_escaped_winansi(text, out);
    out.push_str(") Tj\n");
}

fn render_page_stream(
    spec: PageLayoutSpec,
    cmds: &[DrawCmd],
    page_number_header: Option<usize>,
    plans: &mut [FontSlotPlan<'_>],
    slot_to_plan: &[Option<usize>; 4],
) -> String {
    let mut stream = String::with_capacity(cmds.len() * 64 + 64);

    if let Some(num) = page_number_header {
        let label = format!("{num}.");
        let x = (spec.right_edge_x - (label.len() as f32) * CHAR_WIDTH_PT).max(LEFT_MARGIN_PT);
        let y = spec.header_y();
        let _ = writeln!(stream, "BT");
        let _ = writeln!(stream, "/F1 {FONT_SIZE_PT} Tf");
        let _ = writeln!(stream, "1 0 0 1 {x:.2} {y:.2} Tm");
        write_text_tj(plans, slot_to_plan, 0, &label, &mut stream);
        stream.push_str("ET\n");
    }

    for cmd in cmds {
        let mut cursor_x = cmd.x;
        let mut underlines: Vec<(f32, f32)> = Vec::new();
        let mut strikethroughs: Vec<(f32, f32)> = Vec::new();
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
            let slot = style_slot(seg.style);
            let font = FONT_RESOURCE_NAMES[slot];
            let _ = writeln!(stream, "{font} {FONT_SIZE_PT} Tf");
            let _ = writeln!(stream, "1 0 0 1 {cursor_x:.2} {:.2} Tm", cmd.y);
            write_text_tj(plans, slot_to_plan, slot, &seg.text, &mut stream);
            if seg.style & STYLE_UNDERLINE != 0 {
                underlines.push((cursor_x, cursor_x + seg_w));
            }
            if seg.style & STYLE_STRIKETHROUGH != 0 {
                strikethroughs.push((cursor_x, cursor_x + seg_w));
            }
            cursor_x += seg_w;
        }
        stream.push_str("ET\n");
        if !underlines.is_empty() || !strikethroughs.is_empty() {
            stream.push_str("0.6 w\n");
            let uy = cmd.y - 1.8;
            for (x1, x2) in underlines {
                let _ = writeln!(stream, "{x1:.2} {uy:.2} m {x2:.2} {uy:.2} l S");
            }
            let sy = cmd.y + FONT_SIZE_PT * 0.30;
            for (x1, x2) in strikethroughs {
                let _ = writeln!(stream, "{x1:.2} {sy:.2} m {x2:.2} {sy:.2} l S");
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
    // Per PDF 1.4 §5.8, /FontFile2 is valid only for TrueType outlines (`glyf` + `loca`).
    // Reject CFF `.otf` fonts cleanly so callers fall back to Standard-14 instead of invalid PDF.
    if font.table_data(Tag::new(b"glyf")).is_none()
        || font.table_data(Tag::new(b"loca")).is_none()
    {
        return None;
    }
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
        upem,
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
) -> (Vec<FontSlotPlan<'a>>, [Option<usize>; 4], usize) {
    let mut plans = Vec::with_capacity(4);
    let mut slot_to_plan = [None; 4];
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
                PreparedFont::Embedded(EmbeddedSlotState {
                    base_name: TRUETYPE_BASE_NAMES[slot],
                    metrics,
                    raw_ttf,
                    char_to_gid: HashMap::new(),
                    used_gids: BTreeSet::from([0u16]),
                    to_unicode: BTreeMap::new(),
                }),
                5usize,
            ),
            None => (
                PreparedFont::Standard14 {
                    base_name: STANDARD14_BASE_NAMES[slot],
                },
                1usize,
            ),
        };
        slot_to_plan[slot] = Some(plans.len());
        plans.push(FontSlotPlan {
            slot,
            font_obj_id: next_id,
            prepared,
        });
        next_id += obj_count;
    }
    (plans, slot_to_plan, next_id)
}

fn compress_flate(raw: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::with_capacity(raw.len() / 2), Compression::fast());
    let _ = encoder.write_all(raw);
    encoder.finish().unwrap_or_default()
}

fn build_tounicode_cmap(to_unicode: &BTreeMap<u16, char>) -> String {
    let mut cmap = String::with_capacity(320 + to_unicode.len() * 20);
    cmap.push_str(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    let entries: Vec<(u16, char)> = to_unicode.iter().map(|(&g, &c)| (g, c)).collect();
    for chunk in entries.chunks(100) {
        let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
        for &(gid, ch) in chunk {
            let mut utf16 = [0u16; 2];
            let units = ch.encode_utf16(&mut utf16);
            let _ = write!(cmap, "<{gid:04X}> <");
            for &unit in units.iter() {
                let _ = write!(cmap, "{unit:04X}");
            }
            cmap.push_str(">\n");
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    cmap
}

fn build_cid_widths_clause(raw_ttf: &[u8], upem: u16, used_gids: &BTreeSet<u16>) -> String {
    let Ok(font) = skrifa::FontRef::new(raw_ttf) else {
        return String::new();
    };
    let Ok(hmtx) = font.hmtx() else {
        return String::new();
    };
    let scale = 1000.0 / f64::from(upem);
    let mut entries = String::new();
    for &gid in used_gids {
        if let Some(adv) = hmtx.advance(GlyphId::from(gid)) {
            let scaled = (f64::from(adv) * scale).round() as i32;
            if scaled != MONO_WIDTH_10CPI {
                let _ = write!(entries, "{gid} [{scaled}] ");
            }
        }
    }
    if entries.is_empty() {
        String::new()
    } else {
        format!(" /W [ {entries}]")
    }
}

fn write_embedded_type0_font(
    font_id: usize,
    emb: &EmbeddedSlotState<'_>,
    out: &mut Vec<u8>,
    offsets: &mut [usize],
) {
    let cid_id = font_id + 1;
    let desc_id = font_id + 2;
    let stream_id = font_id + 3;
    let tounicode_id = font_id + 4;

    let subset_bytes = subset_truetype_preserve_gids(emb.raw_ttf, &emb.used_gids);
    let (font_bytes, font_name) = match subset_bytes.as_deref() {
        Some(sub) => (
            sub,
            format!("{}+{}", subset_prefix_tag(&emb.used_gids), emb.base_name),
        ),
        None => (emb.raw_ttf, emb.base_name.to_owned()),
    };
    let w_clause = build_cid_widths_clause(emb.raw_ttf, emb.metrics.upem, &emb.used_gids);

    offsets[font_id] = out.len();
    let type0_obj = format!(
        "{font_id} 0 obj\n<< /Type /Font /Subtype /Type0 /BaseFont /{font_name} /Encoding /Identity-H /DescendantFonts [{cid_id} 0 R] /ToUnicode {tounicode_id} 0 R >>\nendobj\n"
    );
    out.extend_from_slice(type0_obj.as_bytes());

    offsets[cid_id] = out.len();
    let cid_obj = format!(
        "{cid_id} 0 obj\n<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{font_name} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {desc_id} 0 R /DW {MONO_WIDTH_10CPI}{w_clause} /CIDToGIDMap /Identity >>\nendobj\n"
    );
    out.extend_from_slice(cid_obj.as_bytes());

    offsets[desc_id] = out.len();
    let [x0, y0, x1, y1] = emb.metrics.bbox;
    let desc_obj = format!(
        "{desc_id} 0 obj\n<< /Type /FontDescriptor /FontName /{font_name} /Flags {} /FontBBox [{x0} {y0} {x1} {y1}] /ItalicAngle {:.1} /Ascent {} /Descent {} /CapHeight {} /StemV {} /FontFile2 {stream_id} 0 R >>\nendobj\n",
        emb.metrics.flags,
        emb.metrics.italic_angle,
        emb.metrics.ascent,
        emb.metrics.descent,
        emb.metrics.cap_height,
        emb.metrics.stem_v,
    );
    out.extend_from_slice(desc_obj.as_bytes());

    let compressed_ttf = compress_flate(font_bytes);
    offsets[stream_id] = out.len();
    let stream_head = format!(
        "{stream_id} 0 obj\n<< /Length {} /Length1 {} /Filter /FlateDecode >>\nstream\n",
        compressed_ttf.len(),
        font_bytes.len(),
    );
    out.extend_from_slice(stream_head.as_bytes());
    out.extend_from_slice(&compressed_ttf);
    out.extend_from_slice(b"\nendstream\nendobj\n");

    let cmap = build_tounicode_cmap(&emb.to_unicode);
    let compressed_cmap = compress_flate(cmap.as_bytes());
    offsets[tounicode_id] = out.len();
    let cmap_head = format!(
        "{tounicode_id} 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n",
        compressed_cmap.len(),
    );
    out.extend_from_slice(cmap_head.as_bytes());
    out.extend_from_slice(&compressed_cmap);
    out.extend_from_slice(b"\nendstream\nendobj\n");
}

fn write_font_objects(plans: &[FontSlotPlan<'_>], out: &mut Vec<u8>, offsets: &mut [usize]) {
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
            PreparedFont::Embedded(emb) => {
                write_embedded_type0_font(plan.font_obj_id, emb, out, offsets);
            }
        }
    }
}

pub(super) fn encode_pdf_1_4(
    spec: PageLayoutSpec,
    title_page: Option<&[DrawCmd]>,
    body_pages: &[Vec<DrawCmd>],
    fonts: Option<&CourierPrimePdfFonts>,
    show_first_page_number: bool,
) -> Vec<u8> {
    let has_any_header = if show_first_page_number {
        !body_pages.is_empty()
    } else {
        body_pages.len() > 1
    };
    let used_styles = collect_used_styles(title_page, body_pages, has_any_header);
    let (mut font_plans, slot_to_plan, first_page_stream_id) = plan_font_slots(used_styles, fonts);

    let mut rendered_streams: Vec<String> =
        Vec::with_capacity(usize::from(title_page.is_some()) + body_pages.len());
    if let Some(tp_cmds) = title_page {
        rendered_streams.push(render_page_stream(
            spec,
            tp_cmds,
            None,
            &mut font_plans,
            &slot_to_plan,
        ));
    }
    for (body_idx, cmds) in body_pages.iter().enumerate() {
        let page_num = body_idx + 1;
        let header = (page_num > 1 || show_first_page_number).then_some(page_num);
        rendered_streams.push(render_page_stream(
            spec,
            cmds,
            header,
            &mut font_plans,
            &slot_to_plan,
        ));
    }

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

    // 3..(first_page_stream_id): Used font objects (subsetted Type0 TrueType or Standard-14).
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

        let compressed = compress_flate(stream.as_bytes());
        offsets[stream_id] = out.len();
        let s_head = format!(
            "{stream_id} 0 obj\n<< /Length {} /Filter /FlateDecode >>\nstream\n",
            compressed.len()
        );
        out.extend_from_slice(s_head.as_bytes());
        out.extend_from_slice(&compressed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tounicode_cmap_chunks_at_100_and_encodes_utf16be_surrogate_pairs() {
        let mut map = BTreeMap::new();
        for idx in 1u16..=105 {
            let ch = char::from_u32(0x0100 + u32::from(idx)).unwrap();
            map.insert(idx, ch);
        }
        map.insert(200, '\u{1F600}');

        let cmap = build_tounicode_cmap(&map);
        assert!(cmap.contains("100 beginbfchar\n"), "{cmap}");
        assert!(cmap.contains("6 beginbfchar\n"), "{cmap}");
        assert!(cmap.contains("<00C8> <D83DDE00>\n"), "{cmap}");
    }
}
