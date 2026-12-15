//! Level 1 BDD spec proving color bitmap emoji fonts (CBDT/sbix, e.g., Noto Color Emoji or
//! Apple Color Emoji) resolve through `FontLibrary` and rasterize into color `AtlasGlyph` tiles.

use folio_typo::{
    FontLibrary, GlyphAtlas, GlyphKey, GlyphRequest, ParagraphLayoutEngine, RasterMode,
    TypographyConfig,
};

fn host_has_system_emoji_font() -> bool {
    let mut probe = FontLibrary::load_from_dir(None);
    let mut engine = ParagraphLayoutEngine::new(probe.clone());
    let para = engine.layout_plain("\u{1f525}", &TypographyConfig::default());
    let _ = &mut probe;
    para.lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .any(|g| g.glyph_id != 0)
}

#[test]
fn color_emoji_shapes_via_system_fallback_and_rasterizes_as_color_atlas_glyph() {
    if !host_has_system_emoji_font() {
        return;
    }

    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let typo = TypographyConfig::default();

    let para = engine.layout_plain("\u{1f525}", &typo);
    let glyphs: Vec<_> = para
        .lines
        .iter()
        .flat_map(|line| line.glyphs.iter())
        .collect();
    assert!(!glyphs.is_empty(), "emoji paragraph must shape at least one glyph");

    let g = glyphs[0];
    assert_ne!(
        g.glyph_id, 0,
        "FontLibrary::load_default() must resolve 🔥 through system emoji fallback instead of .notdef"
    );

    let (key, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: g.font_id(),
            font_data: g.font_data.data(),
            font_index: g.font_index,
            glyph_id: g.glyph_id,
            font_size: g.font_size * 2.0,
            normalized_coords: g.normalized_coords.as_slice(),
        },
        0.0,
        RasterMode::Grayscale,
    );
    let ag = atlas
        .get_or_rasterize_with_coords(g.font_data.data(), key, g.normalized_coords.as_slice())
        .expect("shaped emoji glyph must rasterize into GlyphAtlas");
    assert!(
        ag.width > 0 && ag.height > 0,
        "emoji glyph must produce non-empty bitmap bounds"
    );
    assert!(
        ag.is_color,
        "color bitmap emoji font must set AtlasGlyph::is_color = true"
    );

    let (aw, _) = atlas.dimensions();
    let px = atlas.pixels();
    let mut non_zero_alpha = 0usize;
    for row in 0..ag.height {
        for col in 0..ag.width {
            let idx = (((ag.atlas_y + row) * aw + (ag.atlas_x + col)) * 4) as usize;
            if px[idx + 3] > 0 {
                non_zero_alpha += 1;
            }
        }
    }
    assert!(
        non_zero_alpha > 0,
        "color emoji atlas tile must contain visible alpha pixels"
    );

    // TYPO-10: color bitmap emoji must pack once across all 4 subpixel X bins and both raster modes.
    let mut dedup_atlas = GlyphAtlas::new(1024, 1024);
    let mut entries = Vec::new();
    for &(x_pos, mode) in &[
        (10.0, RasterMode::Grayscale),
        (10.25, RasterMode::Grayscale),
        (10.50, RasterMode::Grayscale),
        (10.75, RasterMode::Grayscale),
        (10.25, RasterMode::LcdSubpixel),
    ] {
        let (k, _) = GlyphKey::from_position(
            GlyphRequest {
                font_id: g.font_id(),
                font_data: g.font_data.data(),
                font_index: g.font_index,
                glyph_id: g.glyph_id,
                font_size: g.font_size * 2.0,
                normalized_coords: g.normalized_coords.as_slice(),
            },
            x_pos,
            mode,
        );
        let entry = dedup_atlas
            .get_or_rasterize_with_coords(g.font_data.data(), k, g.normalized_coords.as_slice())
            .expect("emoji must rasterize");
        entries.push(entry);
    }
    for entry in &entries[1..] {
        assert_eq!(
            (entry.atlas_x, entry.atlas_y, entry.width, entry.height),
            (entries[0].atlas_x, entries[0].atlas_y, entries[0].width, entries[0].height),
            "color emoji must reuse one atlas tile across all subpixel X bins"
        );
    }
    assert_eq!(
        dedup_atlas.take_dirty_regions().len(),
        1,
        "color emoji must produce exactly 1 dirty region, not 4 duplicate packs"
    );
}

