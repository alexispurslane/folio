//! Shared outbound HTTP SSRF guard, DNS IP validator, redirect policy, and bounded response reader.

use crate::model::CiteError;
#[cfg(not(target_arch = "wasm32"))]
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
#[cfg(not(target_arch = "wasm32"))]
use reqwest::redirect::Policy;
#[cfg(not(target_arch = "wasm32"))]
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[cfg(not(target_arch = "wasm32"))]
use std::net::SocketAddr;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::time::Duration;
use url::{Host, Url};

/// Maximum number of HTTP redirects followed by SSRF-hardened public HTTP clients.
#[cfg(not(target_arch = "wasm32"))]
const MAX_PUBLIC_REDIRECTS: usize = 5;

/// Returns `true` iff `ip` is a globally routable unicast public IP address (blocking loopback,
/// RFC 1918 private, link-local / cloud metadata, CGNAT, ULA, unspecified, multicast, broadcast,
/// documentation, benchmarking, reserved, IPv4-mapped IPv6, IPv4-compatible IPv6, and NAT64).
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    let is_this_network = a == 0;
    let is_private = a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168);
    let is_cgnat = a == 100 && (b & 0xC0) == 64;
    let is_loopback = a == 127;
    let is_link_local = a == 169 && b == 254;
    let is_ietf_protocol = a == 192 && b == 0 && c == 0;
    let is_doc = (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113);
    let is_benchmark = a == 198 && (b & 0xFE) == 18;
    let is_multicast_or_reserved = a >= 224;

    !(is_this_network
        || is_private
        || is_cgnat
        || is_loopback
        || is_link_local
        || is_ietf_protocol
        || is_doc
        || is_benchmark
        || is_multicast_or_reserved)
}

fn is_public_ipv6(v6: Ipv6Addr) -> bool {
    if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
        return false;
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_public_ipv4(mapped);
    }
    let seg = v6.segments();
    // Deprecated IPv4-compatible IPv6 (`::a.b.c.d`, excluding `::` and `::1` handled above).
    if seg[0] == 0 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0 && seg[4] == 0 && seg[5] == 0 {
        let embedded = Ipv4Addr::from(((seg[6] as u32) << 16) | (seg[7] as u32));
        return is_public_ipv4(embedded);
    }
    // NAT64 well-known prefix (`64:ff9b::/96`).
    if seg[0] == 0x0064
        && seg[1] == 0xff9b
        && seg[2] == 0
        && seg[3] == 0
        && seg[4] == 0
        && seg[5] == 0
    {
        let embedded = Ipv4Addr::from(((seg[6] as u32) << 16) | (seg[7] as u32));
        return is_public_ipv4(embedded);
    }
    let is_ula = (seg[0] & 0xfe00) == 0xfc00;
    let is_link_local = (seg[0] & 0xffc0) == 0xfe80;
    let is_site_local = (seg[0] & 0xffc0) == 0xfec0;
    let is_doc = seg[0] == 0x2001 && seg[1] == 0x0db8;
    let is_discard = seg[0] == 0x0100 && seg[1] == 0 && seg[2] == 0 && seg[3] == 0;

    !(is_ula || is_link_local || is_site_local || is_doc || is_discard)
}

/// Returns `true` if `host` (lowercase, without trailing dot) names a local/internal domain.
pub(crate) fn is_blocked_local_hostname(host_lower: &str) -> bool {
    let trimmed = host_lower.trim_end_matches('.');
    trimmed.is_empty()
        || trimmed == "localhost"
        || trimmed.ends_with(".localhost")
        || trimmed.ends_with(".local")
        || trimmed.ends_with(".internal")
        || trimmed.ends_with(".arpa")
}

