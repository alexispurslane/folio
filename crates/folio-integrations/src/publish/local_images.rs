//! Shared bounded local image loader and format/dimension validator used by every publishing
//! driver (ATProto `standard.site` and Substack) so format drivers themselves stay 100% pure.

use crate::IntegrationError;
use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
use std::io::Cursor;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Read;
use std::path::{Path, PathBuf};

/// Validated local image bytes and metadata loaded once before pure format-driver encoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedLocalImage {
    pub filename: String,
    pub mime_type: &'static str,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

/// Deduplicated map from normalized local image path to its loaded bytes and verified dimensions.
pub type LoadedLocalImageMap = BTreeMap<PathBuf, LoadedLocalImage>;

/// Reads and validates one local image file against `max_bytes`, checking header dimensions
/// without decompressing the full pixel bitmap.
pub fn load_local_image(
    path: &Path,
    max_bytes: usize,
    limit_label: &str,
) -> Result<LoadedLocalImage, IntegrationError> {
    let bytes = read_bounded_local_image(path, max_bytes, limit_label)?;
    let (mime_type, width, height) = validate_image_bytes(path, &bytes)?;
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image.png")
        .to_owned();
    Ok(LoadedLocalImage {
        filename,
        mime_type,
        width,
        height,
        bytes,
    })
}

/// Reads and validates every unique path in `paths` once against `max_bytes`.
pub fn load_unique_local_images(
    paths: &[PathBuf],
    max_bytes: usize,
    limit_label: &str,
) -> Result<LoadedLocalImageMap, IntegrationError> {
    let mut loaded = LoadedLocalImageMap::new();
    for path in paths {
        if loaded.contains_key(path) {
            continue;
        }
        let image = load_local_image(path, max_bytes, limit_label)?;
        loaded.insert(path.clone(), image);
    }
    Ok(loaded)
}

fn read_bounded_local_image(
    path: &Path,
    max_bytes: usize,
    limit_label: &str,
) -> Result<Vec<u8>, IntegrationError> {
    let bytes = read_raw_local_image(path, max_bytes, limit_label)?;
    if bytes.is_empty() {
        return Err(IntegrationError::Protocol(format!(
            "referenced local image `{}` is empty",
            path.display()
        )));
    }
    if bytes.len() > max_bytes {
        return Err(IntegrationError::Protocol(format!(
            "referenced local image `{}` is {} bytes, exceeding the {limit_label} limit",
            path.display(),
            bytes.len()
        )));
    }
    Ok(bytes)
}

#[cfg(target_arch = "wasm32")]
fn read_raw_local_image(
    path: &Path,
    _max_bytes: usize,
    _limit_label: &str,
) -> Result<Vec<u8>, IntegrationError> {
    folio_core::vfs::read(path).map_err(|err| {
        IntegrationError::Protocol(format!(
            "referenced local image `{}` could not be read: {err}",
            path.display()
        ))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn read_raw_local_image(
    path: &Path,
    max_bytes: usize,
    limit_label: &str,
) -> Result<Vec<u8>, IntegrationError> {
    let meta = fs::metadata(path).map_err(|err| {
        IntegrationError::Protocol(format!(
            "referenced local image `{}` could not be read: {err}",
            path.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(IntegrationError::Protocol(format!(
            "referenced local image `{}` is not a regular file",
            path.display()
        )));
    }
    if meta.len() > max_bytes as u64 {
        return Err(IntegrationError::Protocol(format!(
            "referenced local image `{}` is {} bytes, exceeding the {limit_label} limit",
            path.display(),
            meta.len()
        )));
    }
    let file = File::open(path).map_err(|err| {
        IntegrationError::Protocol(format!(
            "referenced local image `{}` could not be read: {err}",
            path.display()
        ))
    })?;
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| {
            IntegrationError::Protocol(format!(
                "referenced local image `{}` could not be read: {err}",
                path.display()
            ))
        })?;
    Ok(bytes)
}

/// Validates image bytes across PNG, JPEG, WebP, GIF, BMP, TIFF, AVIF, and SVG, returning
/// `(mime_type, width, height)` using header-only dimension parsing.
pub fn validate_image_bytes(
    path: &Path,
    bytes: &[u8],
) -> Result<(&'static str, u32, u32), IntegrationError> {
    if let Ok(fmt) = image::guess_format(bytes)
        && let Some((mime, dims)) = verify_raster_format(fmt, bytes)
    {
        return Ok((mime, dims.0.max(1), dims.1.max(1)));
    }
    if let Some((w, h)) = parse_avif_valid(bytes) {
        return Ok(("image/avif", w.max(1), h.max(1)));
    }
    if let Some((w, h)) = validate_svg_bytes(bytes) {
        return Ok(("image/svg+xml", w.max(1), h.max(1)));
    }
    Err(IntegrationError::Protocol(format!(
        "referenced local image `{}` is not a valid supported image (PNG, JPEG, GIF, WebP, AVIF, BMP, TIFF, or SVG)",
        path.display()
    )))
}

fn verify_raster_format(fmt: image::ImageFormat, bytes: &[u8]) -> Option<(&'static str, (u32, u32))> {
    match fmt {
        image::ImageFormat::Png => {
            read_image_header_dims(fmt, bytes).map(|dims| ("image/png", dims))
        }
        image::ImageFormat::Jpeg => {
            read_image_header_dims(fmt, bytes).map(|dims| ("image/jpeg", dims))
        }
        image::ImageFormat::WebP => {
            read_image_header_dims(fmt, bytes).map(|dims| ("image/webp", dims))
        }
        image::ImageFormat::Gif => parse_gif_dims(bytes).map(|dims| ("image/gif", dims)),
        image::ImageFormat::Bmp => parse_bmp_dims(bytes).map(|dims| ("image/bmp", dims)),
        image::ImageFormat::Tiff => parse_tiff_valid(bytes).map(|dims| ("image/tiff", dims)),
        _ => None,
    }
}

fn read_image_header_dims(fmt: image::ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    let (w, h) = image::ImageReader::with_format(Cursor::new(bytes), fmt)
        .into_dimensions()
        .ok()?;
    (w > 0 && h > 0).then_some((w, h))
}

fn parse_gif_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 14 || (!bytes.starts_with(b"GIF87a") && !bytes.starts_with(b"GIF89a")) {
        return None;
    }
    let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    (w > 0 && h > 0).then_some((w, h))
}

fn parse_bmp_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 26 || !bytes.starts_with(b"BM") {
        return None;
    }
    let dib_size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]);
    if dib_size == 12 {
        let w = u32::from(u16::from_le_bytes([bytes[18], bytes[19]]));
        let h = u32::from(u16::from_le_bytes([bytes[20], bytes[21]]));
        return (w > 0 && h > 0).then_some((w, h));
    }
    if dib_size < 40 {
        return None;
    }
    let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]);
    let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
    (w > 0 && h > 0).then_some((w as u32, h))
}