/// Builds a valid SFNT font by copying every existing table from `base_ttf` and inserting or
/// replacing `extra_tables`, sorted by 4-byte OpenType tag with 4-byte padding.
fn patch_sfnt_tables(base_ttf: &[u8], extra_tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    use std::collections::BTreeMap;

    assert!(base_ttf.len() >= 12);
    let sfnt_ver = &base_ttf[0..4];
    let num_tables = u16::from_be_bytes([base_ttf[4], base_ttf[5]]) as usize;
    let mut tables: BTreeMap<[u8; 4], Vec<u8>> = BTreeMap::new();
    for i in 0..num_tables {
        let rec = 12 + i * 16;
        let tag: [u8; 4] = base_ttf[rec..rec + 4].try_into().unwrap();
        let offset = u32::from_be_bytes(base_ttf[rec + 8..rec + 12].try_into().unwrap()) as usize;
        let length = u32::from_be_bytes(base_ttf[rec + 12..rec + 16].try_into().unwrap()) as usize;
        tables.insert(tag, base_ttf[offset..offset + length].to_vec());
    }
    for (tag, data) in extra_tables {
        tables.insert(*tag, data.clone());
    }

    let n = tables.len() as u16;
    let entry_selector = (15 - n.leading_zeros()).min(15) as u16;
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = n * 16 - search_range;

    let mut out = Vec::new();
    out.extend_from_slice(sfnt_ver);
    out.extend_from_slice(&n.to_be_bytes());
    out.extend_from_slice(&search_range.to_be_bytes());
    out.extend_from_slice(&entry_selector.to_be_bytes());
    out.extend_from_slice(&range_shift.to_be_bytes());

    let mut data_offset = 12 + (tables.len() * 16);
    let mut payloads = Vec::new();
    for (tag, data) in tables {
        let len = data.len() as u32;
        let mut checksum = 0u32;
        for chunk in data.chunks(4) {
            let mut buf = [0u8; 4];
            buf[..chunk.len()].copy_from_slice(chunk);
            checksum = checksum.wrapping_add(u32::from_be_bytes(buf));
        }
        out.extend_from_slice(&tag);
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&(data_offset as u32).to_be_bytes());
        out.extend_from_slice(&len.to_be_bytes());

        let padded_len = (data.len() + 3) & !3;
        data_offset += padded_len;
        payloads.push((data, padded_len));
    }
    for (data, padded_len) in payloads {
        let pad = padded_len - data.len();
        out.extend_from_slice(&data);
        out.resize(out.len() + pad, 0);
    }
    out
}

