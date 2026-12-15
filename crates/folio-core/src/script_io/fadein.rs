//! Stateless Fade In (`.fadein` ZIP archive) and Open Screenplay Format (`.osf` XML)
//! screenplay importer.

use super::xml::{
    XmlElement, XmlNode, collect_element_text, collect_plain_text, parse_xml_document,
};
use crate::document::{
    AnnotatedBlock, BlockComment, BlockData, BlockFlags, DocumentBuffer, DocumentMetadata,
    ScriptElementKind,
};
use flate2::Crc;
use flate2::read::DeflateDecoder;
use std::io::Read as _;

/// Strict cap on decompressed `document.xml` size (64 MiB) to reject zip bombs cleanly.
const MAX_UNCOMPRESSED_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum Central Directory entries inspected in one `.fadein` archive.
const MAX_ZIP_ENTRIES: usize = 4_096;
/// Minimum End-of-Central-Directory (EOCD) record size in bytes.
const EOCD_MIN_LEN: usize = 22;
/// Maximum ZIP comment length (u16::MAX) plus EOCD fixed header length.
const EOCD_MAX_SEARCH_LEN: usize = 65_535 + EOCD_MIN_LEN;

const ZIP_LOCAL_SIG: u32 = 0x0403_4b50;
const ZIP_CENTRAL_SIG: u32 = 0x0201_4b50;
const ZIP_EOCD_SIG: u32 = 0x0605_4b50;

/// Imports a Fade In `.fadein` ZIP archive (unpacking `document.xml` with Store or Deflate
/// and enforcing a 64 MiB uncompressed size cap) into a typed [`DocumentBuffer`].
pub fn import_fadein(bytes: &[u8]) -> Result<DocumentBuffer, String> {
    let xml_bytes = extract_fadein_document_xml(bytes)?;
    let xml = std::str::from_utf8(&xml_bytes)
        .map_err(|_| "Fade In document.xml is not valid UTF-8".to_owned())?;
    import_osf_xml(xml)
}

/// Imports an Open Screenplay Format (`.osf`) XML `<document>` string into a typed
/// [`DocumentBuffer`].
pub fn import_osf_xml(xml: &str) -> Result<DocumentBuffer, String> {
    let clean = xml.strip_prefix('\u{feff}').unwrap_or(xml);
    let root = parse_xml_document(clean)?;
    if !root.name.eq_ignore_ascii_case("document") {
        return Err(format!(
            "expected <document> root element, found <{}>",
            root.name
        ));
    }

    let paragraphs_el = root
        .find_child("paragraphs")
        .ok_or_else(|| "missing <paragraphs> element inside <document>".to_owned())?;

    let mut blocks = parse_osf_paragraphs(paragraphs_el);
    if let Some(meta) = root.find_child("titlepage").and_then(parse_osf_title_page) {
        blocks.insert(0, AnnotatedBlock::plain(BlockData::document_metadata(meta)));
    }
    Ok(DocumentBuffer::from_annotated_blocks(blocks))
}

// =============================================================================
// Bounded zero-extra-dep ZIP reader (Store method 0 + Deflate method 8)
// =============================================================================

const ZIP_FLAG_ENCRYPTED: u16 = 0x0001;

