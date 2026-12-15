//! PDS publication scanner, icon fetcher, and sibling-post / URL heuristic detector for
//! `PublicationFormat` and `PathPattern`.

use crate::IntegrationError;
use crate::atproto::types::{
    AtprotoRpc, ListedRecord, MAX_ICON_BYTES, PathPattern, PublicationFormat, ScannedPublication,
};
use chrono::DateTime;
use image::ImageFormat;
use image::imageops::FilterType;
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use url::Url;

const PUBLICATIONS_COLLECTION: &str = "site.standard.publication";
const GREENGALE_PUB_COLLECTION: &str = "app.greengale.publication";
const DOCUMENTS_COLLECTION: &str = "site.standard.document";

const PAGE_SIZE: u32 = 100;
const MAX_PUBLICATION_PAGES: usize = 50;
const MAX_GREENGALE_PUB_PAGES: usize = 5;
const MAX_DOCUMENTS_TO_SCAN: usize = 200;
const MAX_DOCUMENT_PAGES: usize = 10;
const MAX_ICON_PX: u32 = 64;
const MAX_ICON_SOURCE_DIM: u32 = 2048;
const MAX_ICON_DECODE_ALLOC_BYTES: u64 = 16 * 1024 * 1024;

/// Infers `(PublicationFormat, inferred_by_fallback)` from sibling `site.standard.document`
/// records, publication base `url`, and optional `app.greengale.publication` presence.
#[must_use]
pub fn infer_publication_format(
    publication_url: &str,
    sibling_docs: &[&ListedRecord],
    has_greengale_pub: bool,
) -> (PublicationFormat, bool) {
    if let Some(fmt) = detect_format_from_siblings(sibling_docs) {
        return (fmt, false);
    }

    let host = Url::parse(publication_url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_ascii_lowercase));

    if let Some(ref h) = host {
        if host_matches_domain(h, "leaflet.pub") {
            return (PublicationFormat::Leaflet, false);
        }
        if host_matches_domain(h, "offprint.app") {
            return (PublicationFormat::Offprint, false);
        }
        if host_matches_domain(h, "pckt.blog") {
            return (PublicationFormat::Pckt, false);
        }
    }

    if has_greengale_pub
        || host
            .as_deref()
            .is_some_and(|h| host_matches_domain(h, "greengale.app"))
    {
        return (PublicationFormat::GreenGale, false);
    }

    (PublicationFormat::Markpub, true)
}

/// Infers the URL [`PathPattern`] from existing sibling `site.standard.document` records and
/// the detected [`PublicationFormat`].
#[must_use]
pub fn infer_path_pattern(
    sibling_docs: &[&ListedRecord],
    format: PublicationFormat,
) -> PathPattern {
    let mut votes: BTreeMap<PathPattern, usize> = BTreeMap::new();

    for doc in sibling_docs {
        let Some(raw_path) = doc.value.get("path").and_then(Value::as_str) else {
            continue;
        };
        let segments: Vec<&str> = raw_path
            .trim()
            .trim_matches('/')
            .split('/')
            .filter(|seg| !seg.is_empty())
            .collect();
        if segments.is_empty() {
            continue;
        }
        let rkey = extract_rkey(&doc.uri);
        let last = segments[segments.len() - 1];
        let last_is_rkey = (!rkey.is_empty() && last == rkey) || is_tid_like(last);
        let candidate = if segments.len() == 1 {
            if last_is_rkey {
                PathPattern::RkeyOnly
            } else {
                PathPattern::RootSlug
            }
        } else {
            let prefix = format!("/{}", segments[..segments.len() - 1].join("/"));
            if last_is_rkey {
                PathPattern::PrefixedRkey { prefix }
            } else {
                PathPattern::PrefixedSlug { prefix }
            }
        };
        *votes.entry(candidate).or_insert(0) += 1;
    }

    select_winning_path_pattern(&votes).unwrap_or_else(|| default_path_pattern(format))
}

