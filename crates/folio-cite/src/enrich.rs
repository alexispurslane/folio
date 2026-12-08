//! On-first-cite web metadata enrichment (HTML meta/OpenGraph/Dublin Core/Highwire + CrossRef).

use crate::model::{CiteError, MetadataUpdate};
use std::time::Duration;

/// Extracts citation metadata from an HTML document (Highwire `citation_*`, OpenGraph,
/// Dublin Core, standard `author`, and `<title>`).
pub fn parse_html_metadata(_url: &str, html: &str) -> MetadataUpdate {
    let metas = extract_meta_tags(html);

    let first_of = |keys: &[&str]| -> Option<String> {
        for &k in keys {
            if let Some((_, val)) = metas.iter().find(|(name, _)| name.eq_ignore_ascii_case(k)) {
                let clean = decode_html_entities(val.trim());
                if !clean.is_empty() {
                    return Some(clean);
                }
            }
        }
        None
    };

    let all_of = |keys: &[&str]| -> Vec<String> {
        let mut out = Vec::new();
        for &k in keys {
            for (name, val) in &metas {
                if name.eq_ignore_ascii_case(k) {
                    let clean = decode_html_entities(val.trim());
                    if !clean.is_empty() && !out.contains(&clean) {
                        out.push(clean);
                    }
                }
            }
            if !out.is_empty() {
                break;
            }
        }
        out
    };

    let title = first_of(&["citation_title", "dc.title", "og:title", "twitter:title"])
        .or_else(|| extract_title_tag(html));

    let authors = all_of(&["citation_author", "dc.creator", "author", "article:author"]);

    let date = first_of(&[
        "citation_publication_date",
        "citation_date",
        "article:published_time",
        "dc.date",
        "pubdate",
        "date",
    ])
    .map(|d| normalize_iso_date(&d));

    let publisher = first_of(&[
        "citation_journal_title",
        "citation_publisher",
        "og:site_name",
        "dc.publisher",
        "publisher",
    ]);

    let doi = first_of(&["citation_doi", "dc.identifier.doi", "prism.doi"])
        .map(|d| d.trim_start_matches("https://doi.org/").trim_start_matches("doi:").to_owned());

    MetadataUpdate {
        title,
        authors: (!authors.is_empty()).then_some(authors),
        date,
        publisher,
        doi,
        enriched: Some(true),
    }
}

/// Fetches a bookmark URL asynchronously and parses its metadata, falling back cleanly when
/// offline or unreachable.
pub async fn fetch_url_metadata(
    client: &reqwest::Client,
    url: &str,
) -> Result<MetadataUpdate, CiteError> {
    let resp = client
        .get(url)
        .timeout(Duration::from_secs(6))
        .header("User-Agent", "Folio/0.1 (Academic Markdown Writer)")
        .send()
        .await
        .map_err(|e| CiteError::Http(e.to_string()))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(CiteError::Http(format!("HTTP {status} for {url}")));
    }

    let body = resp
        .text()
        .await
        .map_err(|e| CiteError::Http(e.to_string()))?;

    // Only inspect the `<head>` (first 128 KB) to keep parsing instant on large pages.
    let head_slice = &body[..body.len().min(131_072)];
    Ok(parse_html_metadata(url, head_slice))
}

fn extract_meta_tags(html: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0usize;

    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let Some(end_rel) = html[start..].find('>') else {
            break;
        };
        let tag = &html[start..=start + end_rel];
        let name = extract_attr(tag, "name").or_else(|| extract_attr(tag, "property"));
        let content = extract_attr(tag, "content");
        if let (Some(n), Some(c)) = (name, content) {
            out.push((n, c));
        }
        pos = start + end_rel + 1;
    }
    out
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let pattern = format!("{attr}=");
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(&pattern) {
        let idx = search_from + rel;
        let prev_ok = idx == 0 || tag.as_bytes()[idx - 1].is_ascii_whitespace();
        if !prev_ok {
            search_from = idx + pattern.len();
            continue;
        }
        let val_start = idx + pattern.len();
        let rest = tag[val_start..].trim_start();
        let first = rest.as_bytes().first().copied()?;
        if first == b'"' || first == b'\'' {
            let quote = first as char;
            let end = rest[1..].find(quote)?;
            return Some(rest[1..1 + end].to_owned());
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        return Some(rest[..end].to_owned());
    }
    None
}

fn extract_title_tag(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let after_open = start + html[start..].find('>')? + 1;
    let end = after_open + lower[after_open..].find("</title>")?;
    let title = decode_html_entities(html[after_open..end].trim());
    (!title.is_empty()).then_some(title)
}

fn normalize_iso_date(raw: &str) -> String {
    let trimmed = raw.trim();
    // Trim ISO timestamps like `2024-05-12T10:30:00Z` down to `2024-05-12`.
    if let Some((date_part, _)) = trimmed.split_once('T') {
        return date_part.replace('/', "-");
    }
    trimmed.replace('/', "-")
}

fn decode_html_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}