struct ZipCentralEntry {
    flags: u16,
    method: u16,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    local_offset: u32,
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn find_eocd(bytes: &[u8]) -> Result<(usize, usize, usize, usize), String> {
    if bytes.len() < EOCD_MIN_LEN {
        return Err("invalid Fade In ZIP archive: file too short".to_owned());
    }
    let search_start = bytes.len().saturating_sub(EOCD_MAX_SEARCH_LEN);
    let max_pos = bytes.len() - EOCD_MIN_LEN;
    for pos in (search_start..=max_pos).rev() {
        if read_u32_le(bytes, pos) != Some(ZIP_EOCD_SIG) {
            continue;
        }
        let comment_len = usize::from(read_u16_le(bytes, pos + 20).unwrap_or(0));
        if pos + EOCD_MIN_LEN + comment_len != bytes.len() {
            continue;
        }
        let entry_count = read_u16_le(bytes, pos + 10).unwrap_or(0);
        let cd_size = read_u32_le(bytes, pos + 12).unwrap_or(0);
        let cd_offset = read_u32_le(bytes, pos + 16).unwrap_or(0);
        if entry_count == u16::MAX || cd_size == u32::MAX || cd_offset == u32::MAX {
            return Err("ZIP64 Fade In archives are not supported".to_owned());
        }
        let cd_start = cd_offset as usize;
        let cd_end = cd_start
            .checked_add(cd_size as usize)
            .ok_or_else(|| "invalid ZIP central directory bounds".to_owned())?;
        if cd_end > pos {
            return Err("invalid ZIP central directory offset".to_owned());
        }
        return Ok((usize::from(entry_count), cd_start, cd_end, pos));
    }
    Err("invalid Fade In ZIP archive: missing End of Central Directory".to_owned())
}

fn normalize_zip_entry_name(raw: &str) -> String {
    let replaced = raw.replace('\\', "/");
    replaced
        .trim_start_matches("./")
        .trim_start_matches('/')
        .to_owned()
}

fn find_document_xml_entry(bytes: &[u8]) -> Result<ZipCentralEntry, String> {
    let (entry_count, cd_start, cd_end, _eocd) = find_eocd(bytes)?;
    let limit = entry_count.min(MAX_ZIP_ENTRIES);
    let mut cursor = cd_start;
    let mut fallback: Option<ZipCentralEntry> = None;

    for _ in 0..limit {
        if cursor >= cd_end {
            break;
        }
        if read_u32_le(bytes, cursor) != Some(ZIP_CENTRAL_SIG) {
            return Err("corrupt ZIP central directory header".to_owned());
        }
        let flags = read_u16_le(bytes, cursor + 8)
            .ok_or_else(|| "truncated ZIP central directory header".to_owned())?;
        let method = read_u16_le(bytes, cursor + 10)
            .ok_or_else(|| "truncated ZIP central directory header".to_owned())?;
        let crc32 = read_u32_le(bytes, cursor + 16)
            .ok_or_else(|| "truncated ZIP central directory header".to_owned())?;
        let comp_size = read_u32_le(bytes, cursor + 20)
            .ok_or_else(|| "truncated ZIP central directory header".to_owned())?;
        let uncomp_size = read_u32_le(bytes, cursor + 24)
            .ok_or_else(|| "truncated ZIP central directory header".to_owned())?;
        let name_len = usize::from(
            read_u16_le(bytes, cursor + 28)
                .ok_or_else(|| "truncated ZIP central directory header".to_owned())?,
        );
        let extra_len = usize::from(
            read_u16_le(bytes, cursor + 30)
                .ok_or_else(|| "truncated ZIP central directory header".to_owned())?,
        );
        let comment_len = usize::from(
            read_u16_le(bytes, cursor + 32)
                .ok_or_else(|| "truncated ZIP central directory header".to_owned())?,
        );
        let local_offset = read_u32_le(bytes, cursor + 42)
            .ok_or_else(|| "truncated ZIP central directory header".to_owned())?;

        let name_start = cursor
            .checked_add(46)
            .ok_or_else(|| "ZIP header offset overflow".to_owned())?;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| "ZIP filename offset overflow".to_owned())?;
        let next_cursor = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or_else(|| "ZIP header advance overflow".to_owned())?;
        if next_cursor > cd_end {
            return Err("truncated ZIP central directory entry".to_owned());
        }

        let name_bytes = &bytes[name_start..name_end];
        let norm = normalize_zip_entry_name(&String::from_utf8_lossy(name_bytes));
        let entry = ZipCentralEntry {
            flags,
            method,
            crc32,
            comp_size,
            uncomp_size,
            local_offset,
        };
        if norm.eq_ignore_ascii_case("document.xml") {
            return Ok(entry);
        }
        if fallback.is_none()
            && norm
                .rsplit('/')
                .next()
                .is_some_and(|leaf| leaf.eq_ignore_ascii_case("document.xml"))
        {
            fallback = Some(entry);
        }
        cursor = next_cursor;
    }

