//! Shared error type across `oauth`, `firefox_sync`, and `atproto` integration modules.

use std::fmt;

/// Typed integration error covering network, cryptographic, auth, serialization, platform, and I/O failures.
#[derive(Debug)]
pub enum IntegrationError {
    Auth(String),
    Crypto(String),
    Http(String),
    Protocol(String),
    UnsupportedPlatform(String),
    Io(std::io::Error),
}

impl fmt::Display for IntegrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth(msg) => write!(f, "authentication error: {msg}"),
            Self::Crypto(msg) => write!(f, "cryptography error: {msg}"),
            Self::Http(msg) => write!(f, "network error: {msg}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
            Self::UnsupportedPlatform(msg) => write!(f, "unsupported platform: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
        }
    }
}

impl std::error::Error for IntegrationError {}

impl From<std::io::Error> for IntegrationError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

pub(crate) const MAX_HTTP_ERROR_DETAIL_CHARS: usize = 256;

/// Formats a `serde_json::Error` on secret-bearing payloads without calling `Display` or `Debug`,
/// preventing `invalid type: string "<plaintext_secret>"` leaks into logs or UI toasts.
pub(crate) fn format_redacted_json_error(context: &str, err: &serde_json::Error) -> String {
    format!("{context} (line {}, column {})", err.line(), err.column())
}

/// Formats an HTTP error into a bounded, log-safe message that extracts structured JSON
/// `error` + `error_description`/`message` fields (capped to 256 chars) and avoids dumping
/// raw HTML or unbounded response bodies.
pub(crate) fn format_http_error(
    context: &str,
    status: reqwest::StatusCode,
    body: &[u8],
) -> String {
    if let Some(detail) = extract_bounded_http_error_detail(body) {
        format!("{context} (HTTP {status}): {detail}")
    } else {
        format!("{context} (HTTP {status})")
    }
}

fn extract_bounded_http_error_detail(body: &[u8]) -> Option<String> {
    if body.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body) {
        let err = val
            .get("error")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let desc = val
            .get("error_description")
            .or_else(|| val.get("message"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let combined = match (err, desc) {
            (Some(e), Some(d)) => format!("{e}: {d}"),
            (Some(e), None) => e.to_owned(),
            (None, Some(d)) => d.to_owned(),
            (None, None) => return None,
        };
        return sanitize_and_cap_detail(&combined, MAX_HTTP_ERROR_DETAIL_CHARS);
    }

    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() || looks_like_html(trimmed) {
        return None;
    }
    sanitize_and_cap_detail(trimmed, MAX_HTTP_ERROR_DETAIL_CHARS)
}

fn looks_like_html(trimmed: &str) -> bool {
    if trimmed.starts_with('<') {
        return true;
    }
    let prefix: String = trimmed.chars().take(128).collect();
    let lower = prefix.to_ascii_lowercase();
    lower.contains("<!doctype") || lower.contains("<html") || lower.contains("<body")
}

pub(crate) fn sanitize_and_cap_detail(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    let mut prev_space = true;
    let mut truncated = false;

    for ch in raw.chars() {
        let is_space = ch.is_whitespace() || ch.is_control();
        if is_space {
            if !prev_space {
                if count >= max_chars {
                    truncated = true;
                    break;
                }
                out.push(' ');
                count += 1;
                prev_space = true;
            }
            continue;
        }
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
        prev_space = false;
    }

    let trimmed = out.trim_end();
    if trimmed.is_empty() {
        return None;
    }
    if truncated {
        Some(format!("{trimmed}..."))
    } else {
        Some(trimmed.to_owned())
    }
}