/// Scans the authenticated user's PDS for `site.standard.publication` (and
/// `app.greengale.publication`), fetches publication icons, inspects sibling
/// `site.standard.document` records, and returns enriched [`ScannedPublication`] entries.
pub async fn scan_publications<R: AtprotoRpc>(
    rpc: &mut R,
) -> Result<Vec<ScannedPublication>, IntegrationError> {
    let pub_records = paginate_collection(
        rpc,
        PUBLICATIONS_COLLECTION,
        usize::MAX,
        MAX_PUBLICATION_PAGES,
    )
    .await?;

    if pub_records.is_empty() {
        return Ok(Vec::new());
    }

    let greengale_pubs = paginate_collection(
        rpc,
        GREENGALE_PUB_COLLECTION,
        100,
        MAX_GREENGALE_PUB_PAGES,
    )
    .await
    .unwrap_or_default();

    let doc_records = paginate_collection(
        rpc,
        DOCUMENTS_COLLECTION,
        MAX_DOCUMENTS_TO_SCAN,
        MAX_DOCUMENT_PAGES,
    )
    .await?;

    const MAX_PUBLICATION_ICONS: usize = 100;
    let mut scanned = Vec::with_capacity(pub_records.len());
    let mut icon_downloads = 0usize;
    for pub_rec in &pub_records {
        let rkey = extract_rkey(&pub_rec.uri).to_owned();
        let url = pub_rec
            .value
            .get("url")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_owned();
        let name = extract_publication_name(&pub_rec.value, &url, &rkey);
        let description = pub_rec
            .value
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        let siblings = collect_matching_siblings(pub_rec, &url, &doc_records);
        let has_gg = has_greengale_preference(&pub_rec.value)
            || matches_greengale_publication(&greengale_pubs, &url, &rkey);
        let (detected_format, format_inferred_by_fallback) =
            infer_publication_format(&url, &siblings, has_gg);
        let path_pattern = infer_path_pattern(&siblings, detected_format);
        let icon_bytes = if icon_downloads < MAX_PUBLICATION_ICONS {
            icon_downloads += 1;
            fetch_publication_icon(rpc, &pub_rec.value).await
        } else {
            None
        };

        scanned.push(ScannedPublication {
            at_uri: pub_rec.uri.clone(),
            rkey,
            name,
            url,
            description,
            detected_format,
            format_inferred_by_fallback,
            path_pattern,
            icon_bytes,
            format_override: None,
        });
    }

    scanned.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.at_uri.cmp(&b.at_uri))
    });

    Ok(scanned)
}

fn detect_format_from_siblings(sibling_docs: &[&ListedRecord]) -> Option<PublicationFormat> {
    let mut ordered: Vec<&ListedRecord> = sibling_docs.to_vec();
    ordered.sort_by(|a, b| {
        let ta = a.value.get("publishedAt").and_then(Value::as_str);
        let tb = b.value.get("publishedAt").and_then(Value::as_str);
        compare_published_at_desc(ta, tb)
    });

    for doc in ordered {
        let content_type = doc
            .value
            .get("content")
            .and_then(|c| c.get("$type"))
            .and_then(Value::as_str);
        match content_type {
            Some("pub.leaflet.content") => return Some(PublicationFormat::Leaflet),
            Some("app.offprint.content") => return Some(PublicationFormat::Offprint),
            Some("blog.pckt.content") => return Some(PublicationFormat::Pckt),
            Some("app.greengale.document#contentRef") => {
                return Some(PublicationFormat::GreenGale);
            }
            Some("at.markpub.markdown") => return Some(PublicationFormat::Markpub),
            _ => {}
        }
    }
    None
}

fn compare_published_at_desc(a: Option<&str>, b: Option<&str>) -> Ordering {
    let parsed_a = a.and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok());
    let parsed_b = b.and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok());
    match (parsed_a, parsed_b) {
        (Some(da), Some(db)) => db.cmp(&da),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => b.cmp(&a),
    }
}

fn host_matches_domain(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

fn select_winning_path_pattern(votes: &BTreeMap<PathPattern, usize>) -> Option<PathPattern> {
    let mut best: Option<(&PathPattern, usize)> = None;
    let mut tied = false;

    for (pattern, &count) in votes {
        if count == 0 {
            continue;
        }
        match best {
            None => best = Some((pattern, count)),
            Some((_, best_count)) if count > best_count => {
                best = Some((pattern, count));
                tied = false;
            }
            Some((_, best_count)) if count == best_count => {
                tied = true;
            }
            Some(_) => {}
        }
    }

    if tied {
        None
    } else {
        best.map(|(pattern, _)| pattern.clone())
    }
}

const fn default_path_pattern(format: PublicationFormat) -> PathPattern {
    match format {
        PublicationFormat::Leaflet | PublicationFormat::GreenGale => PathPattern::RkeyOnly,
        PublicationFormat::Offprint | PublicationFormat::Pckt | PublicationFormat::Markpub => {
            PathPattern::RootSlug
        }
    }
}

fn extract_rkey(at_uri: &str) -> &str {
    at_uri
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
}

/// Checks whether a single path segment looks like an ATProto 13-character base32-sortable TID
/// (starting with a timestamp digit `2..=7` so 13-letter English slugs like `documentation` are
/// not misclassified as TIDs).
fn is_tid_like(segment: &str) -> bool {
    let bytes = segment.as_bytes();
    bytes.len() == 13
        && matches!(bytes[0], b'2'..=b'7')
        && bytes
            .iter()
            .all(|&b| matches!(b, b'2'..=b'7' | b'a'..=b'z'))
}

async fn paginate_collection<R: AtprotoRpc>(
    rpc: &mut R,
    collection: &str,
    max_records: usize,
    max_pages: usize,
) -> Result<Vec<ListedRecord>, IntegrationError> {
    let mut records = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen_cursors: HashSet<String> = HashSet::new();

    for _ in 0..max_pages {
        if records.len() >= max_records {
            break;
        }
        let remaining = max_records.saturating_sub(records.len());
        let limit = PAGE_SIZE.min(u32::try_from(remaining).unwrap_or(PAGE_SIZE));
        let page = rpc
            .list_records(collection, limit, cursor.as_deref())
            .await?;
        let empty_page = page.records.is_empty();
        for rec in page.records {
            if records.len() >= max_records {
                break;
            }
            records.push(rec);
        }
        match page.cursor {
            Some(next) if !next.is_empty() && !empty_page && seen_cursors.insert(next.clone()) => {
                cursor = Some(next);
            }
            _ => break,
        }
    }

    Ok(records)
}

fn normalize_comparable_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Ok(parsed) = Url::parse(trimmed) {
        return parsed.as_str().trim_end_matches('/').to_owned();
    }
    trimmed.to_owned()
}