    fallback.ok_or_else(|| "Fade In archive does not contain document.xml".to_owned())
}

fn extract_fadein_document_xml(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let entry = find_document_xml_entry(bytes)?;
    if (entry.flags & ZIP_FLAG_ENCRYPTED) != 0 {
        return Err("encrypted Fade In archives are not supported".to_owned());
    }
    if u64::from(entry.uncomp_size) > MAX_UNCOMPRESSED_BYTES {
        return Err(format!(
            "Fade In document.xml exceeds {} MiB uncompressed size limit",
            MAX_UNCOMPRESSED_BYTES / (1024 * 1024)
        ));
    }

    let local = entry.local_offset as usize;
    if read_u32_le(bytes, local) != Some(ZIP_LOCAL_SIG) {
        return Err("corrupt ZIP local file header for document.xml".to_owned());
    }
    let local_flags =
        read_u16_le(bytes, local + 6).ok_or_else(|| "truncated ZIP local header".to_owned())?;
    if (local_flags & ZIP_FLAG_ENCRYPTED) != 0 {
        return Err("encrypted Fade In archives are not supported".to_owned());
    }
    let local_name_len = usize::from(
        read_u16_le(bytes, local + 26).ok_or_else(|| "truncated ZIP local header".to_owned())?,
    );
    let local_extra_len = usize::from(
        read_u16_le(bytes, local + 28).ok_or_else(|| "truncated ZIP local header".to_owned())?,
    );
    let data_start = local
        .checked_add(30)
        .and_then(|v| v.checked_add(local_name_len))
        .and_then(|v| v.checked_add(local_extra_len))
        .ok_or_else(|| "ZIP local data offset overflow".to_owned())?;
    let data_end = data_start
        .checked_add(entry.comp_size as usize)
        .ok_or_else(|| "ZIP compressed data size overflow".to_owned())?;
    let compressed = bytes
        .get(data_start..data_end)
        .ok_or_else(|| "truncated compressed data for document.xml".to_owned())?;

    let plain = decompress_zip_payload(entry.method, compressed, entry.uncomp_size)?;

    let mut crc = Crc::new();
    crc.update(&plain);
    if crc.sum() != entry.crc32 {
        return Err("Fade In document.xml failed CRC-32 integrity check".to_owned());
    }
    Ok(plain)
}

fn decompress_zip_payload(
    method: u16,
    compressed: &[u8],
    declared_uncomp: u32,
) -> Result<Vec<u8>, String> {
    match method {
        0 => {
            if compressed.len() as u64 > MAX_UNCOMPRESSED_BYTES {
                return Err("Fade In document.xml exceeds uncompressed size limit".to_owned());
            }
            if compressed.len() != declared_uncomp as usize {
                return Err("corrupt stored ZIP entry size mismatch".to_owned());
            }
            Ok(compressed.to_vec())
        }
        8 => {
            let cap = usize::try_from(u64::from(declared_uncomp).min(1024 * 1024)).unwrap_or(0);
            let mut out = Vec::with_capacity(cap);
            let mut decoder = DeflateDecoder::new(compressed).take(MAX_UNCOMPRESSED_BYTES + 1);
            decoder
                .read_to_end(&mut out)
                .map_err(|err| format!("failed to inflate Fade In document.xml: {err}"))?;
            if out.len() as u64 > MAX_UNCOMPRESSED_BYTES {
                return Err(format!(
                    "Fade In document.xml exceeds {} MiB uncompressed size limit",
                    MAX_UNCOMPRESSED_BYTES / (1024 * 1024)
                ));
            }
            if out.len() != declared_uncomp as usize {
                return Err("corrupt deflated ZIP entry size mismatch".to_owned());
            }
            Ok(out)
        }
        other => Err(format!(
            "unsupported ZIP compression method {other} in Fade In archive"
        )),
    }
}