/// Builds minimal CBLC + CBDT tables containing one 32-bit raw BGRA glyph (`format 18` / `19`-style
/// format 17? No: format 19 is PNG; format 18 is big-metrics PNG; format 6 is big-metrics byte-aligned
/// raw 32-bit BGRA!) for `gid` with non-square `(ppem_x, ppem_y)` and pixel dimensions `(w, h)`.
fn build_bgra_cblc_cbdt(
    gid: u16,
    ppem: (u8, u8),
    dims: (u8, u8),
    bgra: &[u8],
) -> (Vec<u8>, Vec<u8>) {
    let (ppem_x, ppem_y) = ppem;
    let (w, h) = dims;
    assert_eq!(bgra.len(), (w as usize) * (h as usize) * 4);

    // CBDT header (4 bytes: major=3, minor=0) + Format 6 (bigGlyphMetrics: 8 bytes + raw BGRA data)
    let mut cbdt = Vec::new();
    cbdt.extend_from_slice(&3u16.to_be_bytes()); // majorVersion
    cbdt.extend_from_slice(&0u16.to_be_bytes()); // minorVersion
    let glyph_data_offset = cbdt.len() as u32; // 4
    // BigGlyphMetrics (8 bytes): height, width, horiBearingX, horiBearingY, horiAdvance,
    // vertBearingX, vertBearingY, vertAdvance
    cbdt.push(h);
    cbdt.push(w);
    cbdt.push(2i8 as u8); // horiBearingX = 2
    cbdt.push(h); // horiBearingY = h
    cbdt.push(w + 2); // horiAdvance
    cbdt.push(0);
    cbdt.push(0);
    cbdt.push(h);
    cbdt.extend_from_slice(bgra);
    let glyph_data_end = cbdt.len() as u32;

    // CBLC: header (8 bytes) + 1 BitmapSize (48 bytes) + 1 IndexSubTableArray (8 bytes) + IndexSubTable1 (16 bytes)
    let index_subtable_array_offset: u32 = 8 + 48; // 56
    let index_subtable_offset_rel: u32 = 8; // right after 1 IndexSubTableArray entry
    let index_tables_size: u32 = 8 + 16; // 24

    let mut cblc = Vec::new();
    cblc.extend_from_slice(&3u16.to_be_bytes()); // majorVersion
    cblc.extend_from_slice(&0u16.to_be_bytes()); // minorVersion
    cblc.extend_from_slice(&1u32.to_be_bytes()); // numSizes = 1

    // BitmapSize record (48 bytes)
    cblc.extend_from_slice(&index_subtable_array_offset.to_be_bytes());
    cblc.extend_from_slice(&index_tables_size.to_be_bytes());
    cblc.extend_from_slice(&1u32.to_be_bytes()); // numberOfIndexSubTables
    cblc.extend_from_slice(&0u32.to_be_bytes()); // colorRef
    cblc.extend_from_slice(&[0u8; 12]); // hori SbitLineMetrics
    cblc.extend_from_slice(&[0u8; 12]); // vert SbitLineMetrics
    cblc.extend_from_slice(&gid.to_be_bytes()); // startGlyphIndex
    cblc.extend_from_slice(&gid.to_be_bytes()); // endGlyphIndex
    cblc.push(ppem_x);
    cblc.push(ppem_y);
    cblc.push(32); // bitDepth = 32 (BGRA)
    cblc.push(1); // flags = horizontal

    // IndexSubTableArray (8 bytes)
    cblc.extend_from_slice(&gid.to_be_bytes()); // firstGlyphIndex
    cblc.extend_from_slice(&gid.to_be_bytes()); // lastGlyphIndex
    cblc.extend_from_slice(&index_subtable_offset_rel.to_be_bytes()); // additionalOffsetToIndexSubtable

    // IndexSubTable1 (16 bytes for 1 glyph: header 8 + 2 sbitOffsets)
    cblc.extend_from_slice(&1u16.to_be_bytes()); // indexFormat = 1
    cblc.extend_from_slice(&6u16.to_be_bytes()); // imageFormat = 6 (bigMetrics + byte-aligned raw)
    cblc.extend_from_slice(&glyph_data_offset.to_be_bytes()); // imageDataOffset
    cblc.extend_from_slice(&0u32.to_be_bytes()); // sbitOffsets[0]
    cblc.extend_from_slice(&(glyph_data_end - glyph_data_offset).to_be_bytes()); // sbitOffsets[1]

    (cblc, cbdt)
}