fn collect_matching_siblings<'a>(
    pub_rec: &ListedRecord,
    pub_url: &str,
    docs: &'a [ListedRecord],
) -> Vec<&'a ListedRecord> {
    let uri_norm = pub_rec.uri.trim().trim_end_matches('/');
    let url_norm = normalize_comparable_url(pub_url);

    docs.iter()
        .filter(|doc| {
            let Some(site) = doc.value.get("site").and_then(Value::as_str) else {
                return false;
            };
            let site_trimmed = site.trim().trim_end_matches('/');
            if site_trimmed == uri_norm {
                return true;
            }
            !url_norm.is_empty() && normalize_comparable_url(site_trimmed) == url_norm
        })
        .collect()
}

fn has_greengale_preference(pub_value: &Value) -> bool {
    pub_value
        .get("preferences")
        .and_then(|prefs| prefs.get("greengale"))
        .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
}

fn matches_greengale_publication(
    greengale_pubs: &[ListedRecord],
    pub_url: &str,
    pub_rkey: &str,
) -> bool {
    let target_url = normalize_comparable_url(pub_url);
    for gg in greengale_pubs {
        if let Some(gg_url) = gg
            .value
            .get("url")
            .and_then(Value::as_str)
            .map(normalize_comparable_url)
            .filter(|u| !u.is_empty())
            && !target_url.is_empty()
            && gg_url == target_url
        {
            return true;
        }
        let gg_rkey = extract_rkey(&gg.uri);
        if !pub_rkey.is_empty() && gg_rkey == pub_rkey {
            return true;
        }
    }
    false
}

fn extract_publication_name(value: &Value, url: &str, rkey: &str) -> String {
    if let Some(name) = value
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return name.to_owned();
    }
    if let Ok(parsed) = Url::parse(url)
        && let Some(host) = parsed.host_str()
        && !host.is_empty()
    {
        return host.to_owned();
    }
    if !rkey.is_empty() {
        return rkey.to_owned();
    }
    "Untitled Publication".to_owned()
}

async fn fetch_publication_icon<R: AtprotoRpc>(rpc: &mut R, value: &Value) -> Option<Vec<u8>> {
    let icon = value.get("icon")?;
    let cid = icon
        .get("ref")
        .and_then(|r| r.get("$link"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let max_u64 = u64::try_from(MAX_ICON_BYTES).unwrap_or(u64::MAX);
    if icon
        .get("size")
        .and_then(Value::as_u64)
        .is_some_and(|size| size > max_u64)
    {
        return None;
    }

    match rpc.get_blob(cid).await {
        Ok(bytes) => normalize_publication_icon_to_png(&bytes),
        Err(_) => None,
    }
}

fn normalize_publication_icon_to_png(raw: &[u8]) -> Option<Vec<u8>> {
    if raw.is_empty() || raw.len() > MAX_ICON_BYTES {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ICON_SOURCE_DIM);
    limits.max_image_height = Some(MAX_ICON_SOURCE_DIM);
    limits.max_alloc = Some(MAX_ICON_DECODE_ALLOC_BYTES);

    let dim_reader = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let (w, h) = dim_reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || w > MAX_ICON_SOURCE_DIM || h > MAX_ICON_SOURCE_DIM {
        return None;
    }

    let mut decoder = image::ImageReader::new(Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    decoder.limits(limits);
    let decoded = decoder.decode().ok()?;
    let (dw, dh) = (decoded.width(), decoded.height());
    if dw == 0 || dh == 0 || dw > MAX_ICON_SOURCE_DIM || dh > MAX_ICON_SOURCE_DIM {
        return None;
    }
    let resized = if dw > MAX_ICON_PX || dh > MAX_ICON_PX {
        decoded.resize(MAX_ICON_PX, MAX_ICON_PX, FilterType::Lanczos3)
    } else {
        decoded
    };
    let mut out = Cursor::new(Vec::with_capacity(2048));
    resized.write_to(&mut out, ImageFormat::Png).ok()?;
    Some(out.into_inner())
}