// =============================================================================
// Open Screenplay Format (OSF) XML decoding
// =============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OsfDualMarker {
    None,
    FirstOrToggle,
    Second,
    FadeInPair,
}

enum OsfParaKind {
    Script(ScriptElementKind),
    Prose,
    SynopsisComment,
    NoteComment,
}

struct ParsedOsfItem {
    kind: OsfParaKind,
    text: String,
    dual: OsfDualMarker,
    omitted: bool,
    comments: Vec<BlockComment>,
}

fn is_truthy_attr(val: Option<&str>) -> bool {
    val.map(str::trim).is_some_and(|v| {
        v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
    })
}

fn parse_dual_marker(val: Option<&str>) -> OsfDualMarker {
    match val.map(str::trim).unwrap_or("") {
        "" | "0" => OsfDualMarker::None,
        s if s.eq_ignore_ascii_case("false") || s.eq_ignore_ascii_case("no") => OsfDualMarker::None,
        s if s == "2" || s.eq_ignore_ascii_case("right") => OsfDualMarker::Second,
        _ => OsfDualMarker::FirstOrToggle,
    }
}

fn parse_osf_style_kind(style_name: Option<&str>) -> OsfParaKind {
    match style_name.map(str::trim).unwrap_or("") {
        s if s.eq_ignore_ascii_case("Scene Heading") || s.eq_ignore_ascii_case("SceneHeading") => {
            OsfParaKind::Script(ScriptElementKind::SceneHeading)
        }
        s if s.eq_ignore_ascii_case("Action") => OsfParaKind::Script(ScriptElementKind::Action),
        s if s.eq_ignore_ascii_case("Character") => {
            OsfParaKind::Script(ScriptElementKind::Character)
        }
        s if s.eq_ignore_ascii_case("Parenthetical") => {
            OsfParaKind::Script(ScriptElementKind::Parenthetical)
        }
        s if s.eq_ignore_ascii_case("Dialogue") => OsfParaKind::Script(ScriptElementKind::Dialogue),
        s if s.eq_ignore_ascii_case("Transition") => {
            OsfParaKind::Script(ScriptElementKind::Transition)
        }
        s if s.eq_ignore_ascii_case("Shot") => OsfParaKind::Script(ScriptElementKind::Shot),
        s if s.eq_ignore_ascii_case("Synopsis") => OsfParaKind::SynopsisComment,
        s if s.eq_ignore_ascii_case("Note") => OsfParaKind::NoteComment,
        _ => OsfParaKind::Prose,
    }
}

fn parse_osf_paragraphs(paragraphs_el: &XmlElement) -> Vec<AnnotatedBlock> {
    let mut items: Vec<ParsedOsfItem> = Vec::new();
    for child in &paragraphs_el.children {
        let XmlNode::Element(el) = child else {
            continue;
        };
        if el.name.eq_ignore_ascii_case("para") {
            items.push(parse_osf_para(el));
        } else if el.name.eq_ignore_ascii_case("synopsis") {
            let body = collect_plain_text(el).trim().to_owned();
            if !body.is_empty() {
                items.push(ParsedOsfItem {
                    kind: OsfParaKind::SynopsisComment,
                    text: body,
                    dual: OsfDualMarker::None,
                    omitted: false,
                    comments: Vec::new(),
                });
            }
        } else if el.name.eq_ignore_ascii_case("note") || el.name.eq_ignore_ascii_case("scriptnote")
        {
            let body = collect_plain_text(el).trim().to_owned();
            if !body.is_empty() {
                let comments = vec![BlockComment::with_author(
                    BlockFlags::CRITIQUE,
                    el.attr("author"),
                    body,
                )];
                items.push(ParsedOsfItem {
                    kind: OsfParaKind::NoteComment,
                    text: String::new(),
                    dual: OsfDualMarker::None,
                    omitted: false,
                    comments,
                });
            }
        }
    }

    build_blocks_from_osf_items(items)
}

