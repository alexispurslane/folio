//! ATProto TID generation, deduplicated PDS image upload, and multi-publication publisher.

use crate::IntegrationError;
use crate::atproto::drivers::{
    StandardDocumentBuildArgs, build_greengale_document_record, build_standard_document_record,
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
    let needs_blobs = request
        .publications
        .iter()
        .any(|p| p.effective_format() != PublicationFormat::Markpub);

    let upload_outcome = if needs_blobs && !request.doc.local_images.is_empty() {
        upload_unique_images(rpc, &request.doc.local_images).await
    } else {
        Ok(UploadedBlobMap::new())
    };

    let empty_blobs = UploadedBlobMap::new();
    let mut results = Vec::with_capacity(request.publications.len());

    for publication in &request.publications {
        let format = publication.effective_format();
        let outcome = match (&upload_outcome, format) {
            (Ok(blobs), _) => publish_one_publication(rpc, request, publication, blobs)
                .await
                .map_err(|err| err.to_string()),
            (Err(_), PublicationFormat::Markpub) => {
                publish_one_publication(rpc, request, publication, &empty_blobs)
                    .await
                    .map_err(|err| err.to_string())
            }
            (Err(err), _) => Err(err.clone()),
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
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let (mime_type, width, height) = detect_image_metadata(path, &bytes);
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
        let gg_record = build_greengale_document_record(&request.doc, blobs, &published_at);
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

    let build_args = StandardDocumentBuildArgs {
        publication_uri: &publication.at_uri,
        path: &path,
        format,
        published_at: &published_at,
        updated_at,
        greengale_receipt: greengale_receipt.as_ref(),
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

fn detect_image_metadata(path: &Path, bytes: &[u8]) -> (&'static str, u32, u32) {
    let guessed = image::guess_format(bytes).ok();
    let mime = guessed
        .and_then(image_format_to_mime)
        .or_else(|| mime_from_extension(path))
        .unwrap_or("application/octet-stream");

    let (width, height) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|reader| reader.into_dimensions().ok())
        .map_or((1, 1), |(w, h)| (w.max(1), h.max(1)));

    (mime, width, height)
}

const fn image_format_to_mime(format: image::ImageFormat) -> Option<&'static str> {
    match format {
        image::ImageFormat::Png => Some("image/png"),
        image::ImageFormat::Jpeg => Some("image/jpeg"),
        image::ImageFormat::WebP => Some("image/webp"),
        image::ImageFormat::Gif => Some("image/gif"),
        image::ImageFormat::Ico => Some("image/x-icon"),
        _ => None,
    }
}

fn mime_from_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    if ext.eq_ignore_ascii_case("png") {
        Some("image/png")
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        Some("image/jpeg")
    } else if ext.eq_ignore_ascii_case("webp") {
        Some("image/webp")
    } else if ext.eq_ignore_ascii_case("gif") {
        Some("image/gif")
    } else if ext.eq_ignore_ascii_case("svg") {
        Some("image/svg+xml")
    } else if ext.eq_ignore_ascii_case("ico") {
        Some("image/x-icon")
    } else {
        None
    }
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
