//! URL noise filtering, domain normalization, and frecency scoring for the permanent
//! browser history and bookmark archive.

use crate::net_guard::{is_blocked_local_hostname, is_public_ip};
use std::net::IpAddr;
use url::{Host, Url};

/// Firefox `moz_historyvisits` transition types that represent real navigated content
/// rather than hidden redirects, embeds, or file downloads.
const TRANSITION_EMBED: u8 = 4;
const TRANSITION_REDIRECT_PERM: u8 = 5;
const TRANSITION_REDIRECT_TEMP: u8 = 6;
const TRANSITION_DOWNLOAD: u8 = 7;
const TRANSITION_FRAMED_LINK: u8 = 8;

/// Extracts a normalized lowercase domain (without leading `www.`) from a URL or bare host.
/// Rejects scheme-less inputs carrying credentials (`@`), query (`?`), fragment (`#`), whitespace,
/// or non-hostname punctuation so crafted strings cannot inject URL syntax into favicon requests.
pub fn normalize_domain(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = Url::parse(trimmed)
        && matches!(parsed.scheme(), "http" | "https")
        && let Some(host) = parsed.host_str()
    {
        return host
            .trim_end_matches('.')
            .to_ascii_lowercase()
            .trim_start_matches("www.")
            .to_owned();
    }
    if trimmed.contains("://")
        || trimmed.chars().any(char::is_whitespace)
        || trimmed.contains('@')
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.contains('\\')
    {
        return String::new();
    }
    let host_port = trimmed.split('/').next().unwrap_or("");
    let host = host_port.split(':').next().unwrap_or("");
    let cleaned = host
        .trim_end_matches('.')
        .to_ascii_lowercase()
        .trim_start_matches("www.")
        .to_owned();
    if cleaned.is_empty()
        || !cleaned
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return String::new();
    }
    cleaned
}

/// Returns `true` when `url_domain` matches `ignored_domain` exactly or as a subdomain.
pub fn domain_matches(url_domain: &str, ignored_domain: &str) -> bool {
    let d = normalize_domain(url_domain);
    let ig = normalize_domain(ignored_domain);
    if d.is_empty() || ig.is_empty() {
        return false;
    }
    d == ig || d.ends_with(&format!(".{ig}"))
}

/// Returns `true` if `url` is a search-engine query results page rather than a citable source.
pub fn is_search_engine_url(url: &Url) -> bool {
    let Some(host_raw) = url.host_str() else {
        return false;
    };
    let host = host_raw.to_ascii_lowercase();
    let host = host.trim_start_matches("www.");
    let path = url.path().to_ascii_lowercase();
    let has_query = url.query().is_some_and(|q| !q.is_empty());

    // Google search (any ccTLD: google.com, google.co.uk, google.ca, etc.), excluding Scholar/Docs/etc.
    if (host == "google.com" || host.starts_with("google."))
        && (path == "/search" || path == "/url" || path == "/imgres")
    {
        return true;
    }
    if host == "bing.com" && (path == "/search" || path.starts_with("/images/search")) {
        return true;
    }
    if host == "duckduckgo.com" && has_query && (path == "/" || path.is_empty()) {
        return true;
    }
    if host == "search.brave.com" && path.starts_with("/search") {
        return true;
    }
    if host == "kagi.com" && path.starts_with("/search") {
        return true;
    }
    if host == "ecosia.org" && path.starts_with("/search") {
        return true;
    }
    if host == "search.yahoo.com" && path.starts_with("/search") {
        return true;
    }
    if host.starts_with("yandex.") && path.starts_with("/search") {
        return true;
    }
    if host == "startpage.com" && path.starts_with("/sp/search") {
        return true;
    }
    if host == "baidu.com" && path == "/s" {
        return true;
    }
    false
}

