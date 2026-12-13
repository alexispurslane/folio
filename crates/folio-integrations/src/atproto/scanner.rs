//! PDS publication scanner, icon fetcher, and sibling-post / URL heuristic detector for
//! `PublicationFormat` and `PathPattern`.

use crate::IntegrationError;
use crate::atproto::types::{
    AtprotoRpc, ListedRecord, PathPattern, PublicationFormat, ScannedPublication,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use url::Url;

const PUBLICATIONS_COLLECTION: &str = "site.standard.publication";
const GREENGALE_PUB_COLLECTION: &str = "app.greengale.publication";
const DOCUMENTS_COLLECTION: &str = "site.standard.document";

const PAGE_SIZE: u32 = 100;
const MAX_PUBLICATION_PAGES: usize = 50;
const MAX_GREENGALE_PUB_PAGES: usize = 5;
const MAX_DOCUMENTS_TO_SCAN: usize = 200;
const MAX_DOCUMENT_PAGES: usize = 10;
const MAX_ICON_BYTES: usize = 1_048_576;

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
    let mut rkey_votes = 0usize;
    let mut root_slug_votes = 0usize;
    let mut prefix_votes: BTreeMap<String, usize> = BTreeMap::new();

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
        if segments.len() == 1 {
            let rkey = extract_rkey(&doc.uri);
            if (!rkey.is_empty() && segments[0] == rkey) || is_tid_like(segments[0]) {
                rkey_votes += 1;
            } else {
                root_slug_votes += 1;
            }
        } else {
            let prefix = format!("/{}", segments[..segments.len() - 1].join("/"));
            *prefix_votes.entry(prefix).or_insert(0) += 1;
        }
    }

    select_winning_path_pattern(rkey_votes, root_slug_votes, &prefix_votes)
        .unwrap_or_else(|| default_path_pattern(format))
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

    let mut scanned = Vec::with_capacity(pub_records.len());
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
        let has_gg = matches_greengale_publication(&greengale_pubs, &url, &rkey);
        let (detected_format, format_inferred_by_fallback) =
            infer_publication_format(&url, &siblings, has_gg);
        let path_pattern = infer_path_pattern(&siblings, detected_format);
        let icon_bytes = fetch_publication_icon(rpc, &pub_rec.value).await;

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
        tb.cmp(&ta)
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

fn host_matches_domain(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    host.len() > domain.len()
        && host.ends_with(domain)
        && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

fn select_winning_path_pattern(
    rkey_votes: usize,
    root_slug_votes: usize,
    prefix_votes: &BTreeMap<String, usize>,
) -> Option<PathPattern> {
    let mut best_prefix: Option<(&str, usize)> = None;
    let mut prefix_tied = false;

    for (prefix, &count) in prefix_votes {
        match best_prefix {
            None => best_prefix = Some((prefix.as_str(), count)),
            Some((_, best_count)) if count > best_count => {
                best_prefix = Some((prefix.as_str(), count));
                prefix_tied = false;
            }
            Some((_, best_count)) if count == best_count => {
                prefix_tied = true;
            }
            Some(_) => {}
        }
    }

    let best_prefix_count = best_prefix.map_or(0, |(_, count)| count);
    if rkey_votes == 0 && root_slug_votes == 0 && best_prefix_count == 0 {
        return None;
    }
    if rkey_votes > root_slug_votes && rkey_votes > best_prefix_count {
        return Some(PathPattern::RkeyOnly);
    }
    if !prefix_tied && best_prefix_count > rkey_votes && best_prefix_count > root_slug_votes {
        let (prefix, _) = best_prefix?;
        return Some(PathPattern::PrefixedSlug {
            prefix: prefix.to_owned(),
        });
    }
    if root_slug_votes > rkey_votes && root_slug_votes > best_prefix_count {
        return Some(PathPattern::RootSlug);
    }
    None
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

fn collect_matching_siblings<'a>(
    pub_rec: &ListedRecord,
    pub_url: &str,
    docs: &'a [ListedRecord],
) -> Vec<&'a ListedRecord> {
    let uri_norm = pub_rec.uri.trim_end_matches('/');
    let url_norm = pub_url.trim_end_matches('/');

    docs.iter()
        .filter(|doc| {
            let Some(site) = doc.value.get("site").and_then(Value::as_str) else {
                return false;
            };
            let site_norm = site.trim().trim_end_matches('/');
            site_norm == uri_norm || (!url_norm.is_empty() && site_norm == url_norm)
        })
        .collect()
}

fn matches_greengale_publication(
    greengale_pubs: &[ListedRecord],
    pub_url: &str,
    pub_rkey: &str,
) -> bool {
    let target_url = pub_url.trim_end_matches('/');
    for gg in greengale_pubs {
        if let Some(gg_url) = gg
            .value
            .get("url")
            .and_then(Value::as_str)
            .map(|u| u.trim().trim_end_matches('/'))
            .filter(|u| !u.is_empty())
        {
            if !target_url.is_empty() && gg_url.eq_ignore_ascii_case(target_url) {
                return true;
            }
        } else {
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
        Ok(bytes) if !bytes.is_empty() && bytes.len() <= MAX_ICON_BYTES => Some(bytes),
        _ => None,
    }
}