fn build_blocks_from_osf_items(items: Vec<ParsedOsfItem>) -> Vec<AnnotatedBlock> {
    let mut blocks: Vec<AnnotatedBlock> = Vec::new();
    let mut pending_comments: Vec<BlockComment> = Vec::new();
    let mut prev_turn_was_non_dual = false;
    let mut pending_fadein_dual_right = false;

    for (idx, item) in items.iter().enumerate() {
        match item.kind {
            OsfParaKind::SynopsisComment => {
                let body = item.text.trim();
                if !body.is_empty() {
                    attach_osf_comment(
                        &mut blocks,
                        &mut pending_comments,
                        BlockComment::new(BlockFlags::SYNOPSIS, body),
                    );
                }
                continue;
            }
            OsfParaKind::NoteComment => {
                if !item.comments.is_empty() {
                    for c in &item.comments {
                        attach_osf_comment(&mut blocks, &mut pending_comments, c.clone());
                    }
                } else if !item.text.trim().is_empty() {
                    attach_osf_comment(
                        &mut blocks,
                        &mut pending_comments,
                        BlockComment::new(BlockFlags::CRITIQUE, item.text.trim()),
                    );
                }
                continue;
            }
            OsfParaKind::Prose => {
                prev_turn_was_non_dual = false;
                pending_fadein_dual_right = false;
                let is_trailing_empty_sentinel = idx + 1 == items.len()
                    && !blocks.is_empty()
                    && item.text.is_empty()
                    && !item.omitted
                    && item.comments.is_empty()
                    && pending_comments.is_empty();
                if is_trailing_empty_sentinel {
                    continue;
                }
                let data = BlockData::text(item.text.clone());
                blocks.push(make_annotated_osf_block(
                    data,
                    item.omitted,
                    &item.comments,
                    &mut pending_comments,
                ));
            }
            OsfParaKind::Script(kind) => {
                let is_dual_right = resolve_osf_dual_right(
                    &items,
                    idx,
                    kind,
                    &mut prev_turn_was_non_dual,
                    &mut pending_fadein_dual_right,
                );

                let text = normalize_osf_script_text(kind, &item.text);
                let data = if is_dual_right {
                    BlockData::script_dual_character(text)
                } else {
                    BlockData::script(kind, text)
                };
                blocks.push(make_annotated_osf_block(
                    data,
                    item.omitted,
                    &item.comments,
                    &mut pending_comments,
                ));
            }
        }
    }

    if !pending_comments.is_empty() {
        let mut fallback = AnnotatedBlock::plain(BlockData::script(ScriptElementKind::Action, ""));
        for c in pending_comments {
            fallback.annotations.push_comment(c);
        }
        blocks.push(fallback);
    }

    blocks
}

fn resolve_osf_dual_right(
    items: &[ParsedOsfItem],
    idx: usize,
    kind: ScriptElementKind,
    prev_turn_was_non_dual: &mut bool,
    pending_fadein_dual_right: &mut bool,
) -> bool {
    if kind != ScriptElementKind::Character {
        if !matches!(
            kind,
            ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue
        ) {
            *prev_turn_was_non_dual = false;
            *pending_fadein_dual_right = false;
        }
        return false;
    }

    let right = if *pending_fadein_dual_right {
        *pending_fadein_dual_right = false;
        true
    } else {
        match items[idx].dual {
            OsfDualMarker::None => false,
            OsfDualMarker::Second => true,
            OsfDualMarker::FirstOrToggle => {
                !next_turn_is_explicit_second(items, idx) && *prev_turn_was_non_dual
            }
            OsfDualMarker::FadeInPair => {
                if next_turn_is_character(items, idx) {
                    *pending_fadein_dual_right = true;
                    false
                } else {
                    *prev_turn_was_non_dual
                }
            }
        }
    };
    *prev_turn_was_non_dual = !right;
    right
}