fn parse_tiff_valid(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 8 {
        return None;
    }
    let ifd_offset = if bytes.starts_with(b"II\x2a\x00") {
        u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize
    } else if bytes.starts_with(b"MM\x00\x2a") {
        u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize
    } else {
        return None;
    };
    (ifd_offset >= 8 && ifd_offset + 2 <= bytes.len()).then_some((1, 1))
}

fn parse_avif_valid(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return None;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 12 || box_size > bytes.len() {
        return None;
    }
    let brand_slice = &bytes[8..box_size];
    let has_avif_brand = brand_slice
        .as_chunks::<4>()
        .0
        .iter()
        .any(|brand| brand == b"avif" || brand == b"avis");
    has_avif_brand.then_some((1, 1))
}

fn validate_svg_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut rest = text.trim_start_matches('\u{feff}').trim();
    loop {
        if let Some(after) = rest.strip_prefix("<?xml")
            && let Some(end) = after.find("?>")
        {
            rest = after[end + 2..].trim_start();
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!--")
            && let Some(end) = after.find("-->")
        {
            rest = after[end + 3..].trim_start();
            continue;
        }
        if let Some(after) = rest.strip_prefix("<!DOCTYPE") {
            let end = after.find('>')?;
            // Reject internal DTD subsets (`<!DOCTYPE svg [ <!ENTITY ...> ]>`) completely.
            if after[..end].contains('[') {
                return None;
            }
            rest = after[end + 1..].trim_start();
            continue;
        }
        if rest.starts_with("<!ENTITY") || rest.starts_with("<!ELEMENT") {
            return None;
        }
        break;
    }
    let after_open = rest.strip_prefix("<svg")?;
    let next_ok = after_open
        .chars()
        .next()
        .is_some_and(|ch| ch.is_whitespace() || ch == '>' || ch == '/');
    if !next_ok {
        return None;
    }
    let open_end = after_open.find('>')?;
    let open_tag = &after_open[..open_end];
    let has_close = open_tag.trim_end().ends_with('/') || rest.contains("</svg>");
    if !has_close {
        return None;
    }
    Some(extract_svg_dimensions(open_tag).unwrap_or((1, 1)))
}

fn extract_svg_dimensions(open_tag: &str) -> Option<(u32, u32)> {
    let w = extract_svg_attr_u32(open_tag, "width");
    let h = extract_svg_attr_u32(open_tag, "height");
    if let (Some(width), Some(height)) = (w, h)
        && width > 0
        && height > 0
    {
        return Some((width, height));
    }
    let viewbox = extract_svg_attr_str(open_tag, "viewBox")?;
    let nums: Vec<f64> = viewbox
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        return Some((nums[2].round() as u32, nums[3].round() as u32));
    }
    None
}

fn extract_svg_attr_u32(tag: &str, name: &str) -> Option<u32> {
    let val = extract_svg_attr_str(tag, name)?;
    let num_str: String = val
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let parsed = num_str.parse::<f64>().ok()?;
    (parsed > 0.0 && parsed.is_finite()).then_some(parsed.round() as u32)
}

fn extract_svg_attr_str<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = tag[search..].find(name) {
        let start = search + rel;
        let boundary_before = start == 0 || bytes[start - 1].is_ascii_whitespace();
        let after_name = &tag[start + name.len()..];
        if boundary_before && let Some(after_eq) = after_name.trim_start().strip_prefix('=') {
            let val_part = after_eq.trim_start();
            let quote = val_part.as_bytes().first().copied()?;
            if (quote == b'"' || quote == b'\'')
                && let Some(end) = val_part[1..].find(quote as char)
            {
                return Some(&val_part[1..1 + end]);
            }
        }
        search = start + name.len();
    }
    None
}