/// Validates that `raw` is a public `http://` or `https://` URL with no embedded credentials,
/// no local/internal hostname, and no private/loopback/link-local/metadata IP literal.
pub fn validate_public_http_url(raw: &str) -> Result<Url, CiteError> {
    let parsed = Url::parse(raw.trim())
        .map_err(|e| CiteError::Http(format!("invalid URL '{raw}': {e}")))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(CiteError::Http(format!(
            "blocked non-HTTP(S) scheme '{}' in URL",
            parsed.scheme()
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(CiteError::Http(
            "blocked URL with embedded credentials".to_owned(),
        ));
    }
    match parsed.host() {
        Some(Host::Ipv4(v4)) => {
            if !is_public_ipv4(v4) {
                return Err(CiteError::Http(format!(
                    "blocked non-public IPv4 address {v4}"
                )));
            }
        }
        Some(Host::Ipv6(v6)) => {
            if !is_public_ipv6(v6) {
                return Err(CiteError::Http(format!(
                    "blocked non-public IPv6 address {v6}"
                )));
            }
        }
        Some(Host::Domain(dom)) => {
            let lower = dom.to_ascii_lowercase();
            if is_blocked_local_hostname(&lower) {
                return Err(CiteError::Http(format!("blocked local hostname '{dom}'")));
            }
            if let Ok(ip) = lower.parse::<IpAddr>()
                && !is_public_ip(ip)
            {
                return Err(CiteError::Http(format!("blocked non-public IP {ip}")));
            }
        }
        None => {
            return Err(CiteError::Http("URL is missing a host".to_owned()));
        }
    }
    Ok(parsed)
}

/// Pre-resolves `url`'s host via DNS and rejects the request if any resolved IP is non-public.
/// On `wasm32`, browser `fetch` controls DNS resolution; this validates the URL host policy.
pub(crate) async fn resolve_and_verify_public_host(url: &Url) -> Result<(), CiteError> {
    match url.host() {
        Some(Host::Ipv4(v4)) => {
            if is_public_ipv4(v4) {
                Ok(())
            } else {
                Err(CiteError::Http(format!(
                    "blocked non-public IPv4 address {v4}"
                )))
            }
        }
        Some(Host::Ipv6(v6)) => {
            if is_public_ipv6(v6) {
                Ok(())
            } else {
                Err(CiteError::Http(format!(
                    "blocked non-public IPv6 address {v6}"
                )))
            }
        }
        Some(Host::Domain(dom)) => {
            let lower = dom.to_ascii_lowercase();
            if is_blocked_local_hostname(&lower) {
                return Err(CiteError::Http(format!("blocked local hostname '{dom}'")));
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let port = url.port_or_known_default().unwrap_or(443);
                let addrs = tokio::net::lookup_host((dom, port)).await.map_err(|e| {
                    CiteError::Http(format!("DNS resolution failed for {dom}: {e}"))
                })?;
                let mut saw_any = false;
                for addr in addrs {
                    saw_any = true;
                    if !is_public_ip(addr.ip()) {
                        return Err(CiteError::Http(format!(
                            "blocked non-public resolved IP {} for {dom}",
                            addr.ip()
                        )));
                    }
                }
                if !saw_any {
                    return Err(CiteError::Http(format!(
                        "DNS resolution returned no addresses for {dom}"
                    )));
                }
            }
            Ok(())
        }
        None => Err(CiteError::Http("URL is missing a host".to_owned())),
    }
}

/// Custom `reqwest` DNS resolver that refuses to connect to any non-public IP address,
/// preventing DNS rebinding and redirect-based SSRF at the socket connection boundary.
#[cfg(not(target_arch = "wasm32"))]
struct PublicIpDnsResolver;

#[cfg(not(target_arch = "wasm32"))]
impl Resolve for PublicIpDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let lower = host.to_ascii_lowercase();
            if is_blocked_local_hostname(&lower) {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("blocked local hostname '{host}'"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?
                .collect();
            if addrs.is_empty() || addrs.iter().any(|a| !is_public_ip(a.ip())) {
                return Err(Box::new(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("blocked non-public IP resolution for '{host}'"),
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

/// Redirect policy validating every redirect target with [`validate_public_http_url`] and
/// capping redirect chains to 5 hops.
#[cfg(not(target_arch = "wasm32"))]
pub fn public_redirect_policy() -> Policy {
    Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_PUBLIC_REDIRECTS {
            return attempt.error("too many redirects");
        }
        if let Err(err) = validate_public_http_url(attempt.url().as_str()) {
            return attempt.error(err);
        }
        attempt.follow()
    })
}

/// Returns Mozilla's compiled-in root CA certificates for `reqwest`'s `rustls-webpki` verifier.
#[cfg(not(target_arch = "wasm32"))]
#[must_use]
pub fn webpki_root_certificates() -> Vec<reqwest::Certificate> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter_map(|der| reqwest::Certificate::from_der(der.as_ref()).ok())
        .collect()
}

/// Configures platform TLS root certificates on a `reqwest::ClientBuilder`.
///
/// On Android, switches `reqwest` to `rustls-webpki` with Mozilla's compiled-in root CAs
/// because Folio's native Android build does not initialize `rustls_platform_verifier::android`
/// or bundle its Kotlin AAR. On other native targets, returns `builder` unchanged.
#[cfg(not(target_arch = "wasm32"))]
pub fn apply_platform_tls_roots(builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    #[cfg(target_os = "android")]
    {
        builder.tls_certs_only(webpki_root_certificates())
    }
    #[cfg(not(target_os = "android"))]
    {
        builder
    }
}

/// Builds an SSRF-hardened `reqwest::Client` that validates every redirect hop and blocks any
/// DNS resolution to loopback, private, link-local, metadata, or non-public IP ranges on native,
/// or wraps browser `fetch` on `wasm32`.
pub fn build_public_http_client(timeout: Duration) -> reqwest::Client {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(public_redirect_policy())
            .dns_resolver(Arc::new(PublicIpDnsResolver));
        apply_platform_tls_roots(builder)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = timeout;
        reqwest::Client::new()
    }
}

pub(crate) fn apply_request_timeout(
    builder: reqwest::RequestBuilder,
    timeout: Duration,
) -> reqwest::RequestBuilder {
    #[cfg(not(target_arch = "wasm32"))]
    {
        builder.timeout(timeout)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = timeout;
        builder
    }
}

/// Streams a response body up to `max_bytes`, failing immediately if `Content-Length` or
/// streamed chunk bytes exceed `max_bytes` (preventing chunked/gzip OOM bombs).
pub(crate) async fn read_response_bytes_capped(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, CiteError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(CiteError::Http(format!(
            "response body ({len} bytes) exceeds limit ({max_bytes} bytes)"
        )));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let cap_hint = resp
            .content_length()
            .and_then(|l| usize::try_from(l).ok())
            .unwrap_or(4096)
            .min(max_bytes);
        let mut buf = Vec::with_capacity(cap_hint);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| CiteError::Http(e.to_string()))?
        {
            if buf.len().saturating_add(chunk.len()) > max_bytes {
                return Err(CiteError::Http(format!(
                    "streamed response exceeded limit ({max_bytes} bytes)"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        Ok(buf)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = &mut resp;
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| CiteError::Http(e.to_string()))?;
        if bytes.len() > max_bytes {
            return Err(CiteError::Http(format!(
                "response body ({} bytes) exceeds limit ({max_bytes} bytes)",
                bytes.len()
            )));
        }
        Ok(bytes.to_vec())
    }
}

/// Validates that `resp`'s `Content-Type` (when present) is HTML/XHTML and streams at most
/// `max_bytes`, stopping early once `</head>` is observed.
pub(crate) async fn read_response_html_head_capped(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, CiteError> {
    if let Some(ct_val) = resp.headers().get(reqwest::header::CONTENT_TYPE)
        && let Ok(ct_str) = ct_val.to_str()
    {
        let mime = ct_str
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !mime.is_empty() && mime != "text/html" && mime != "application/xhtml+xml" {
            return Err(CiteError::Http(format!(
                "unsupported Content-Type '{mime}' for HTML metadata"
            )));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut buf = Vec::with_capacity(max_bytes.min(16_384));
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| CiteError::Http(e.to_string()))?
        {
            let remaining = max_bytes.saturating_sub(buf.len());
            if remaining == 0 {
                break;
            }
            let take = chunk.len().min(remaining);
            buf.extend_from_slice(&chunk[..take]);
            if contains_ascii_ci(&buf, b"</head>") || buf.len() >= max_bytes {
                break;
            }
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = &mut resp;
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| CiteError::Http(e.to_string()))?;
        let slice = &bytes[..bytes.len().min(max_bytes)];
        Ok(String::from_utf8_lossy(slice).into_owned())
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return false;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.eq_ignore_ascii_case(needle_lower))
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tls_roots_tests {
    use super::*;

    #[test]
    fn webpki_root_certificates_loads_mozilla_roots_and_builds_reqwest_client() {
        let certs = webpki_root_certificates();
        assert!(
            certs.len() > 50,
            "expected > 50 Mozilla root CAs, got {}",
            certs.len()
        );
        assert!(reqwest::Client::builder().tls_certs_only(certs).build().is_ok());
        assert!(apply_platform_tls_roots(reqwest::Client::builder()).build().is_ok());
    }
}