/// Builds minimal CPAL v0 + COLR v0 tables assigning a colored layer `(layer_gid, rgba)` to `base_gid`.
fn build_colr_v0_cpal(base_gid: u16, layer_gid: u16, rgba: [u8; 4]) -> (Vec<u8>, Vec<u8>) {
    // CPAL v0 (12-byte header + 2-byte palette entry index + 4-byte BGRA ColorRecord)
    let mut cpal = Vec::new();
    cpal.extend_from_slice(&0u16.to_be_bytes()); // version = 0
    cpal.extend_from_slice(&1u16.to_be_bytes()); // numPaletteEntries = 1
    cpal.extend_from_slice(&1u16.to_be_bytes()); // numPalettes = 1
    cpal.extend_from_slice(&1u16.to_be_bytes()); // numColorRecords = 1
    cpal.extend_from_slice(&14u32.to_be_bytes()); // colorRecordsArrayOffset = 14
    cpal.extend_from_slice(&0u16.to_be_bytes()); // colorRecordIndices[0] = 0
    // CPAL ColorRecord order is B, G, R, A
    cpal.push(rgba[2]);
    cpal.push(rgba[1]);
    cpal.push(rgba[0]);
    cpal.push(rgba[3]);

    // COLR v0 (14-byte header + 6-byte BaseGlyphRecord + 4-byte LayerRecord)
    let mut colr = Vec::new();
    colr.extend_from_slice(&0u16.to_be_bytes()); // version = 0
    colr.extend_from_slice(&1u16.to_be_bytes()); // numBaseGlyphRecords = 1
    colr.extend_from_slice(&14u32.to_be_bytes()); // baseGlyphRecordsOffset = 14
    colr.extend_from_slice(&20u32.to_be_bytes()); // layerRecordsOffset = 20
    colr.extend_from_slice(&1u16.to_be_bytes()); // numLayerRecords = 1
    // BaseGlyphRecord
    colr.extend_from_slice(&base_gid.to_be_bytes());
    colr.extend_from_slice(&0u16.to_be_bytes()); // firstLayerIndex = 0
    colr.extend_from_slice(&1u16.to_be_bytes()); // numLayers = 1
    // LayerRecord
    colr.extend_from_slice(&layer_gid.to_be_bytes());
    colr.extend_from_slice(&0u16.to_be_bytes()); // paletteIndex = 0

    (cpal, colr)
}

#[test]
fn regression_bgra_bitmap_swizzles_scales_non_square_ppem_x_deduplicates_and_guards_oversized() {
    use skrifa::MetadataProvider as _;

    let fonts = FontLibrary::load_default();
    let base_face = fonts
        .faces
        .iter()
        .find(|f| {
            f.path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf"))
        })
        .expect("bundled TTF face");
    let base_ref = skrifa::FontRef::from_index(&base_face.data, 0).expect("parse base TTF");
    let gid = base_ref
        .charmap()
        .map('A')
        .expect("glyph for 'A'")
        .to_u32() as u16;

    // 4x4 BGRA bitmap filled with B=0x10, G=0x80, R=0xE0, A=0xFF, non-square ppem_x=16, ppem_y=32.
    let bgra = [0x10u8, 0x80, 0xE0, 0xFF].repeat(16);
    let (cblc, cbdt) = build_bgra_cblc_cbdt(gid, (16, 32), (4, 4), &bgra);
    let synth_ttf = patch_sfnt_tables(
        &base_face.data,
        &[(*b"CBLC", cblc), (*b"CBDT", cbdt)],
    );

    let mut atlas = GlyphAtlas::new(128, 128);
    // At target_px = 32.0: scale_x = 32/16 = 2.0 (dst_w = 8), scale_y = 32/32 = 1.0 (dst_h = 4).
    let (k0, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 101,
            font_data: &synth_ttf,
            font_index: 0,
            glyph_id: u32::from(gid),
            font_size: 32.0,
            normalized_coords: &[],
        },
        10.0,
        RasterMode::Grayscale,
    );
    let (k2, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 101,
            font_data: &synth_ttf,
            font_index: 0,
            glyph_id: u32::from(gid),
            font_size: 32.0,
            normalized_coords: &[],
        },
        10.55,
        RasterMode::Grayscale,
    );

    let ag0 = atlas
        .get_or_rasterize(&synth_ttf, k0)
        .expect("32-bit BGRA bitmap glyph must rasterize");
    let ag2 = atlas
        .get_or_rasterize(&synth_ttf, k2)
        .expect("second subpixel bin must hit deduplicated tile");

    assert!(ag0.is_color, "BGRA bitmap glyph must set is_color = true");
    assert_eq!(
        (ag0.width, ag0.height),
        (8, 4),
        "non-square strike (ppem_x=16, ppem_y=32) at 32px must scale width by 2x and height by 1x"
    );
    assert_eq!(
        (ag0.atlas_x, ag0.atlas_y),
        (ag2.atlas_x, ag2.atlas_y),
        "color bitmap glyph must pack once across subpixel X bins"
    );
    assert_eq!(atlas.take_dirty_regions().len(), 1);

    // Verify BGRA -> RGBA channel swizzle in the center pixel of the packed tile.
    let (aw, _) = atlas.dimensions();
    let idx = (((ag0.atlas_y + ag0.height / 2) * aw + (ag0.atlas_x + ag0.width / 2)) * 4) as usize;
    let px = &atlas.pixels()[idx..idx + 4];
    assert!(
        px[0] > 200 && px[1] > 100 && px[1] < 160 && px[2] < 40 && px[3] == 255,
        "expected swizzled RGBA ~(224, 128, 16, 255), got {px:?}"
    );

    // Oversized target_px exceeding atlas bounds (128x128) must fail BEFORE resizing and never clear atlas.
    let epoch_before = atlas.epoch();
    let (k_huge, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 101,
            font_data: &synth_ttf,
            font_index: 0,
            glyph_id: u32::from(gid),
            font_size: 2048.0,
            normalized_coords: &[],
        },
        0.0,
        RasterMode::Grayscale,
    );
    assert!(atlas.get_or_rasterize(&synth_ttf, k_huge).is_none());
    assert_eq!(
        atlas.epoch(),
        epoch_before,
        "oversized bitmap glyph must never wipe the atlas"
    );
}

