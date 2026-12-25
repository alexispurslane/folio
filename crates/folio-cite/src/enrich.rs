//! On-first-cite scholarly and web metadata enrichment (DOI / Crossref / DataCite CSL-JSON
//! plus HTML Highwire `citation_*`, OpenGraph, and Dublin Core).

use crate::filter::normalize_domain;
use crate::model::{CitationKind, CiteError, MetadataUpdate};
use crate::net_guard::{
    apply_request_timeout, read_response_bytes_capped, read_response_html_head_capped,
    resolve_and_verify_public_host, validate_public_http_url,
};
use serde_json::Value;
use std::time::Duration;

const MAX_DOI_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_HTML_HEAD_BYTES: usize = 131_072;

/// Parsed web URL or DOI typed or pasted manually after `[@` in the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualCitationLink {
    pub url: String,
    pub domain: String,
    pub doi: Option<String>,
    pub fallback_title: String,
}

const COMMON_BARE_TLDS: &[&str] = &[
    "ac", "ai", "app", "art", "au", "be", "br", "ca", "ch", "cn", "co", "com", "de", "dev", "edu",
    "es", "eu", "fr", "gg", "gov", "in", "info", "int", "io", "it", "jp", "kr", "ly", "me", "mil",
    "net", "news", "nl", "no", "nz", "org", "pl", "press", "pub", "rs", "science", "se", "sh",
    "to", "tv", "uk", "wiki", "xyz",
];

/// Parses a manually typed or pasted web link (`https://...`, `http://...`, `www....`,
/// `domain.tld/path`, bare known-TLD domain, `doi:10.xxxx/...`, or bare `10.xxxx/...`) into a
/// normalized `ManualCitationLink`. Returns `None` for plain search text or unsafe schemes.
pub fn parse_manual_citation_url(raw: &str) -> Option<ManualCitationLink> {
    let trimmed = raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    if trimmed.is_empty() || trimmed.len() > 2048 || trimmed.chars().any(char::is_whitespace) {
        return None;
    }

    // 1. Explicit `doi:` URN or bare `10.xxxx/...` DOI.
    let doi_candidate = trimmed
        .strip_prefix("doi:")
        .or_else(|| trimmed.strip_prefix("DOI:"))
        .unwrap_or(trimmed);
    if doi_candidate.starts_with("10.")
        && !doi_candidate.contains("://")
        && let Some(doi) = sanitize_doi(doi_candidate)
    {
        let url = format!("https://doi.org/{doi}");
        return Some(ManualCitationLink {
            url,
            domain: "doi.org".to_owned(),
            fallback_title: format!("DOI {doi}"),
            doi: Some(doi),
        });
    }

    // 2. Reject explicit non-HTTP(S) schemes (such as `javascript:`, `file:`, `mailto:`).
    let normalized_input = if let Some(scheme_end) = trimmed.find(':') {
        let before_colon = &trimmed[..scheme_end];
        let after_colon = &trimmed[scheme_end + 1..];
        if after_colon.starts_with("//") {
            if !before_colon.eq_ignore_ascii_case("http")
                && !before_colon.eq_ignore_ascii_case("https")
            {
                return None;
            }
            trimmed.to_owned()
        } else if before_colon.chars().all(|c| c.is_ascii_alphabetic())
            && !before_colon.contains('.')
            && !after_colon
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        {
            // Explicit non-HTTP scheme like `javascript:alert(1)` or `mailto:a@b`.
            return None;
        } else {
            format!("https://{trimmed}")
        }
    } else {
        // Scheme-less input: require a plausible web host with a dot and valid TLD.
        let host_part = trimmed.split('/').next().unwrap_or("");
        let has_path = trimmed.contains('/');
        let has_www = host_part.to_ascii_lowercase().starts_with("www.");
        let labels: Vec<&str> = host_part.split('.').collect();
        if labels.len() < 2 || labels.iter().any(|l| l.is_empty()) {
            return None;
        }
        let tld = labels.last()?.to_ascii_lowercase();
        let tld_alpha =
            tld.len() >= 2 && tld.len() <= 12 && tld.chars().all(|c| c.is_ascii_alphabetic());
        if !tld_alpha {
            return None;
        }
        if !has_www && !has_path && !COMMON_BARE_TLDS.contains(&tld.as_str()) {
            return None;
        }
        format!("https://{trimmed}")
    };

    let parsed = validate_public_http_url(&normalized_input).ok()?;
    let host = parsed.host_str()?;
    if !host.contains('.') || host.starts_with('.') || host.ends_with('.') {
        return None;
    }
    let domain = normalize_domain(parsed.as_str());
    if domain.is_empty() || !domain.contains('.') {
        return None;
    }

    // Preserve exact user URL string (trimmed of `<>`, with `https://` added only when omitted)
    // rather than adding a synthetic trailing `/` on bare domain URLs.
    let final_url = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        normalized_input
    };
    let doi = extract_doi_from_url(&final_url);
    let fallback_title = derive_fallback_title_from_url(&parsed, &domain, doi.as_deref());

    Some(ManualCitationLink {
        url: final_url,
        domain,
        doi,
        fallback_title,
    })
}

