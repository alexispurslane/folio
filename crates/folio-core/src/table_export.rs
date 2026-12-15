//! Portable CSV (RFC 4180) and Excel OOXML (`.xlsx`) table exporters.

use flate2::write::DeflateEncoder;
use flate2::{Compression, Crc};
use std::io::Write;

/// Converts a zero-based column index into an Excel column label (`0 -> "A"`, `26 -> "AA"`).
pub fn excel_col_name(mut col_idx: usize) -> String {
    let mut rev = Vec::with_capacity(4);
    loop {
        rev.push(b'A' + (col_idx % 26) as u8);
        if col_idx < 26 {
            break;
        }
        col_idx = (col_idx / 26) - 1;
    }
    rev.reverse();
    String::from_utf8(rev).expect("ASCII column letters")
}

/// Serializes table headers and body rows into RFC 4180 CSV with CRLF line endings.
///
/// Ragged rows are padded with empty cells to the maximum column width across `headers` and
/// `rows`. Returns an empty string when both `headers` and `rows` are empty.
pub fn table_to_csv(headers: &[String], rows: &[Vec<String>]) -> String {
    if headers.is_empty() && rows.is_empty() {
        return String::new();
    }
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut out = String::new();
    if !headers.is_empty() {
        write_csv_row(&mut out, headers, col_count);
    }
    for row in rows {
        write_csv_row(&mut out, row, col_count);
    }
    out
}

fn write_csv_row(out: &mut String, cells: &[String], col_count: usize) {
    for col in 0..col_count {
        if col > 0 {
            out.push(',');
        }
        let cell = cells.get(col).map_or("", String::as_str);
        write_csv_cell(out, cell);
    }
    out.push_str("\r\n");
}

fn write_csv_cell(out: &mut String, cell: &str) {
    let needs_quotes = cell
        .bytes()
        .any(|b| matches!(b, b',' | b'"' | b'\n' | b'\r'));
    if !needs_quotes {
        out.push_str(cell);
        return;
    }
    out.push('"');
    for ch in cell.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}

/// Serializes table headers and body rows into a spec-compliant Excel `.xlsx` OOXML workbook.
pub fn table_to_xlsx(headers: &[String], rows: &[Vec<String>]) -> Vec<u8> {
    let sheet_xml = build_worksheet_xml(headers, rows);
    let entries: [(&str, &[u8]); 6] = [
        ("[Content_Types].xml", CONTENT_TYPES_XML.as_bytes()),
        ("_rels/.rels", ROOT_RELS_XML.as_bytes()),
        ("xl/workbook.xml", WORKBOOK_XML.as_bytes()),
        ("xl/_rels/workbook.xml.rels", WORKBOOK_RELS_XML.as_bytes()),
        ("xl/styles.xml", STYLES_XML.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet_xml.as_bytes()),
    ];
    build_zip_archive(&entries)
}

fn is_excel_number(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let unsigned = raw.strip_prefix('-').unwrap_or(raw);
    if unsigned.is_empty() || unsigned.starts_with('.') || unsigned.ends_with('.') {
        return false;
    }
    if unsigned.starts_with('0') && unsigned.len() > 1 && !unsigned.starts_with("0.") {
        return false;
    }
    if !unsigned.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return false;
    }
    if count_significant_decimal_digits(unsigned) > 15 {
        return false;
    }
    raw.parse::<f64>().is_ok_and(f64::is_finite)
}

fn count_significant_decimal_digits(unsigned: &str) -> usize {
    let mut seen_nonzero = false;
    let mut count = 0usize;
    for b in unsigned.bytes() {
        if b == b'.' {
            continue;
        }
        if !seen_nonzero {
            if b == b'0' {
                continue;
            }
            seen_nonzero = true;
        }
        count += 1;
    }
    count
}

fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\u{fffe}' | '\u{ffff}' => {}
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

fn build_worksheet_xml(headers: &[String], rows: &[Vec<String>]) -> String {
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut col_widths = vec![10usize; col_count];
    for (c, h) in headers.iter().enumerate() {
        col_widths[c] = col_widths[c].max(h.chars().count() + 3);
    }
    for row in rows {
        for (c, cell) in row.iter().enumerate() {
            col_widths[c] = col_widths[c].max(cell.chars().count() + 2);
        }
    }

    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">",
    );
    if col_count > 0 {
        xml.push_str("<cols>");
        for (c, w) in col_widths.iter().enumerate() {
            let idx = c + 1;
            let clamped = (*w).clamp(10, 48);
            xml.push_str(&format!(
                "<col min=\"{idx}\" max=\"{idx}\" width=\"{clamped}\" customWidth=\"1\"/>"
            ));
        }
        xml.push_str("</cols>");
    }
    xml.push_str("<sheetData>");

    let mut row_num = 1usize;
    if !headers.is_empty() {
        write_xlsx_row(&mut xml, row_num, headers, col_count, true);
        row_num += 1;
    }
    for row in rows {
        write_xlsx_row(&mut xml, row_num, row, col_count, false);
        row_num += 1;
    }

    xml.push_str("</sheetData></worksheet>");
    xml
}

