//! ATProto TID generation, deduplicated PDS image upload, and multi-publication publisher.

use crate::IntegrationError;
use crate::atproto::drivers::{
    GreenGaleDocumentBuildArgs, StandardContentTarget, StandardDocumentBuildArgs,
    build_greengale_document_record, build_standard_document_record,
};
use crate::atproto::types::{
    AtprotoRpc, PublishRequest, PublicationFormat, PublicationPublishResult, ScannedPublication,
    UploadedBlobInfo, UploadedBlobMap,
};
use folio_core::PublishedPostLink;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const STANDARD_DOCUMENT_COLLECTION: &str = "site.standard.document";
const GREENGALE_DOCUMENT_COLLECTION: &str = "app.greengale.document";
const MAX_UPLOAD_BLOB_BYTES: usize = 1_000_000;
const TID_ALPHABET: &[u8; 32] = b"234567abcdefghijklmnopqrstuvwxyz";
const TID_TIMESTAMP_MASK: u64 = (1u64 << 53) - 1;
const TID_CLOCK_MASK: u16 = 0x03FF;

static LAST_TID_US: AtomicU64 = AtomicU64::new(0);
static PROCESS_CLOCK_ID: OnceLock<u16> = OnceLock::new();

/// Generates a valid 13-character base32-sortable ATProto TID (`[234567abcdefghijklmnopqrstuvwxyz]`).
#[must_use]
pub fn generate_tid() -> String {
    let now_us = current_unix_micros();
    let ts_us = allocate_monotonic_micros(now_us);
    let clock_id = process_clock_id();
    let encoded = ((ts_us & TID_TIMESTAMP_MASK) << 10) | u64::from(clock_id & TID_CLOCK_MASK);

    let mut out = [0u8; 13];
    for (idx, slot) in out.iter_mut().enumerate() {
        let shift = (12 - idx) * 5;
        let digit = ((encoded >> shift) & 0x1F) as usize;
        *slot = TID_ALPHABET[digit];
    }
    String::from_utf8(out.to_vec()).expect("ASCII TID")
}

/// Uploads unique local images once and creates or updates (`putRecord`) the document across
/// every selected publication in `request`.
pub async fn publish_to_publications<R: AtprotoRpc>(
    rpc: &mut R,
    request: &PublishRequest,
) -> Vec<PublicationPublishResult> {
    let needs_blobs = !request.publications.is_empty() && !request.doc.local_images.is_empty();

    let upload_outcome = if needs_blobs {
        upload_unique_images(rpc, &request.doc.local_images).await
    } else {
        Ok(UploadedBlobMap::new())
    };

    let mut results = Vec::with_capacity(request.publications.len());

    for publication in &request.publications {
        let outcome = match &upload_outcome {
            Ok(blobs) => publish_one_publication(rpc, request, publication, blobs)
                .await
                .map_err(|err| err.to_string()),
            Err(err) => Err(err.clone()),
        };

        results.push(PublicationPublishResult {
            publication_uri: publication.at_uri.clone(),
            publication_name: publication.name.clone(),
            outcome,
        });
    }

    results
}

async fn upload_unique_images<R: AtprotoRpc>(
    rpc: &mut R,
    paths: &[PathBuf],
) -> Result<UploadedBlobMap, String> {
    let mut uploaded = UploadedBlobMap::new();
    for path in paths {
        if uploaded.contains_key(path) {
            continue;
        }
        let bytes = read_bounded_local_image(path)?;
        let (mime_type, width, height) = validate_image_bytes(path, &bytes)?;
        let blob = rpc
            .upload_blob(bytes, mime_type)
            .await
            .map_err(|err| err.to_string())?;
        uploaded.insert(
            path.clone(),
            UploadedBlobInfo {
                blob,
                width,
                height,
            },
        );
    }
    Ok(uploaded)
}

fn read_bounded_local_image(path: &Path) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|err| {
        format!(
            "referenced local image `{}` could not be read: {err}",
            path.display()
        )
    })?;
    if !meta.is_file() {
        return Err(format!(
            "referenced local image `{}` is not a regular file",
            path.display()
        ));
    }
    if meta.len() > MAX_UPLOAD_BLOB_BYTES as u64 {
        return Err(format!(
            "referenced local image `{}` is {} bytes, exceeding the 1,000,000-byte ATProto blob limit",
            path.display(),
            meta.len()
        ));
    }
    let bytes = std::fs::read(path).map_err(|err| {
        format!(
            "referenced local image `{}` could not be read: {err}",
            path.display()
        )
    })?;
    if bytes.is_empty() {
        return Err(format!(
            "referenced local image `{}` is empty",
            path.display()
        ));
    }
    if bytes.len() > MAX_UPLOAD_BLOB_BYTES {
        return Err(format!(
            "referenced local image `{}` is {} bytes, exceeding the 1,000,000-byte ATProto blob limit",
            path.display(),
            bytes.len()
        ));
    }
    Ok(bytes)
}