#[test]
fn regression_colr_cpal_glyph_rasterizes_color_rgba_and_deduplicates_across_subpixel_bins() {
    use skrifa::MetadataProvider as _;

    let fonts = FontLibrary::load_default();
    let base_face = fonts
        .faces
        .iter()
        .find(|f| {
            f.path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ttf"))
        })
        .expect("bundled TTF face");
    let base_ref = skrifa::FontRef::from_index(&base_face.data, 0).expect("parse base TTF");
    let gid = base_ref
        .charmap()
        .map('O')
        .expect("glyph for 'O'")
        .to_u32() as u16;

    // Color 'O' bright orange-red RGBA(240, 96, 32, 255) via COLR v0 + CPAL v0.
    let (cpal, colr) = build_colr_v0_cpal(gid, gid, [240, 96, 32, 255]);
    let synth_ttf = patch_sfnt_tables(
        &base_face.data,
        &[(*b"CPAL", cpal), (*b"COLR", colr)],
    );

    let mut atlas = GlyphAtlas::new(256, 256);
    let (k0, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 202,
            font_data: &synth_ttf,
            font_index: 0,
            glyph_id: u32::from(gid),
            font_size: 36.0,
            normalized_coords: &[],
        },
        4.0,
        RasterMode::Grayscale,
    );
    let (k3, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: 202,
            font_data: &synth_ttf,
            font_index: 0,
            glyph_id: u32::from(gid),
            font_size: 36.0,
            normalized_coords: &[],
        },
        4.80,
        RasterMode::Grayscale,
    );

    let ag0 = atlas
        .get_or_rasterize(&synth_ttf, k0)
        .expect("COLR/CPAL glyph must rasterize");
    let ag3 = atlas
        .get_or_rasterize(&synth_ttf, k3)
        .expect("COLR/CPAL glyph at another subpixel bin must reuse tile");

    assert!(ag0.is_color, "COLR/CPAL glyph must set AtlasGlyph::is_color = true");
    assert_eq!(
        (ag0.atlas_x, ag0.atlas_y, ag0.width, ag0.height),
        (ag3.atlas_x, ag3.atlas_y, ag3.width, ag3.height),
        "COLR/CPAL color glyph must deduplicate across subpixel X bins"
    );
    assert_eq!(atlas.take_dirty_regions().len(), 1);

    // Verify colored pixels (R > G > B) are present inside the packed tile.
    let (aw, _) = atlas.dimensions();
    let pixels = atlas.pixels();
    let mut colored_pixels = 0usize;
    for row in 0..ag0.height {
        for col in 0..ag0.width {
            let idx = (((ag0.atlas_y + row) * aw + (ag0.atlas_x + col)) * 4) as usize;
            let [r, g, b, a] = [
                pixels[idx],
                pixels[idx + 1],
                pixels[idx + 2],
                pixels[idx + 3],
            ];
            if a > 128 && r > 180 && g > 50 && g < 140 && b < 60 {
                colored_pixels += 1;
            }
        }
    }
    assert!(
        colored_pixels > 10,
        "COLR/CPAL tile must contain orange-red CPAL pixels, found {colored_pixels}"
    );
}
