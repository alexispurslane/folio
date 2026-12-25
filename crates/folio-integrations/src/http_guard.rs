//! Shared outbound HTTP security guards, endpoint policies, and bounded response readers
//! across ATProto and Firefox Sync integrations.

use crate::IntegrationError;
#[cfg(not(target_arch = "wasm32"))]
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
#[cfg(not(target_arch = "wasm32"))]
use reqwest::redirect::Policy;
#[cfg(not(target_arch = "wasm32"))]
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use subtle::ConstantTimeEq;
use url::{Host, Url};

/// Standard cap (256 KiB) for metadata, DID documents, OAuth discovery, token responses,
/// FxA profile/token-server responses, and `/storage/crypto/keys`.
pub(crate) const MAX_METADATA_AND_TOKEN_BYTES: usize = 256 * 1024;
/// Cap (4 MiB) for paginated ATProto `com.atproto.repo.listRecords` JSON pages.
pub(crate) const MAX_LIST_RECORDS_BYTES: usize = 4 * 1024 * 1024;
/// Cap (16 MiB) for one Firefox Sync 1.5 storage collection page (`limit=1000` BSOs).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) const MAX_SYNC_STORAGE_PAGE_BYTES: usize = 16 * 1024 * 1024;

/// Outbound endpoint origin policy for integration HTTP requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EndpointPolicy {
    /// Production policy: HTTPS-only, globally routable public hosts/IPs,
    /// no embedded credentials, no fragments, and no query strings.
    #[default]
    PublicHttps,
    /// Explicit test-only policy allowing `http://127.0.0.1:<port>` / `http://[::1]:<port>`
    /// (in addition to public HTTPS) for local mock servers in integration tests.
    LoopbackHttpForTests,
}

/// Constant-time string comparison (length + byte equality via `subtle::ConstantTimeEq`).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn ct_eq_str(a: &str, b: &str) -> bool {
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

/// Returns `true` when `host_lower` (trimmed of trailing dots) names a local or internal domain.
pub(crate) fn is_blocked_local_hostname(host_lower: &str) -> bool {
    let trimmed = host_lower.trim_end_matches('.');
    trimmed.is_empty()
        || trimmed == "localhost"
        || trimmed.ends_with(".localhost")
        || trimmed.ends_with(".local")
        || trimmed.ends_with(".internal")
        || trimmed.ends_with(".arpa")
}

#[cfg(not(target_arch = "wasm32"))]
struct IntegrationPublicDnsResolver;

#[cfg(not(target_arch = "wasm32"))]
async fn resolve_public_addrs(
    host: String,
) -> Result<Addrs, Box<dyn std::error::Error + Send + Sync>> {
    let lower = host.to_ascii_lowercase();
    if is_blocked_local_hostname(&lower) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refused local hostname `{host}`"),
        )
        .into());
    }
    let resolved = tokio::net::lookup_host((host.as_str(), 0)).await?;
    let mut public_addrs = Vec::new();
    for addr in resolved {
        if !folio_cite::is_public_ip(addr.ip()) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("refused non-public IP {} for `{host}`", addr.ip()),
            )
            .into());
        }
        public_addrs.push(addr);
    }
    if public_addrs.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            format!("DNS returned no addresses for `{host}`"),
        )
        .into());
    }
    let iter: Addrs = Box::new(public_addrs.into_iter());
    Ok(iter)
}

#[cfg(not(target_arch = "wasm32"))]
impl Resolve for IntegrationPublicDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(resolve_public_addrs(name.as_str().to_owned()))
    }
}

/// Builds a `reqwest::Client` that disables HTTP redirects (`Policy::none()`) so credentials,
/// passwords, DPoP proofs, `X-KeyID`, and refresh tokens can never be forwarded across redirect
/// hops, and enforces public-IP-only DNS resolution under [`EndpointPolicy::PublicHttps`] on
/// native platforms (or browser `fetch` on `wasm32`).
#[must_use]
pub fn build_no_redirect_http_client(
    timeout: Duration,
    policy: EndpointPolicy,
) -> reqwest::Client {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut builder = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(Policy::none());
        if matches!(policy, EndpointPolicy::PublicHttps) {
            builder = builder.dns_resolver(Arc::new(IntegrationPublicDnsResolver));
        }
        folio_cite::apply_platform_tls_roots(builder)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (timeout, policy);
        reqwest::Client::new()
    }
}