fn normalize_osf_script_text(kind: ScriptElementKind, raw: &str) -> String {
    if kind == ScriptElementKind::Parenthetical {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
            return format!("({trimmed})");
        }
    }
    raw.to_owned()
}

fn next_turn_character_dual(items: &[ParsedOsfItem], char_idx: usize) -> Option<OsfDualMarker> {
    let mut i = char_idx + 1;
    while i < items.len() {
        match items[i].kind {
            OsfParaKind::Script(ScriptElementKind::Parenthetical | ScriptElementKind::Dialogue)
            | OsfParaKind::SynopsisComment
            | OsfParaKind::NoteComment => {
                i += 1;
            }
            OsfParaKind::Script(ScriptElementKind::Character) => {
                return Some(items[i].dual);
            }
            _ => return None,
        }
    }
    None
}

fn next_turn_is_explicit_second(items: &[ParsedOsfItem], char_idx: usize) -> bool {
    next_turn_character_dual(items, char_idx) == Some(OsfDualMarker::Second)
}

fn next_turn_is_character(items: &[ParsedOsfItem], char_idx: usize) -> bool {
    next_turn_character_dual(items, char_idx).is_some()
}

fn attach_osf_comment(
    blocks: &mut [AnnotatedBlock],
    pending: &mut Vec<BlockComment>,
    comment: BlockComment,
) {
    if let Some(last) = blocks.last_mut() {
        last.annotations.push_comment(comment);
    } else {
        pending.push(comment);
    }
}

fn make_annotated_osf_block(
    data: BlockData,
    omitted: bool,
    comments: &[BlockComment],
    pending: &mut Vec<BlockComment>,
) -> AnnotatedBlock {
    let mut block = AnnotatedBlock::plain(data);
    for c in pending.drain(..) {
        block.annotations.push_comment(c);
    }
    for c in comments {
        block.annotations.push_comment(c.clone());
    }
    if omitted {
        block.annotations.set_flag(BlockFlags::OMITTED);
    }
    block
}

fn parse_osf_para(para: &XmlElement) -> ParsedOsfItem {
    let style_el = para.find_child("style");
    let style_name = style_el
        .and_then(|s| {
            s.attr("basestylename")
                .or_else(|| s.attr("basestyle"))
                .or_else(|| s.attr("style"))
                .or_else(|| s.attr("name"))
        })
        .or_else(|| {
            para.attr("basestylename")
                .or_else(|| para.attr("basestyle"))
                .or_else(|| para.attr("style"))
                .or_else(|| para.attr("type"))
        });
    let dual = match style_el
        .and_then(|s| s.attr("dual"))
        .or_else(|| para.attr("dual"))
    {
        Some(v) => parse_dual_marker(Some(v)),
        None => {
            let fi_dual = style_el
                .and_then(|s| s.attr("dualdialogue"))
                .or_else(|| para.attr("dualdialogue"));
            if is_truthy_attr(fi_dual) {
                OsfDualMarker::FadeInPair
            } else {
                OsfDualMarker::None
            }
        }
    };
    let omitted = style_el
        .is_some_and(|s| is_truthy_attr(s.attr("omit")) || is_truthy_attr(s.attr("omitted")))
        || is_truthy_attr(para.attr("omit"))
        || is_truthy_attr(para.attr("omitted"));

    let mut comments = Vec::new();
    if let Some(syn_attr) = para.attr("synopsis").map(str::trim).filter(|s| !s.is_empty()) {
        comments.push(BlockComment::new(BlockFlags::SYNOPSIS, syn_attr));
    }
    if let Some(note_attr) = para.attr("note").map(str::trim).filter(|s| !s.is_empty()) {
        comments.push(BlockComment::new(BlockFlags::CRITIQUE, note_attr));
    }

    let text = collect_osf_para_text(para, &mut comments);

    ParsedOsfItem {
        kind: parse_osf_style_kind(style_name),
        text,
        dual,
        omitted,
        comments,
    }
}

