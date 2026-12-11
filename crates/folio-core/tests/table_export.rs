use flate2::read::DeflateDecoder;
use folio_core::{excel_col_name, table_to_csv, table_to_xlsx};
use std::collections::BTreeMap;
use std::io::Read;

/// Minimal strict ZIP parser validating local headers, central directory, EOCD, and CRC-32.
fn unpack_zip_and_verify_crc(bytes: &[u8]) -> BTreeMap<String, String> {
    assert!(bytes.len() >= 22, "zip archive too short");
    let eocd_pos = bytes
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .expect("missing EOCD signature");
    let entry_count = u16::from_le_bytes([bytes[eocd_pos + 10], bytes[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        bytes[eocd_pos + 12],
        bytes[eocd_pos + 13],
        bytes[eocd_pos + 14],
        bytes[eocd_pos + 15],
    ]) as usize;
    let cd_offset = u32::from_le_bytes([
        bytes[eocd_pos + 16],
        bytes[eocd_pos + 17],
        bytes[eocd_pos + 18],
        bytes[eocd_pos + 19],
    ]) as usize;
    assert_eq!(cd_offset + cd_size, eocd_pos, "central dir bounds mismatch");

    let mut files = BTreeMap::new();
    let mut cd_cursor = cd_offset;
    for _ in 0..entry_count {
        assert_eq!(&bytes[cd_cursor..cd_cursor + 4], &[0x50, 0x4b, 0x01, 0x02]);
        let method = u16::from_le_bytes([bytes[cd_cursor + 10], bytes[cd_cursor + 11]]);
        let expected_crc = u32::from_le_bytes([
            bytes[cd_cursor + 16],
            bytes[cd_cursor + 17],
            bytes[cd_cursor + 18],
            bytes[cd_cursor + 19],
        ]);
        let comp_size = u32::from_le_bytes([
            bytes[cd_cursor + 20],
            bytes[cd_cursor + 21],
            bytes[cd_cursor + 22],
            bytes[cd_cursor + 23],
        ]) as usize;
        let uncomp_size = u32::from_le_bytes([
            bytes[cd_cursor + 24],
            bytes[cd_cursor + 25],
            bytes[cd_cursor + 26],
            bytes[cd_cursor + 27],
        ]) as usize;
        let name_len = u16::from_le_bytes([bytes[cd_cursor + 28], bytes[cd_cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cd_cursor + 30], bytes[cd_cursor + 31]]) as usize;
        let comment_len =
            u16::from_le_bytes([bytes[cd_cursor + 32], bytes[cd_cursor + 33]]) as usize;
        let local_off = u32::from_le_bytes([
            bytes[cd_cursor + 42],
            bytes[cd_cursor + 43],
            bytes[cd_cursor + 44],
            bytes[cd_cursor + 45],
        ]) as usize;
        let name = std::str::from_utf8(&bytes[cd_cursor + 46..cd_cursor + 46 + name_len])
            .expect("utf8 filename")
            .to_owned();
        cd_cursor += 46 + name_len + extra_len + comment_len;

        assert_eq!(&bytes[local_off..local_off + 4], &[0x50, 0x4b, 0x03, 0x04]);
        let l_name_len = u16::from_le_bytes([bytes[local_off + 26], bytes[local_off + 27]]) as usize;
        let l_extra_len =
            u16::from_le_bytes([bytes[local_off + 28], bytes[local_off + 29]]) as usize;
        let data_start = local_off + 30 + l_name_len + l_extra_len;
        let comp_slice = &bytes[data_start..data_start + comp_size];

        let mut plain = Vec::with_capacity(uncomp_size);
        match method {
            0 => plain.extend_from_slice(comp_slice),
            8 => {
                DeflateDecoder::new(comp_slice)
                    .read_to_end(&mut plain)
                    .expect("valid deflate stream");
            }
            other => panic!("unexpected compression method {other}"),
        }
        assert_eq!(plain.len(), uncomp_size, "uncompressed size for {name}");
        let mut crc = flate2::Crc::new();
        crc.update(&plain);
        assert_eq!(crc.sum(), expected_crc, "crc32 mismatch for {name}");
        files.insert(name, String::from_utf8(plain).expect("utf8 xml"));
    }
    assert_eq!(cd_cursor, eocd_pos);
    files
}

#[test]
fn table_to_csv_escapes_rfc4180_special_characters_and_pads_ragged_rows() {
    let headers = vec!["Item".into(), "Notes, \"Quoted\"".into(), "Value".into()];
    let rows = vec![
        vec!["Alpha".into(), "plain".into(), "42".into()],
        vec!["Beta, Inc.".into(), "line1\nline2".into()],
        vec!["Gamma".into(), "say \"hi\"\r".into(), "3.14".into()],
    ];
    let csv = table_to_csv(&headers, &rows);
    assert_eq!(
        csv,
        "Item,\"Notes, \"\"Quoted\"\"\",Value\r\nAlpha,plain,42\r\n\"Beta, Inc.\",\"line1\nline2\",\r\nGamma,\"say \"\"hi\"\"\r\",3.14\r\n"
    );
    assert_eq!(table_to_csv(&[], &[]), "");
    assert_eq!(table_to_csv(&["OnlyHeader".into()], &[]), "OnlyHeader\r\n");
    assert_eq!(
        table_to_csv(&[], &[vec!["OnlyBody".into()]]),
        "OnlyBody\r\n"
    );
}

#[test]
fn table_to_xlsx_builds_valid_ooxml_workbook_with_styled_headers_numbers_and_xml_escaping() {
    let headers = vec!["Name".into(), "Count".into(), "Zip".into(), "Note".into()];
    let rows = vec![
        vec![
            "A & B <C>".into(),
            "42.5".into(),
            "01234".into(),
            "\"quoted\" 'apostrophe'\x07".into(),
        ],
        vec!["Neg".into(), "-10".into(), "0".into(), "  padded  ".into()],
    ];
    let bytes = table_to_xlsx(&headers, &rows);
    let files = unpack_zip_and_verify_crc(&bytes);
    assert!(files.contains_key("[Content_Types].xml"));
    assert!(files.contains_key("_rels/.rels"));
    assert!(files.contains_key("xl/workbook.xml"));
    assert!(files.contains_key("xl/_rels/workbook.xml.rels"));
    assert!(files.contains_key("xl/styles.xml"));
    let sheet = files.get("xl/worksheets/sheet1.xml").expect("sheet1.xml");

    assert!(sheet.contains("<c r=\"A1\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">Name</t></is></c>"));
    assert!(sheet.contains("<c r=\"A2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">A &amp; B &lt;C&gt;</t></is></c>"));
    assert!(sheet.contains("<c r=\"B2\"><v>42.5</v></c>"));
    assert!(sheet.contains("<c r=\"C2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">01234</t></is></c>"));
    assert!(sheet.contains("&quot;quoted&quot; &apos;apostrophe&apos;"));
    assert!(!sheet.contains('\x07'), "illegal XML control chars must be stripped");
    assert!(sheet.contains("<c r=\"B3\"><v>-10</v></c>"));
    assert!(sheet.contains("<c r=\"C3\"><v>0</v></c>"));
    assert!(sheet.contains("<c r=\"D3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">  padded  </t></is></c>"));
}

#[test]
fn table_to_xlsx_handles_empty_table_column_widths_and_non_numeric_edge_strings() {
    // Empty table omits `<cols>` completely.
    let empty_files = unpack_zip_and_verify_crc(&table_to_xlsx(&[], &[]));
    let empty_sheet = empty_files.get("xl/worksheets/sheet1.xml").unwrap();
    assert!(!empty_sheet.contains("<cols>"));
    assert!(empty_sheet.contains("<sheetData></sheetData>"));

    // Column width sizing and strict non-numeric edge strings (`-`, `.5`, `5.`, `1.2.3`, `00`, `0.5`).
    let headers = vec!["LongHeader12".into(), "B".into()];
    let rows = vec![
        vec!["-".into(), "FifteenCharCell".into()],
        vec![".5".into(), "5.".into()],
        vec!["1.2.3".into(), "0.5".into()],
    ];
    let files = unpack_zip_and_verify_crc(&table_to_xlsx(&headers, &rows));
    let sheet = files.get("xl/worksheets/sheet1.xml").unwrap();
    // Col 1 driven by 12-char header -> 12 + 3 = 15; Col 2 driven by 15-char body cell -> 15 + 2 = 17.
    assert!(sheet.contains("<col min=\"1\" max=\"1\" width=\"15\" customWidth=\"1\"/>"));
    assert!(sheet.contains("<col min=\"2\" max=\"2\" width=\"17\" customWidth=\"1\"/>"));
    assert!(sheet.contains("<c r=\"A2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">-</t></is></c>"));
    assert!(sheet.contains("<c r=\"A3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">.5</t></is></c>"));
    assert!(sheet.contains("<c r=\"B3\" t=\"inlineStr\"><is><t xml:space=\"preserve\">5.</t></is></c>"));
    assert!(sheet.contains("<c r=\"A4\" t=\"inlineStr\"><is><t xml:space=\"preserve\">1.2.3</t></is></c>"));
    assert!(sheet.contains("<c r=\"B4\"><v>0.5</v></c>"));
}

#[test]
fn excel_col_name_maps_zero_based_indices_across_single_and_multi_letter_boundaries() {
    assert_eq!(excel_col_name(0), "A");
    assert_eq!(excel_col_name(25), "Z");
    assert_eq!(excel_col_name(26), "AA");
    assert_eq!(excel_col_name(27), "AB");
    assert_eq!(excel_col_name(51), "AZ");
    assert_eq!(excel_col_name(52), "BA");
    assert_eq!(excel_col_name(701), "ZZ");
    assert_eq!(excel_col_name(702), "AAA");
}