/// Validates an integration endpoint URL against `policy`.
///
/// Enforces:
/// - No embedded credentials, query string, or fragment.
/// - No `..` path traversal segments.
/// - Under [`EndpointPolicy::PublicHttps`]: `https://` only, globally routable public host/IP,
///   no local/internal hostnames, and root-only path when `origin_only` is `true`.
/// - Under [`EndpointPolicy::LoopbackHttpForTests`]: allows `http://127.0.0.1[:port]` or
///   `http://[::1][:port]` in addition to valid public HTTPS URLs.
pub(crate) fn validate_endpoint_url(
    raw: &str,
    label: &str,
    policy: EndpointPolicy,
    origin_only: bool,
) -> Result<Url, IntegrationError> {
    let trimmed = raw.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|e| IntegrationError::Protocol(format!("invalid {label} URL: {e}")))?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.fragment().is_some()
        || parsed.query().is_some()
    {
        return Err(IntegrationError::Protocol(format!(
            "{label} URL must not include credentials, query, or fragment"
        )));
    }
    if parsed
        .path_segments()
        .is_some_and(|mut segs| segs.any(|seg| seg == ".."))
    {
        return Err(IntegrationError::Protocol(format!(
            "{label} URL must not include parent path segments"
        )));
    }

    match parsed.scheme() {
        "https" => {
            validate_public_https_host(&parsed, label)?;
            if origin_only && parsed.path() != "/" && !parsed.path().is_empty() {
                return Err(IntegrationError::Protocol(format!(
                    "{label} origin URL `{trimmed}` must not include a path"
                )));
            }
            Ok(parsed)
        }
        "http" if matches!(policy, EndpointPolicy::LoopbackHttpForTests) => {
            let is_loopback = matches!(
                parsed.host(),
                Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST
            ) || matches!(
                parsed.host(),
                Some(Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST
            );
            if !is_loopback {
                return Err(IntegrationError::Protocol(format!(
                    "{label} URL `{trimmed}` must use https (or loopback http for local tests)"
                )));
            }
            Ok(parsed)
        }
        _ => Err(IntegrationError::Protocol(format!(
            "{label} URL `{trimmed}` must use https"
        ))),
    }
}

fn validate_public_https_host(parsed: &Url, label: &str) -> Result<(), IntegrationError> {
    match parsed.host() {
        Some(Host::Ipv4(v4)) => {
            if !folio_cite::is_public_ip(IpAddr::V4(v4)) {
                return Err(IntegrationError::Protocol(format!(
                    "{label} URL blocked non-public IPv4 address {v4}"
                )));
            }
            Ok(())
        }
        Some(Host::Ipv6(v6)) => {
            if !folio_cite::is_public_ip(IpAddr::V6(v6)) {
                return Err(IntegrationError::Protocol(format!(
                    "{label} URL blocked non-public IPv6 address {v6}"
                )));
            }
            Ok(())
        }
        Some(Host::Domain(dom)) => {
            let lower = dom.to_ascii_lowercase();
            if is_blocked_local_hostname(&lower) {
                return Err(IntegrationError::Protocol(format!(
                    "{label} URL blocked local hostname `{dom}`"
                )));
            }
            if let Ok(ip) = lower.parse::<IpAddr>()
                && !folio_cite::is_public_ip(ip)
            {
                return Err(IntegrationError::Protocol(format!(
                    "{label} URL blocked non-public IP `{ip}`"
                )));
            }
            Ok(())
        }
        None => Err(IntegrationError::Protocol(format!(
            "{label} URL is missing a host"
        ))),
    }
}

/// Streams an HTTP response body into memory while enforcing a hard `max_bytes` ceiling both via
/// `Content-Length` upfront and incrementally on every received chunk.
pub(crate) async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>, IntegrationError> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(IntegrationError::Protocol(format!(
            "{label} exceeded {max_bytes}-byte limit (Content-Length: {len})"
        )));
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let hint = resp
            .content_length()
            .and_then(|l| usize::try_from(l).ok())
            .unwrap_or(4096)
            .min(max_bytes);
        let mut out = Vec::with_capacity(hint);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| IntegrationError::Http(format!("reading {label} stream failed: {e}")))?
        {
            if out.len().saturating_add(chunk.len()) > max_bytes {
                return Err(IntegrationError::Protocol(format!(
                    "{label} exceeded {max_bytes}-byte limit"
                )));
            }
            out.extend_from_slice(&chunk);
        }
        Ok(out)
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = &mut resp;
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| IntegrationError::Http(format!("reading {label} body failed: {e}")))?;
        if bytes.len() > max_bytes {
            return Err(IntegrationError::Protocol(format!(
                "{label} exceeded {max_bytes}-byte limit"
            )));
        }
        Ok(bytes.to_vec())
    }
}

/// Streams an HTTP response body up to `max_bytes` and decodes it as UTF-8 (lossily, matching
/// `reqwest::Response::text()`).
pub(crate) async fn read_bounded_text(
    resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<String, IntegrationError> {
    let bytes = read_bounded_body(resp, max_bytes, label).await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