fn derive_fallback_title_from_url(parsed: &url::Url, domain: &str, doi: Option<&str>) -> String {
    let slug = parsed
        .path_segments()
        .and_then(|segs| {
            segs.filter(|s| !s.is_empty())
                .rfind(|s| s.chars().any(|c| c.is_ascii_alphabetic()))
        })
        .map(percent_decode);

    if let Some(raw_seg) = slug {
        let stem = raw_seg
            .trim_end_matches(".html")
            .trim_end_matches(".htm")
            .trim_end_matches(".pdf")
            .trim_end_matches(".php");
        let words: Vec<&str> = stem
            .split(['-', '_', '+'])
            .filter(|w| !w.is_empty())
            .collect();
        let has_readable_word = words
            .iter()
            .any(|w| w.len() >= 3 && w.chars().all(|c| c.is_ascii_alphabetic()));
        if words.len() >= 2 && has_readable_word {
            let joined = words.join(" ");
            let mut chars = joined.chars();
            if let Some(first) = chars.next() {
                return format!("{}{}", first.to_ascii_uppercase(), chars.as_str());
            }
        }
    }

    if let Some(d) = doi {
        return format!("DOI {d}");
    }
    domain.to_owned()
}

/// Extracts a normalized DOI (`10.xxxx/...`) from a DOI string, `doi.org` link, publisher URL
/// (such as `dl.acm.org/doi/...`, `link.springer.com/article/...`, Wiley, IEEE, Taylor & Francis),
/// or `arxiv.org` paper URL (`10.48550/arXiv.<id>`).
pub fn extract_doi_from_url(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Bare DOI or `doi:` URN.
    let stripped_prefix = trimmed
        .strip_prefix("doi:")
        .or_else(|| trimmed.strip_prefix("DOI:"))
        .unwrap_or(trimmed)
        .trim();
    if stripped_prefix.starts_with("10.") && !stripped_prefix.contains("://") {
        return sanitize_doi(stripped_prefix);
    }

    // 2. Parse as URL when scheme is present.
    let parsed = url::Url::parse(trimmed).ok()?;
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    let decoded_path = percent_decode(parsed.path());

    // 2a. Explicit `doi=` query parameter.
    for (k, v) in parsed.query_pairs() {
        if k.eq_ignore_ascii_case("doi")
            && let Some(doi) = sanitize_doi(&v)
        {
            return Some(doi);
        }
    }

    // 2b. arXiv URLs (`arxiv.org/abs/2301.12345v2` -> `10.48550/arXiv.2301.12345`).
    if host == "arxiv.org" || host.ends_with(".arxiv.org") {
        for prefix in ["/abs/", "/pdf/", "/html/"] {
            if let Some(rest) = decoded_path.strip_prefix(prefix) {
                let id_raw = rest.trim_end_matches(".pdf").trim_matches('/');
                let id = strip_arxiv_version(id_raw);
                if looks_like_arxiv_id(id) {
                    return Some(format!("10.48550/arXiv.{id}"));
                }
            }
        }
    }

    // 2c. Direct `doi.org` / `dx.doi.org` resolver.
    if host == "doi.org" || host == "dx.doi.org" || host == "www.doi.org" {
        let candidate = decoded_path.trim_start_matches('/');
        if let Some(doi) = sanitize_doi(candidate) {
            return Some(doi);
        }
    }

    // 2d. Common publisher path patterns containing `/10.<registrant>/<suffix>`.
    // Covers `dl.acm.org/doi/10.1145/...`, `dl.acm.org/doi/abs/10.1145/...`,
    // `dl.acm.org/doi/pdf/10.1145/...`, `link.springer.com/article/10.1007/...`,
    // `onlinelibrary.wiley.com/doi/full/10.1002/...`, `tandfonline.com/doi/full/10.1080/...`,
    // `journals.sagepub.com/doi/10.1177/...`, `pubs.acs.org/doi/10.1021/...`, etc.
    if let Some(pos) = find_doi_in_path(&decoded_path) {
        let slice = &decoded_path[pos..];
        if let Some(doi) = sanitize_doi(slice) {
            return Some(doi);
        }
    }

    None
}

