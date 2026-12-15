//! GID-preserving TrueType (`glyf` + `loca`) font subsetter for PDF `CIDFontType2` embedding.
//!
//! Keeps original glyph IDs intact so `/CIDToGIDMap /Identity` works without GID remapping,
//! drops unused `glyf` outlines (retaining `.notdef` and recursively resolved composite glyph
//! components), rewrites `loca` in long 32-bit format, and recalculates SFNT table checksums
//! and `head.checkSumAdjustment`.

use skrifa::raw::TableProvider;
use skrifa::raw::types::Tag;
use std::collections::BTreeSet;

const ARG_1_AND_2_ARE_WORDS: u16 = 0x0001;
const WE_HAVE_A_SCALE: u16 = 0x0008;
const MORE_COMPONENTS: u16 = 0x0020;
const WE_HAVE_AN_X_AND_Y_SCALE: u16 = 0x0040;
const WE_HAVE_A_TWO_BY_TWO: u16 = 0x0080;

const OPTIONAL_COPY_TAGS: [[u8; 4]; 7] = [
    *b"OS/2", *b"cmap", *b"cvt ", *b"fpgm", *b"name", *b"post", *b"prep",
];

/// Builds a deterministic 6-uppercase-letter PDF subset prefix tag (e.g. `KQWZBM`) from
/// the sorted set of retained glyph IDs.
pub(super) fn subset_prefix_tag(used_gids: &BTreeSet<u16>) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &gid in used_gids {
        for b in gid.to_be_bytes() {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    let mut tag = String::with_capacity(6);
    for _ in 0..6 {
        let letter = b'A' + (hash % 26) as u8;
        tag.push(letter as char);
        hash /= 26;
    }
    tag
}

/// Subsets a TrueType font while preserving all glyph IDs so `/CIDToGIDMap /Identity`
/// remains valid. Returns `None` if required TrueType tables are missing or malformed.
pub(super) fn subset_truetype_preserve_gids(
    raw_ttf: &[u8],
    used_gids: &BTreeSet<u16>,
) -> Option<Vec<u8>> {
    let font = skrifa::FontRef::new(raw_ttf).ok()?;
    let head_table = font.head().ok()?;
    let num_glyphs = usize::from(font.maxp().ok()?.num_glyphs());
    if num_glyphs == 0 {
        return None;
    }

    let head_raw = font.table_data(Tag::new(b"head"))?.as_bytes();
    let hhea_raw = font.table_data(Tag::new(b"hhea"))?.as_bytes();
    let hmtx_raw = font.table_data(Tag::new(b"hmtx"))?.as_bytes();
    let maxp_raw = font.table_data(Tag::new(b"maxp"))?.as_bytes();
    let glyf_raw = font.table_data(Tag::new(b"glyf"))?.as_bytes();
    let loca_raw = font.table_data(Tag::new(b"loca"))?.as_bytes();
    if head_raw.len() < 54 {
        return None;
    }

    let orig_offsets = decode_loca_offsets(
        loca_raw,
        head_table.index_to_loc_format(),
        num_glyphs,
        glyf_raw.len(),
    )?;
    let retained = expand_composite_gids(used_gids, &orig_offsets, glyf_raw, num_glyphs);
    let (new_glyf, new_loca) = rebuild_glyf_and_loca(&retained, &orig_offsets, glyf_raw, num_glyphs);

    let mut new_head = head_raw.to_vec();
    // Zero checkSumAdjustment before computing table/font checksums; switch loca to long format.
    new_head[8..12].copy_from_slice(&0u32.to_be_bytes());
    new_head[50..52].copy_from_slice(&1i16.to_be_bytes());

    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::with_capacity(13);
    tables.push((*b"glyf", new_glyf));
    tables.push((*b"head", new_head));
    tables.push((*b"hhea", hhea_raw.to_vec()));
    tables.push((*b"hmtx", hmtx_raw.to_vec()));
    tables.push((*b"loca", new_loca));
    tables.push((*b"maxp", maxp_raw.to_vec()));
    for tag in OPTIONAL_COPY_TAGS {
        if let Some(data) = font.table_data(Tag::new(&tag)) {
            tables.push((tag, data.as_bytes().to_vec()));
        }
    }
    tables.sort_by_key(|(tag, _)| *tag);

    Some(assemble_sfnt(&tables))
}

fn decode_loca_offsets(
    loca_raw: &[u8],
    index_to_loc_format: i16,
    num_glyphs: usize,
    glyf_len: usize,
) -> Option<Vec<usize>> {
    let count = num_glyphs + 1;
    let mut offsets = Vec::with_capacity(count);
    match index_to_loc_format {
        0 => {
            if loca_raw.len() < count * 2 {
                return None;
            }
            for &chunk in loca_raw[..count * 2].as_chunks::<2>().0 {
                let off = usize::from(u16::from_be_bytes(chunk)) * 2;
                if off > glyf_len {
                    return None;
                }
                offsets.push(off);
            }
        }
        1 => {
            if loca_raw.len() < count * 4 {
                return None;
            }
            for &chunk in loca_raw[..count * 4].as_chunks::<4>().0 {
                let off = u32::from_be_bytes(chunk) as usize;
                if off > glyf_len {
                    return None;
                }
                offsets.push(off);
            }
        }
        _ => return None,
    }
    if offsets.windows(2).any(|w| w[0] > w[1]) {
        return None;
    }
    Some(offsets)
}

fn expand_composite_gids(
    used_gids: &BTreeSet<u16>,
    orig_offsets: &[usize],
    glyf_raw: &[u8],
    num_glyphs: usize,
) -> BTreeSet<u16> {
    let mut retained = BTreeSet::new();
    retained.insert(0);
    for &gid in used_gids {
        if usize::from(gid) < num_glyphs {
            retained.insert(gid);
        }
    }
    let mut worklist: Vec<u16> = retained.iter().copied().collect();
    while let Some(gid) = worklist.pop() {
        let idx = usize::from(gid);
        let start = orig_offsets[idx];
        let end = orig_offsets[idx + 1];
        if end.saturating_sub(start) < 10 {
            continue;
        }
        let glyph_bytes = &glyf_raw[start..end];
        let num_contours = i16::from_be_bytes([glyph_bytes[0], glyph_bytes[1]]);
        if num_contours >= 0 {
            continue;
        }
        collect_composite_components(glyph_bytes, num_glyphs, &mut retained, &mut worklist);
    }
    retained
}

fn collect_composite_components(
    glyph_bytes: &[u8],
    num_glyphs: usize,
    retained: &mut BTreeSet<u16>,
    worklist: &mut Vec<u16>,
) {
    let mut pos = 10usize;
    while pos + 4 <= glyph_bytes.len() {
        let flags = u16::from_be_bytes([glyph_bytes[pos], glyph_bytes[pos + 1]]);
        let comp_gid = u16::from_be_bytes([glyph_bytes[pos + 2], glyph_bytes[pos + 3]]);
        pos += 4;
        if usize::from(comp_gid) < num_glyphs && retained.insert(comp_gid) {
            worklist.push(comp_gid);
        }
        pos += if flags & ARG_1_AND_2_ARE_WORDS != 0 {
            4
        } else {
            2
        };
        if flags & WE_HAVE_A_SCALE != 0 {
            pos += 2;
        } else if flags & WE_HAVE_AN_X_AND_Y_SCALE != 0 {
            pos += 4;
        } else if flags & WE_HAVE_A_TWO_BY_TWO != 0 {
            pos += 8;
        }
        if flags & MORE_COMPONENTS == 0 {
            break;
        }
    }
}

fn rebuild_glyf_and_loca(
    retained: &BTreeSet<u16>,
    orig_offsets: &[usize],
    glyf_raw: &[u8],
    num_glyphs: usize,
) -> (Vec<u8>, Vec<u8>) {
    let mut new_glyf = Vec::new();
    let mut new_loca = Vec::with_capacity((num_glyphs + 1) * 4);
    for gid in 0..num_glyphs {
        new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
        if retained.contains(&(gid as u16)) {
            let start = orig_offsets[gid];
            let end = orig_offsets[gid + 1];
            if end > start {
                new_glyf.extend_from_slice(&glyf_raw[start..end]);
                while !new_glyf.len().is_multiple_of(4) {
                    new_glyf.push(0);
                }
            }
        }
    }
    new_loca.extend_from_slice(&(new_glyf.len() as u32).to_be_bytes());
    if new_glyf.is_empty() {
        new_glyf.extend_from_slice(&0u32.to_be_bytes());
    }
    (new_glyf, new_loca)
}

fn sfnt_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (chunks, rem) = data.as_chunks::<4>();
    for &chunk in chunks {
        sum = sum.wrapping_add(u32::from_be_bytes(chunk));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn assemble_sfnt(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let num_tables = tables.len() as u16;
    let max_pow2 = 1u16 << (15 - num_tables.leading_zeros());
    let search_range = max_pow2 * 16;
    let entry_selector = max_pow2.trailing_zeros() as u16;
    let range_shift = num_tables * 16 - search_range;

    let dir_size = 12 + tables.len() * 16;
    let body_size: usize = tables.iter().map(|(_, d)| (d.len() + 3) & !3).sum();
    let mut out = Vec::with_capacity(dir_size + body_size);

    out.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    out.extend_from_slice(&num_tables.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut offset = dir_size;
    let mut head_offset = None;
    for (tag, data) in tables {
        if tag == b"head" {
            head_offset = Some(offset);
        }
        let checksum = sfnt_checksum(data);
        out.extend_from_slice(tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(offset as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        offset += (data.len() + 3) & !3;
    }

    for (_, data) in tables {
        out.extend_from_slice(data);
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
    }

    if let Some(hoff) = head_offset {
        let whole_sum = sfnt_checksum(&out);
        let adjustment = 0xB1B0_AFBA_u32.wrapping_sub(whole_sum);
        out[hoff + 8..hoff + 12].copy_from_slice(&adjustment.to_be_bytes());
    }
    out
}