fn write_xlsx_row(
    xml: &mut String,
    row_num: usize,
    cells: &[String],
    col_count: usize,
    is_header: bool,
) {
    xml.push_str(&format!("<row r=\"{row_num}\">"));
    for col in 0..col_count {
        let cell_ref = format!("{}{}", excel_col_name(col), row_num);
        let raw = cells.get(col).map_or("", String::as_str);
        if is_header {
            let escaped = escape_xml_text(raw);
            xml.push_str(&format!(
                "<c r=\"{cell_ref}\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{escaped}</t></is></c>"
            ));
        } else if is_excel_number(raw) {
            xml.push_str(&format!("<c r=\"{cell_ref}\"><v>{raw}</v></c>"));
        } else {
            let escaped = escape_xml_text(raw);
            xml.push_str(&format!(
                "<c r=\"{cell_ref}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{escaped}</t></is></c>"
            ));
        }
    }
    xml.push_str("</row>");
}

struct ZipEntryMeta<'a> {
    name: &'a [u8],
    crc: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_offset: u32,
}

/// Encodes `(path, plain_bytes)` pairs into a deterministic DEFLATE-compressed ZIP archive.
pub fn build_zip_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let count = u16::try_from(entries.len()).expect("ZIP archive entry count exceeds u16::MAX");
    let mut out = Vec::new();
    let mut metas = Vec::with_capacity(entries.len());

    for &(name_str, plain) in entries {
        let name = name_str.as_bytes();
        let name_len =
            u16::try_from(name.len()).expect("ZIP archive entry name length exceeds u16::MAX");
        let mut crc_hasher = Crc::new();
        crc_hasher.update(plain);
        let crc = crc_hasher.sum();

        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(plain).expect("deflate write to Vec");
        let compressed = enc.finish().expect("deflate finish");

        let local_offset =
            u32::try_from(out.len()).expect("ZIP archive local header offset exceeds u32::MAX");
        let comp_size = u32::try_from(compressed.len())
            .expect("ZIP archive compressed entry size exceeds u32::MAX");
        let uncomp_size = u32::try_from(plain.len())
            .expect("ZIP archive uncompressed entry size exceeds u32::MAX");

        // Local file header (PK\x03\x04)
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&8u16.to_le_bytes()); // compression: deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date (2022-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name);
        out.extend_from_slice(&compressed);

        metas.push(ZipEntryMeta {
            name,
            crc,
            comp_size,
            uncomp_size,
            local_offset,
        });
    }

    let cd_offset =
        u32::try_from(out.len()).expect("ZIP archive central directory offset exceeds u32::MAX");
    for meta in &metas {
        let name_len =
            u16::try_from(meta.name.len()).expect("ZIP archive entry name length exceeds u16::MAX");
        // Central directory file header (PK\x01\x02)
        out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&8u16.to_le_bytes()); // deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&meta.crc.to_le_bytes());
        out.extend_from_slice(&meta.comp_size.to_le_bytes());
        out.extend_from_slice(&meta.uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&meta.local_offset.to_le_bytes());
        out.extend_from_slice(meta.name);
    }

    let cd_end = u32::try_from(out.len()).expect("ZIP archive total size exceeds u32::MAX");
    let cd_size = cd_end - cd_offset;
    // End of central directory record (PK\x05\x06)
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk num
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

const CONTENT_TYPES_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\
<Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
<Override PartName=\"/xl/worksheets/sheet1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>\
<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
</Types>";

const ROOT_RELS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
</Relationships>";

const WORKBOOK_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\
<sheets><sheet name=\"Table\" sheetId=\"1\" r:id=\"rId1\"/></sheets>\
</workbook>";

const WORKBOOK_RELS_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet1.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\
</Relationships>";

const STYLES_XML: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\
<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
<fonts count=\"2\">\
<font><sz val=\"11\"/><name val=\"Calibri\"/></font>\
<font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font>\
</fonts>\
<fills count=\"3\">\
<fill><patternFill patternType=\"none\"/></fill>\
<fill><patternFill patternType=\"gray125\"/></fill>\
<fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFF3F1EC\"/></patternFill></fill>\
</fills>\
<borders count=\"2\">\
<border><left/><right/><top/><bottom/><diagonal/></border>\
<border><left/><right/><top/><bottom style=\"thin\"><color rgb=\"FFD6D3D1\"/></bottom><diagonal/></border>\
</borders>\
<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
<cellXfs count=\"2\">\
<xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\
<xf numFmtId=\"0\" fontId=\"1\" fillId=\"2\" borderId=\"1\" xfId=\"0\" applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\"/>\
</cellXfs>\
</styleSheet>";