fn find_doi_in_path(path: &str) -> Option<usize> {
    let bytes = path.as_bytes();
    let mut i = 0usize;
    while i + 8 < bytes.len() {
        if bytes[i] == b'1'
            && bytes[i + 1] == b'0'
            && bytes[i + 2] == b'.'
            && (i == 0 || bytes[i - 1] == b'/' || bytes[i - 1] == b':')
        {
            let mut j = i + 3;
            let mut digits = 0usize;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                digits += 1;
                j += 1;
            }
            // Allow registrant sub-suffixes like `10.1002.1/...`
            if digits >= 4 && j < bytes.len() && (bytes[j] == b'/' || bytes[j] == b'.') {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn sanitize_doi(raw: &str) -> Option<String> {
    let decoded = percent_decode(raw.trim());
    let mut s = decoded
        .trim()
        .trim_start_matches("https://doi.org/")
        .trim_start_matches("http://doi.org/")
        .trim_start_matches("https://dx.doi.org/")
        .trim_start_matches("http://dx.doi.org/")
        .trim_start_matches("doi:")
        .trim_start_matches("DOI:")
        .trim();

    if let Some((before_q, _)) = s.split_once('?') {
        s = before_q;
    }
    if let Some((before_h, _)) = s.split_once('#') {
        s = before_h;
    }

    // Strip common trailing publisher rendition segments such as `/full`, `/pdf`, `/abstract`.
    for tail in [
        "/full",
        "/fulltext",
        "/fullHtml",
        "/pdf",
        "/epdf",
        "/abstract",
        "/meta",
        "/references",
        ".pdf",
    ] {
        if s.len() > tail.len() && s[s.len() - tail.len()..].eq_ignore_ascii_case(tail) {
            s = &s[..s.len() - tail.len()];
        }
    }

    s = s.trim_end_matches(['.', ',', ';', '/']);
    let (prefix, suffix) = s.split_once('/')?;
    if !prefix.starts_with("10.") || suffix.trim().is_empty() {
        return None;
    }
    let reg = &prefix[3..];
    let reg_digits = reg.bytes().take_while(u8::is_ascii_digit).count();
    if reg_digits < 4 {
        return None;
    }
    Some(s.to_owned())
}

fn strip_arxiv_version(id: &str) -> &str {
    if let Some(pos) = id.rfind('v') {
        let after = &id[pos + 1..];
        if !after.is_empty() && after.bytes().all(|b| b.is_ascii_digit()) {
            return &id[..pos];
        }
    }
    id
}

fn looks_like_arxiv_id(id: &str) -> bool {
    // Modern arXiv IDs look like `2301.12345` or `1706.03762`.
    let Some((left, right)) = id.split_once('.') else {
        return false;
    };
    left.len() == 4
        && left.bytes().all(|b| b.is_ascii_digit())
        && (4..=5).contains(&right.len())
        && right.bytes().all(|b| b.is_ascii_digit())
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_owned())
}

fn percent_encode_doi(doi: &str) -> String {
    let mut out = String::with_capacity(doi.len() + 8);
    for b in doi.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Parses a Crossref REST API `/works/<doi>` JSON response into a scholarly `MetadataUpdate`.
pub fn parse_crossref_json(json: &str) -> Result<MetadataUpdate, CiteError> {
    let root: Value = serde_json::from_str(json)
        .map_err(|e| CiteError::Format(format!("invalid Crossref JSON: {e}")))?;
    let work = root.get("message").unwrap_or(&root);
    parse_work_object(work)
}

/// Parses a CSL-JSON work object (from DOI Content Negotiation `application/vnd.citationstyles.csl+json`)
/// into a scholarly `MetadataUpdate`.
pub fn parse_csl_json(json: &str) -> Result<MetadataUpdate, CiteError> {
    let root: Value = serde_json::from_str(json)
        .map_err(|e| CiteError::Format(format!("invalid CSL-JSON: {e}")))?;
    parse_work_object(&root)
}

fn parse_work_object(work: &Value) -> Result<MetadataUpdate, CiteError> {
    let title = first_string_or_array(work.get("title")).map(|s| strip_inline_markup(&s));
    let container_title = first_string_or_array(work.get("container-title"))
        .or_else(|| first_string_or_array(work.get("event").and_then(|e| e.get("name"))))
        .map(|s| strip_inline_markup(&s));
    let publisher = first_string_or_array(work.get("publisher")).map(|s| strip_inline_markup(&s));
    let volume = scalar_string(work.get("volume"));
    let issue = scalar_string(work.get("issue"));
    let pages = scalar_string(work.get("page"));
    let doi = first_string_or_array(work.get("DOI"))
        .or_else(|| first_string_or_array(work.get("doi")))
        .and_then(|d| sanitize_doi(&d));
    let entry_type =
        first_string_or_array(work.get("type")).map(|t| CitationKind::from_type_str(&t));

    let authors = extract_work_authors(work.get("author"))
        .or_else(|| extract_work_authors(work.get("editor")));

    let date = extract_date_parts(work.get("published-print"))
        .or_else(|| extract_date_parts(work.get("published-online")))
        .or_else(|| extract_date_parts(work.get("published")))
        .or_else(|| extract_date_parts(work.get("issued")))
        .or_else(|| extract_date_parts(work.get("created")));

    Ok(MetadataUpdate {
        title,
        authors,
        date,
        publisher,
        doi,
        entry_type,
        container_title,
        volume,
        issue,
        pages,
        accessed_at: None,
        enriched: Some(true),
    })
}

fn first_string_or_array(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
    }
    None
}

fn scalar_string(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(s) = v.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_owned());
    }
    if let Some(n) = v.as_i64() {
        return Some(n.to_string());
    }
    None
}