async fn publish_one_publication<R: AtprotoRpc>(
    rpc: &mut R,
    request: &PublishRequest,
    publication: &ScannedPublication,
    blobs: &UploadedBlobMap,
) -> Result<PublishedPostLink, IntegrationError> {
    let format = publication.effective_format();
    let existing = request.existing_links.get(&publication.at_uri);
    let is_update = existing.is_some();

    let (rkey, path, published_at, updated_at) = match existing {
        Some(link) => (
            link.rkey.clone(),
            link.path.clone(),
            link.published_at.clone(),
            Some(request.now_iso8601.as_str()),
        ),
        None => {
            let fresh_rkey = generate_tid();
            let rendered_path = publication
                .path_pattern
                .render(&fresh_rkey, &request.doc.slug);
            (fresh_rkey, rendered_path, request.now_iso8601.clone(), None)
        }
    };

    let greengale_receipt = if format == PublicationFormat::GreenGale {
        let gg_args = GreenGaleDocumentBuildArgs {
            publication_url: &publication.url,
            path: &path,
            published_at: &published_at,
            pds_url: rpc.pds_url(),
            did: rpc.did(),
        };
        let gg_record = build_greengale_document_record(&request.doc, blobs, &gg_args);
        let receipt = if is_update {
            rpc.put_record(GREENGALE_DOCUMENT_COLLECTION, &rkey, gg_record)
                .await?
        } else {
            rpc.create_record(GREENGALE_DOCUMENT_COLLECTION, Some(&rkey), gg_record)
                .await?
        };
        Some(receipt)
    } else {
        None
    };

    let target = match format {
        PublicationFormat::Leaflet => StandardContentTarget::Leaflet,
        PublicationFormat::Offprint => StandardContentTarget::Offprint,
        PublicationFormat::Pckt => StandardContentTarget::Pckt,
        PublicationFormat::Markpub => StandardContentTarget::Markpub,
        PublicationFormat::GreenGale => {
            StandardContentTarget::GreenGale(greengale_receipt.as_ref().expect("greengale receipt"))
        }
    };
    let build_args = StandardDocumentBuildArgs {
        publication_uri: &publication.at_uri,
        path: &path,
        target,
        published_at: &published_at,
        updated_at,
        pds_url: rpc.pds_url(),
        did: rpc.did(),
    };
    let std_record = build_standard_document_record(&request.doc, blobs, &build_args);
    let std_receipt = if is_update {
        rpc.put_record(STANDARD_DOCUMENT_COLLECTION, &rkey, std_record)
            .await?
    } else {
        rpc.create_record(STANDARD_DOCUMENT_COLLECTION, Some(&rkey), std_record)
            .await?
    };

    Ok(PublishedPostLink {
        publication_uri: publication.at_uri.clone(),
        document_uri: std_receipt.uri,
        rkey,
        path,
        format: format.as_str().to_owned(),
        published_at,
        updated_at: request.now_iso8601.clone(),
        greengale_uri: greengale_receipt.map(|r| r.uri),
    })
}

fn validate_image_bytes(path: &Path, bytes: &[u8]) -> Result<(&'static str, u32, u32), String> {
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
    Err(format!(
        "referenced local image `{}` is not a valid supported image (PNG, JPEG, GIF, WebP, AVIF, BMP, TIFF, or SVG)",
        path.display()
    ))
}

fn verify_raster_format(fmt: image::ImageFormat, bytes: &[u8]) -> Option<(&'static str, (u32, u32))> {
    match fmt {
        image::ImageFormat::Png => {
            decode_image_dims(fmt, bytes).map(|dims| ("image/png", dims))
        }
        image::ImageFormat::Jpeg => {
            decode_image_dims(fmt, bytes).map(|dims| ("image/jpeg", dims))
        }
        image::ImageFormat::WebP => {
            decode_image_dims(fmt, bytes).map(|dims| ("image/webp", dims))
        }
        image::ImageFormat::Gif => parse_gif_dims(bytes).map(|dims| ("image/gif", dims)),
        image::ImageFormat::Bmp => parse_bmp_dims(bytes).map(|dims| ("image/bmp", dims)),
        image::ImageFormat::Tiff => parse_tiff_valid(bytes).map(|dims| ("image/tiff", dims)),
        image::ImageFormat::Avif => parse_avif_valid(bytes).map(|dims| ("image/avif", dims)),
        _ => None,
    }
}

fn decode_image_dims(fmt: image::ImageFormat, bytes: &[u8]) -> Option<(u32, u32)> {
    let decoded = image::ImageReader::with_format(Cursor::new(bytes), fmt)
        .decode()
        .ok()?;
    let (w, h) = (decoded.width(), decoded.height());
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
        if let Some(after) = rest.strip_prefix("<!DOCTYPE")
            && let Some(end) = after.find('>')
        {
            rest = after[end + 1..].trim_start();
            continue;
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

fn current_unix_micros() -> u64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(dur.as_micros()).unwrap_or(TID_TIMESTAMP_MASK) & TID_TIMESTAMP_MASK
}

fn allocate_monotonic_micros(now_us: u64) -> u64 {
    loop {
        let prev = LAST_TID_US.load(Ordering::Relaxed);
        let next = if now_us > prev {
            now_us
        } else {
            prev.saturating_add(1)
        };
        if LAST_TID_US
            .compare_exchange_weak(prev, next, Ordering::SeqCst, Ordering::Relaxed)
            .is_ok()
        {
            return next;
        }
    }
}

fn process_clock_id() -> u16 {
    *PROCESS_CLOCK_ID.get_or_init(|| {
        let mut raw = [0u8; 2];
        if aws_lc_rs::rand::fill(&mut raw).is_ok() {
            u16::from_be_bytes(raw) & TID_CLOCK_MASK
        } else {
            (std::process::id() as u16) & TID_CLOCK_MASK
        }
    })
}