/// Returns `true` for local dev endpoints, private/non-public IPs, OAuth bounce pages, and
/// sign-in redirect stubs.
pub fn is_noise_auth_or_local_url(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(v4)) => {
            if !is_public_ip(IpAddr::V4(v4)) {
                return true;
            }
        }
        Some(Host::Ipv6(v6)) => {
            if !is_public_ip(IpAddr::V6(v6)) {
                return true;
            }
        }
        Some(Host::Domain(dom)) => {
            let host = dom.to_ascii_lowercase();
            if is_blocked_local_hostname(&host) {
                return true;
            }
            if let Ok(ip) = host.parse::<IpAddr>()
                && !is_public_ip(ip)
            {
                return true;
            }
        }
        None => return true,
    }
    let Some(host_raw) = url.host_str() else {
        return true;
    };
    let host = host_raw.to_ascii_lowercase();
    let path = url.path().to_ascii_lowercase();
    if host == "accounts.firefox.com" && path.contains("/oauth") {
        return true;
    }
    if host == "accounts.google.com" || host == "login.microsoftonline.com" {
        return true;
    }
    if path.contains("/oauth/callback")
        || path.contains("/oauth2/callback")
        || path.contains("/auth/callback")
        || path == "/sso/login"
    {
        return true;
    }
    false
}

/// Returns `true` if `title` is missing or is merely a bare URL/host stub.
pub fn is_untitled_stub(title: &str, url: &Url) -> bool {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "untitled"
        || lower == "new tab"
        || lower == "loading..."
        || lower == "redirecting..."
        || lower == "just a moment..."
        || lower == "404 not found"
        || lower == "403 forbidden"
    {
        return true;
    }
    // Drop titles that are literally the raw URL or just the bare hostname.
    if trimmed == url.as_str() {
        return true;
    }
    if let Some(host) = url.host_str() {
        let host_l = host.to_ascii_lowercase();
        let bare_l = host_l.trim_start_matches("www.");
        if lower == host_l || lower == bare_l || lower == format!("https://{host_l}/") {
            return true;
        }
    }
    false
}

/// Returns `true` if every visit in `visit_types` is a hidden redirect, embed, or download.
pub fn is_only_redirect_visits(visit_types: &[u8]) -> bool {
    if visit_types.is_empty() {
        return false;
    }
    visit_types.iter().all(|&t| {
        matches!(
            t,
            TRANSITION_EMBED
                | TRANSITION_REDIRECT_PERM
                | TRANSITION_REDIRECT_TEMP
                | TRANSITION_DOWNLOAD
                | TRANSITION_FRAMED_LINK
        )
    })
}

/// Decides whether a browser history entry should be indexed into Folio's permanent archive.
///
/// Drops hidden redirects, untitled stubs, search-engine query pages, and local/OAuth noise.
pub fn should_index_history_entry(
    url_str: &str,
    title: &str,
    hidden: bool,
    visit_types: &[u8],
) -> bool {
    if hidden || is_only_redirect_visits(visit_types) {
        return false;
    }
    let Ok(url) = Url::parse(url_str.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    if is_noise_auth_or_local_url(&url) || is_search_engine_url(&url) {
        return false;
    }
    if is_untitled_stub(title, &url) {
        return false;
    }
    true
}

/// Computes a Mozilla-inspired frecency score from visit count, recency, and bookmark status.
pub fn compute_frecency(
    visit_count: u32,
    last_visit_secs: i64,
    now_secs: i64,
    is_bookmark: bool,
) -> i64 {
    let age_days = (now_secs - last_visit_secs).max(0) / 86_400;
    let recency_weight = if last_visit_secs <= 0 {
        20
    } else if age_days <= 4 {
        100
    } else if age_days <= 14 {
        70
    } else if age_days <= 31 {
        50
    } else if age_days <= 90 {
        30
    } else {
        15
    };
    let visit_base = i64::from(visit_count.clamp(1, 500));
    let bookmark_bonus = if is_bookmark { 200 } else { 0 };
    visit_base * recency_weight + bookmark_bonus
}