fn collect_osf_para_text(para: &XmlElement, comments: &mut Vec<BlockComment>) -> String {
    let has_text_elements = para
        .children
        .iter()
        .any(|c| matches!(c, XmlNode::Element(el) if el.name.eq_ignore_ascii_case("text")));

    let mut out = String::new();
    let mut seen_text_element = false;

    for (i, child) in para.children.iter().enumerate() {
        match child {
            XmlNode::Element(el) if el.name.eq_ignore_ascii_case("text") => {
                seen_text_element = true;
                let run = collect_element_text(el);
                append_osf_styled_text(&run, el, &mut out);
            }
            XmlNode::Element(el) if el.name.eq_ignore_ascii_case("synopsis") => {
                let body = collect_plain_text(el).trim().to_owned();
                if !body.is_empty() {
                    comments.push(BlockComment::new(BlockFlags::SYNOPSIS, body));
                }
            }
            XmlNode::Element(el)
                if el.name.eq_ignore_ascii_case("note")
                    || el.name.eq_ignore_ascii_case("scriptnote") =>
            {
                let body = collect_plain_text(el).trim().to_owned();
                if !body.is_empty() {
                    comments.push(BlockComment::with_author(
                        BlockFlags::CRITIQUE,
                        el.attr("author"),
                        body,
                    ));
                }
            }
            XmlNode::Text(raw) if !has_text_elements => {
                out.push_str(raw);
            }
            XmlNode::Text(raw)
                if seen_text_element
                    && !raw.contains('\n')
                    && !raw.contains('\r')
                    && para.children[i + 1..].iter().any(
                        |n| matches!(n, XmlNode::Element(el) if el.name.eq_ignore_ascii_case("text")),
                    ) =>
            {
                out.push_str(raw);
            }
            _ => {}
        }
    }

    if !has_text_elements {
        out.trim().to_owned()
    } else {
        out
    }
}

fn apply_osf_style_token(tok: &str, bold: &mut bool, italic: &mut bool, underline: &mut bool) {
    if tok.eq_ignore_ascii_case("bold") {
        *bold = true;
    } else if tok.eq_ignore_ascii_case("italic") {
        *italic = true;
    } else if tok.eq_ignore_ascii_case("underline") {
        *underline = true;
    } else if tok
        .bytes()
        .all(|b| matches!(b.to_ascii_lowercase(), b'b' | b'i' | b'u'))
    {
        *bold |= tok.bytes().any(|b| b.eq_ignore_ascii_case(&b'b'));
        *italic |= tok.bytes().any(|b| b.eq_ignore_ascii_case(&b'i'));
        *underline |= tok.bytes().any(|b| b.eq_ignore_ascii_case(&b'u'));
    }
}

fn parse_osf_inline_flags(el: &XmlElement) -> (bool, bool, bool) {
    let mut bold = is_truthy_attr(el.attr("bold")) || is_truthy_attr(el.attr("b"));
    let mut italic = is_truthy_attr(el.attr("italic")) || is_truthy_attr(el.attr("i"));
    let mut underline = is_truthy_attr(el.attr("underline")) || is_truthy_attr(el.attr("u"));

    if let Some(style) = el.attr("style") {
        for tok in style.split(['+', ',', ' ', ';', '|']) {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                apply_osf_style_token(trimmed, &mut bold, &mut italic, &mut underline);
            }
        }
    }
    (bold, italic, underline)
}