const MAX_EXTRACTED_AUTHORS: usize = 256;

fn extract_work_authors(val: Option<&Value>) -> Option<Vec<String>> {
    let arr = val?.as_array()?;
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in arr {
        if out.len() >= MAX_EXTRACTED_AUTHORS {
            break;
        }
        let family = item
            .get("family")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let given = item
            .get("given")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let literal = item
            .get("literal")
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let formatted = match (family, given, literal) {
            (Some(f), Some(g), _) => Some(format!("{f}, {g}")),
            (Some(f), None, _) => Some(f.to_owned()),
            (None, _, Some(l)) => Some(l.to_owned()),
            _ => None,
        };
        if let Some(name) = formatted
            && seen.insert(name.clone())
        {
            out.push(name);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn extract_date_parts(val: Option<&Value>) -> Option<String> {
    let v = val?;
    let parts = v.get("date-parts")?.as_array()?.first()?.as_array()?;
    let year = parts.first()?.as_i64()?;
    if !(1000..=2999).contains(&year) {
        return None;
    }
    let month = parts
        .get(1)
        .and_then(Value::as_i64)
        .filter(|m| (1..=12).contains(m));
    let day = parts
        .get(2)
        .and_then(Value::as_i64)
        .filter(|d| (1..=31).contains(d));
    Some(match (month, day) {
        (Some(m), Some(d)) => format!("{year:04}-{m:02}-{d:02}"),
        (Some(m), None) => format!("{year:04}-{m:02}"),
        _ => format!("{year:04}"),
    })
}

fn strip_inline_markup(s: &str) -> String {
    const MAX_TAG_BYTES: usize = 64;
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(end) = match_inline_html_tag(s, i, MAX_TAG_BYTES)
        {
            i = end;
            continue;
        }
        let ch = s[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    decode_html_entities(&out)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn match_inline_html_tag(s: &str, start: usize, max_len: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let next = *bytes.get(start + 1)?;
    if !(next == b'/' || next.is_ascii_alphabetic()) {
        return None;
    }
    let limit = (start + max_len).min(bytes.len());
    let mut j = start + 2;
    while j < limit {
        if bytes[j] == b'<' {
            return None;
        }
        if bytes[j] == b'>' {
            return Some(j + 1);
        }
        j += 1;
    }
    None
}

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
        let mut seen = std::collections::HashSet::new();
        for &k in keys {
            for (_, val) in metas
                .iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case(k))
            {
                if out.len() >= MAX_EXTRACTED_AUTHORS {
                    break;
                }
                let clean = decode_html_entities(val.trim());
                if !clean.is_empty() && seen.insert(clean.clone()) {
                    out.push(clean);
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

    let journal_title = first_of(&["citation_journal_title", "prism.publicationname"]);
    let conference_title = first_of(&["citation_conference_title"]);
    let book_title = first_of(&["citation_inbook_title", "citation_book_title"]);
    let container_title = journal_title
        .clone()
        .or_else(|| conference_title.clone())
        .or_else(|| book_title.clone());

    let publisher = first_of(&[
        "citation_publisher",
        "dc.publisher",
        "og:site_name",
        "publisher",
    ])
    .or_else(|| container_title.clone());

    let volume = first_of(&["citation_volume", "prism.volume"]);
    let issue = first_of(&["citation_issue", "prism.number"]);
    let first_page = first_of(&["citation_firstpage", "prism.startingpage"]);
    let last_page = first_of(&["citation_lastpage", "prism.endingpage"]);
    let pages = match (first_page, last_page) {
        (Some(f), Some(l)) if f != l => Some(format!("{f}-{l}")),
        (Some(f), _) => Some(f),
        _ => None,
    };

    let doi = first_of(&["citation_doi", "dc.identifier.doi", "prism.doi"])
        .and_then(|d| sanitize_doi(&d));

    let entry_type = if conference_title.is_some() {
        Some(CitationKind::ConferencePaper)
    } else if journal_title.is_some() {
        Some(CitationKind::JournalArticle)
    } else if book_title.is_some() {
        Some(CitationKind::BookChapter)
    } else if doi.is_some() {
        Some(CitationKind::JournalArticle)
    } else {
        None
    };

    MetadataUpdate {
        title,
        authors: (!authors.is_empty()).then_some(authors),
        date,
        publisher,
        doi,
        entry_type,
        container_title,
        volume,
        issue,
        pages,
        accessed_at: None,
        enriched: Some(true),
    }
}

/// Queries Crossref REST API for `doi`, falling back to DOI Content Negotiation (`csl+json`)
/// for DataCite/arXiv/Zenodo DOIs.
pub async fn fetch_doi_metadata(
    client: &reqwest::Client,
    doi: &str,
) -> Result<MetadataUpdate, CiteError> {
    let clean_doi =
        sanitize_doi(doi).ok_or_else(|| CiteError::Format(format!("invalid DOI: {doi}")))?;
    let encoded = percent_encode_doi(&clean_doi);

    // 1. Crossref REST API (fast, open, authoritative for ACM/IEEE/Springer/Elsevier/Wiley/etc.).
    let crossref_url = format!("https://api.crossref.org/works/{encoded}");
    if let Ok(resp) = apply_request_timeout(
        client
            .get(&crossref_url)
            .header(
                "User-Agent",
                "Folio/0.1 (Academic Markdown Writer; mailto:folio@local)",
            )
            .header("Accept", "application/json"),
        Duration::from_secs(8),
    )
    .send()
    .await
        && resp.status().is_success()
        && let Ok(bytes) = read_response_bytes_capped(resp, MAX_DOI_JSON_BYTES).await
        && let Ok(body) = String::from_utf8(bytes)
        && let Ok(mut meta) = parse_crossref_json(&body)
    {
        if meta.doi.is_none() {
            meta.doi = Some(clean_doi);
        }
        return Ok(meta);
    }

    // 2. Fallback: DOI Content Negotiation (works across Crossref, DataCite, arXiv, Zenodo).
    let doi_url = format!("https://doi.org/{encoded}");
    let resp = apply_request_timeout(
        client
            .get(&doi_url)
            .header("User-Agent", "Folio/0.1 (Academic Markdown Writer)")
            .header("Accept", "application/vnd.citationstyles.csl+json"),
        Duration::from_secs(8),
    )
    .send()
    .await
    .map_err(|e| CiteError::Http(e.to_string()))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(CiteError::Http(format!(
            "DOI lookup HTTP {status} for {clean_doi}"
        )));
    }

    let bytes = read_response_bytes_capped(resp, MAX_DOI_JSON_BYTES).await?;
    let body = String::from_utf8(bytes).map_err(|e| CiteError::Http(e.to_string()))?;
    let mut meta = parse_csl_json(&body)?;
    if meta.doi.is_none() {
        meta.doi = Some(clean_doi);
    }
    Ok(meta)
}

/// Fetches scholarly or web metadata for a citation using an explicit DOI (when provided),
/// a DOI extracted from `url` (such as `doi.org`, `dl.acm.org`, `link.springer.com`, `arxiv.org`),
/// or HTML `<head>` parsing (automatically chaining DOI lookup if HTML reveals `citation_doi`).
pub async fn fetch_citation_metadata(
    client: &reqwest::Client,
    url: &str,
    existing_doi: Option<&str>,
) -> Result<MetadataUpdate, CiteError> {
    // 1. Direct DOI resolution first (avoids Cloudflare 403s on dl.acm.org / Wiley / Elsevier).
    let direct_doi = existing_doi
        .and_then(sanitize_doi)
        .or_else(|| extract_doi_from_url(url));
    if let Some(ref doi) = direct_doi
        && let Ok(meta) = fetch_doi_metadata(client, doi).await
    {
        return Ok(meta);
    }

    // 2. Enforce public-IP SSRF validation and bounded HTML `<head>` streaming (max 128 KiB).
    let validated_url = validate_public_http_url(url)?;
    resolve_and_verify_public_host(&validated_url).await?;

    let resp = apply_request_timeout(
        client
            .get(validated_url.as_str())
            .header("User-Agent", "Folio/0.1 (Academic Markdown Writer)"),
        Duration::from_secs(6),
    )
    .send()
    .await
    .map_err(|e| CiteError::Http(e.to_string()))?;

    let status = resp.status();
    if !status.is_success() {
        return Err(CiteError::Http(format!("HTTP {status} for {url}")));
    }

    let body = read_response_html_head_capped(resp, MAX_HTML_HEAD_BYTES).await?;
    let html_meta = parse_html_metadata(url, &body);

    // 3. If the HTML page advertised a `citation_doi`, upgrade via Crossref/DOI lookup.
    if let Some(ref discovered_doi) = html_meta.doi
        && let Ok(doi_meta) = fetch_doi_metadata(client, discovered_doi).await
    {
        return Ok(merge_metadata(html_meta, doi_meta));
    }

    Ok(html_meta)
}

/// Fetches a bookmark URL asynchronously and parses its metadata, falling back cleanly when
/// offline or unreachable.
pub async fn fetch_url_metadata(
    client: &reqwest::Client,
    url: &str,
) -> Result<MetadataUpdate, CiteError> {
    fetch_citation_metadata(client, url, None).await
}

fn merge_metadata(base: MetadataUpdate, preferred: MetadataUpdate) -> MetadataUpdate {
    MetadataUpdate {
        title: preferred.title.or(base.title),
        authors: preferred.authors.or(base.authors),
        date: preferred.date.or(base.date),
        publisher: preferred.publisher.or(base.publisher),
        doi: preferred.doi.or(base.doi),
        entry_type: preferred.entry_type.or(base.entry_type),
        container_title: preferred.container_title.or(base.container_title),
        volume: preferred.volume.or(base.volume),
        issue: preferred.issue.or(base.issue),
        pages: preferred.pages.or(base.pages),
        accessed_at: preferred.accessed_at.or(base.accessed_at),
        enriched: Some(true),
    }
}

fn strip_html_comments_scripts_and_styles(html: &str) -> String {
    let bytes = html.as_bytes();
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if lower[i..].starts_with("<!--") {
            i = lower[i + 4..]
                .find("-->")
                .map_or(bytes.len(), |rel| i + 4 + rel + 3);
            continue;
        }
        if let Some(skip_end) = try_skip_raw_html_block(&lower, i, "script")
            .or_else(|| try_skip_raw_html_block(&lower, i, "style"))
        {
            i = skip_end;
            continue;
        }
        let ch = html[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn try_skip_raw_html_block(lower: &str, start: usize, tag: &str) -> Option<usize> {
    let rest = &lower[start..];
    if !rest.starts_with('<') || !rest[1..].starts_with(tag) {
        return None;
    }
    let after = rest.as_bytes().get(1 + tag.len()).copied();
    if !matches!(after, Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r')) {
        return None;
    }
    let close = format!("</{tag}");
    let open_end = start + rest.find('>')? + 1;
    let close_start = open_end + lower[open_end..].find(&close)?;
    let close_end = close_start + lower[close_start..].find('>')? + 1;
    Some(close_end)
}

fn find_html_tag_end(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn extract_meta_tags(html: &str) -> Vec<(String, String)> {
    let cleaned = strip_html_comments_scripts_and_styles(html);
    let lower = cleaned.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut pos = 0usize;

    while let Some(rel) = lower[pos..].find("<meta") {
        let start = pos + rel;
        let boundary = cleaned.as_bytes().get(start + 5).copied();
        if !matches!(boundary, Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>')) {
            pos = start + 5;
            continue;
        }
        let Some(end) = find_html_tag_end(&cleaned, start + 5) else {
            break;
        };
        let tag = &cleaned[start..=end];
        let name = extract_attr(tag, "name").or_else(|| extract_attr(tag, "property"));
        let content = extract_attr(tag, "content");
        if let (Some(n), Some(c)) = (name, content) {
            out.push((n, c));
        }
        pos = end + 1;
    }
    out
}

fn extract_attr(tag: &str, attr: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let lower = tag.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel) = lower[search_from..].find(attr) {
        let idx = search_from + rel;
        let prev_ok = idx == 0 || bytes[idx - 1].is_ascii_whitespace();
        let after_name = idx + attr.len();
        if !prev_ok {
            search_from = after_name;
            continue;
        }
        let mut cursor = after_name;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if bytes.get(cursor) != Some(&b'=') {
            search_from = after_name;
            continue;
        }
        cursor += 1;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        let rest = &tag[cursor..];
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
    let cleaned = strip_html_comments_scripts_and_styles(html);
    let lower = cleaned.to_ascii_lowercase();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<title") {
        let start = pos + rel;
        let boundary = cleaned.as_bytes().get(start + 6).copied();
        if !matches!(boundary, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r')) {
            pos = start + 6;
            continue;
        }
        let open_end = find_html_tag_end(&cleaned, start + 6)? + 1;
        let close = open_end + lower[open_end..].find("</title>")?;
        let title = decode_html_entities(cleaned[open_end..close].trim());
        return (!title.is_empty()).then_some(title);
    }
    None
}

fn normalize_iso_date(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((date_part, _)) = trimmed.split_once('T') {
        return date_part.replace('/', "-");
    }
    trimmed.replace('/', "-")
}

fn decode_named_or_numeric_entity(entity: &str) -> Option<char> {
    if let Some(num) = entity.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return (code != 0).then(|| char::from_u32(code)).flatten();
    }
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some('\u{00A0}'),
        "mdash" => Some('\u{2014}'),
        "ndash" => Some('\u{2013}'),
        "lsquo" => Some('\u{2018}'),
        "rsquo" => Some('\u{2019}'),
        "ldquo" => Some('\u{201C}'),
        "rdquo" => Some('\u{201D}'),
        "hellip" => Some('\u{2026}'),
        "copy" => Some('\u{00A9}'),
        "reg" => Some('\u{00AE}'),
        "trade" => Some('\u{2122}'),
        _ => None,
    }
}

fn decode_html_entities(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(semi_rel) = input[i + 1..(i + 14).min(bytes.len())].find(';')
            && let Some(decoded) = decode_named_or_numeric_entity(&input[i + 1..i + 1 + semi_rel])
        {
            out.push(decoded);
            i += semi_rel + 2;
            continue;
        }
        let ch = input[i..].chars().next().expect("valid utf8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
