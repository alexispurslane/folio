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
use crate::publish::load_unique_local_images;
use folio_core::PublishedPostLink;
use folio_core::time::{SystemTime, UNIX_EPOCH};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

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
    let mut loaded =
        load_unique_local_images(paths, MAX_UPLOAD_BLOB_BYTES, "1,000,000-byte ATProto blob")
            .map_err(|err| err.to_string())?;
    let mut uploaded = UploadedBlobMap::new();
    for path in paths {
        let Some(image) = loaded.remove(path) else {
            continue;
        };
        let blob = rpc
            .upload_blob(image.bytes, image.mime_type)
            .await
            .map_err(|err| err.to_string())?;
        uploaded.insert(
            path.clone(),
            UploadedBlobInfo {
                blob,
                width: image.width,
                height: image.height,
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
    let std_res = if is_update {
        rpc.put_record(STANDARD_DOCUMENT_COLLECTION, &rkey, std_record)
            .await
    } else {
        rpc.create_record(STANDARD_DOCUMENT_COLLECTION, Some(&rkey), std_record)
            .await
    };
    let std_receipt = match std_res {
        Ok(receipt) => receipt,
        Err(err) => {
            if !is_update && greengale_receipt.is_some() {
                let _ = rpc.delete_record(GREENGALE_DOCUMENT_COLLECTION, &rkey).await;
            }
            return Err(err);
        }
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
        #[cfg(not(target_arch = "wasm32"))]
        let filled = aws_lc_rs::rand::fill(&mut raw).is_ok();
        #[cfg(target_arch = "wasm32")]
        let filled = getrandom::getrandom(&mut raw).is_ok();
        if filled {
            u16::from_be_bytes(raw) & TID_CLOCK_MASK
        } else {
            (std::process::id() as u16) & TID_CLOCK_MASK
        }
    })
}