fn append_osf_styled_text(raw: &str, el: &XmlElement, out: &mut String) {
    if raw.is_empty() {
        return;
    }
    let (bold, italic, underline) = parse_osf_inline_flags(el);
    if !bold && !italic && !underline {
        out.push_str(raw);
        return;
    }
    let trimmed_start = raw.trim_start();
    let lead_len = raw.len() - trimmed_start.len();
    let core = trimmed_start.trim_end();
    if core.is_empty() {
        out.push_str(raw);
        return;
    }
    let trail_start = lead_len + core.len();
    out.push_str(&raw[..lead_len]);
    if underline {
        out.push_str("<u>");
    }
    if bold {
        out.push_str("**");
    }
    if italic {
        out.push('*');
    }
    out.push_str(core);
    if italic {
        out.push('*');
    }
    if bold {
        out.push_str("**");
    }
    if underline {
        out.push_str("</u>");
    }
    out.push_str(&raw[trail_start..]);
}

fn parse_osf_title_page(titlepage: &XmlElement) -> Option<DocumentMetadata> {
    let mut meta = DocumentMetadata::default();
    let mut unlabeled: Vec<String> = Vec::new();
    let mut centered_credit: Option<String> = None;
    let container = titlepage.find_child("content").unwrap_or(titlepage);

    for child in &container.children {
        let XmlNode::Element(el) = child else {
            continue;
        };
        if el.name.eq_ignore_ascii_case("para") {
            let text = collect_plain_text(el);
            let trimmed = text.trim();
            if trimmed.is_empty() {
                continue;
            }
            let style_el = el.find_child("style");
            let bookmark = el.attr("bookmark");
            let style_key = bookmark
                .or_else(|| {
                    style_el.and_then(|s| {
                        s.attr("basestylename")
                            .or_else(|| s.attr("basestyle"))
                            .or_else(|| s.attr("style"))
                    })
                })
                .or_else(|| {
                    el.attr("basestylename")
                        .or_else(|| el.attr("basestyle"))
                        .or_else(|| el.attr("style"))
                        .or_else(|| el.attr("label"))
                        .or_else(|| el.attr("type"))
                        .or_else(|| el.attr("role"))
                });
            if !apply_osf_title_field(&mut meta, style_key, bookmark.is_some(), trimmed) {
                let is_centered = style_el
                    .and_then(|s| s.attr("align"))
                    .is_some_and(|a| a.eq_ignore_ascii_case("center"));
                if is_centered
                    && centered_credit.is_none()
                    && trimmed.to_ascii_lowercase().contains("by")
                {
                    centered_credit = Some(trimmed.to_owned());
                }
                unlabeled.push(trimmed.to_owned());
            }
        } else {
            let text = collect_plain_text(el);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                let _ = apply_osf_title_field(&mut meta, Some(el.name.as_str()), false, trimmed);
            }
        }
    }

    if meta.is_empty() && !unlabeled.is_empty() {
        super::populate_unlabeled_title_page(&mut meta, &unlabeled);
    } else if meta.credit.is_empty()
        && let Some(credit) = centered_credit
    {
        meta.credit = credit;
    }

    (!meta.is_empty()).then_some(meta)
}

fn apply_osf_title_field(
    meta: &mut DocumentMetadata,
    raw_key: Option<&str>,
    from_bookmark: bool,
    value: &str,
) -> bool {
    let key = raw_key.map(str::trim).unwrap_or("").to_ascii_lowercase();
    if key == "copyright" {
        return true;
    }
    let slot = match key.as_str() {
        "title" => &mut meta.title,
        "subtitle" => &mut meta.subtitle,
        "credit" => &mut meta.credit,
        "author" | "authors" => &mut meta.author,
        "draft" => {
            if from_bookmark && meta.date.is_empty() && super::looks_like_date(value) {
                &mut meta.date
            } else {
                &mut meta.draft
            }
        }
        "draft date" | "draftdate" | "date" => &mut meta.date,
        "contact" => &mut meta.contact,
        "notes" | "note" => &mut meta.abstract_text,
        _ => return false,
    };
    if !slot.is_empty() {
        slot.push('\n');
    }
    slot.push_str(value);
    true
}
