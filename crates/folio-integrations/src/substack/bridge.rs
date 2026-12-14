//! One-shot authenticated `127.0.0.1:0` HTTP bridge server for handing Substack draft jobs and
//! publication discovery requests to the Folio browser companion WebExtension via URL `#fragment`.

use crate::IntegrationError;
use crate::substack::types::{
    DiscoveredSubstackPublication, SubstackBridgeResult, SubstackDraftPayload,
    is_substack_subdomain_host, normalize_substack_publication_url,
};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use serde_json::{Value, json};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use url::Url;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 256 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(15);
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(5);

enum BridgeMode {
    Draft {
        payload: SubstackDraftPayload,
        expected_host: String,
    },
    Discover,
}

enum RequestOutcome {
    Continue,
    DraftDone(Result<SubstackBridgeResult, IntegrationError>),
    DiscoverDone(Result<Vec<DiscoveredSubstackPublication>, IntegrationError>),
}

/// Ephemeral one-shot loopback bridge bound strictly to `127.0.0.1:0` with a single-use random
/// authentication token.
pub struct SubstackBridgeServer {
    listener: TcpListener,
    port: u16,
    token: String,
    handoff_url: String,
    mode: BridgeMode,
}

impl SubstackBridgeServer {
    /// Starts a one-shot bridge serving `payload` and its image binaries for one Substack draft.
    pub fn start_draft_job(payload: SubstackDraftPayload) -> Result<Self, IntegrationError> {
        let normalized = normalize_substack_publication_url(&payload.publication_url)?;
        let expected_host = Url::parse(&normalized)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .ok_or_else(|| IntegrationError::Protocol("Invalid Substack publication host".into()))?;
        let (listener, port, token) = bind_ephemeral_bridge()?;
        let handoff_url = format!("{normalized}/publish/posts#folio_job={port}:{token}");
        Ok(Self {
            listener,
            port,
            token,
            handoff_url,
            mode: BridgeMode::Draft {
                payload,
                expected_host,
            },
        })
    }

    /// Starts a one-shot bridge awaiting publication discovery from the logged-in browser tab.
    pub fn start_discover_job() -> Result<Self, IntegrationError> {
        let (listener, port, token) = bind_ephemeral_bridge()?;
        let handoff_url = format!("https://substack.com/publish/home#folio_connect={port}:{token}");
        Ok(Self {
            listener,
            port,
            token,
            handoff_url,
            mode: BridgeMode::Discover,
        })
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Returns the `https://...#folio_job=...` or `#folio_connect=...` URL to open in the browser.
    #[must_use]
    pub fn handoff_url(&self) -> &str {
        &self.handoff_url
    }

    /// Waits up to `timeout` for the companion extension to upload images, save the draft, and
    /// post back a verified [`SubstackBridgeResult`].
    pub fn wait_for_draft_result(
        self,
        timeout: Duration,
    ) -> Result<SubstackBridgeResult, IntegrationError> {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(IntegrationError::Protocol(
                    "Timed out waiting for the Folio Substack browser extension.".into(),
                ));
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    if let RequestOutcome::DraftDone(res) = self.handle_connection(&mut stream) {
                        return res;
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => return Err(IntegrationError::Io(err)),
            }
        }
    }

    /// Waits up to `timeout` for the companion extension to return discovered publications.
    pub fn wait_for_discover_result(
        self,
        timeout: Duration,
    ) -> Result<Vec<DiscoveredSubstackPublication>, IntegrationError> {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return Err(IntegrationError::Protocol(
                    "Timed out waiting for Substack browser detection.".into(),
                ));
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    if let RequestOutcome::DiscoverDone(res) = self.handle_connection(&mut stream) {
                        return res;
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(err) => return Err(IntegrationError::Io(err)),
            }
        }
    }

    fn handle_connection(&self, stream: &mut TcpStream) -> RequestOutcome {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(STREAM_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(STREAM_IO_TIMEOUT));

        let req = match read_http_request(stream) {
            Ok(req) => req,
            Err(code) => {
                write_json_response(stream, code, &json!({ "error": "invalid request" }));
                return RequestOutcome::Continue;
            }
        };

        if !is_allowed_origin(req.origin.as_deref()) {
            write_json_response(stream, 403, &json!({ "error": "forbidden origin" }));
            return RequestOutcome::Continue;
        }
        if !token_matches(&self.token, req.token.as_deref()) {
            write_json_response(stream, 403, &json!({ "error": "unauthorized" }));
            return RequestOutcome::Continue;
        }

        self.dispatch_request(stream, &req)
    }

    fn dispatch_request(&self, stream: &mut TcpStream, req: &ParsedRequest) -> RequestOutcome {
        match (&self.mode, req.method.as_str(), req.path.as_str()) {
            (BridgeMode::Draft { payload, .. }, "GET", "/v1/job") => {
                let images: Vec<Value> = payload
                    .images
                    .iter()
                    .map(|img| {
                        json!({
                            "placeholder_id": img.placeholder_id,
                            "filename": img.filename,
                            "mime_type": img.mime_type,
                            "width": img.width,
                            "height": img.height,
                        })
                    })
                    .collect();
                write_json_response(
                    stream,
                    200,
                    &json!({
                        "publication_url": payload.publication_url,
                        "existing_draft_id": payload.existing_draft_id,
                        "title": payload.title,
                        "subtitle": payload.subtitle,
                        "draft_body": payload.draft_body_json,
                        "images": images,
                    }),
                );
                RequestOutcome::Continue
            }
            (BridgeMode::Draft { payload, .. }, "GET", path)
                if path.starts_with("/v1/image/") =>
            {
                let id = &path["/v1/image/".len()..];
                if let Some(img) = payload.images.iter().find(|i| i.placeholder_id == id) {
                    write_binary_response(stream, 200, &img.mime_type, &img.bytes);
                } else {
                    write_json_response(stream, 404, &json!({ "error": "image not found" }));
                }
                RequestOutcome::Continue
            }
            (BridgeMode::Draft { expected_host, .. }, "POST", "/v1/result") => {
                handle_draft_result_post(stream, &req.body, expected_host)
            }
            (BridgeMode::Discover, "POST", "/v1/discover") => {
                handle_discover_post(stream, &req.body)
            }
            _ => {
                write_json_response(stream, 404, &json!({ "error": "not found" }));
                RequestOutcome::Continue
            }
        }
    }
}

fn bind_ephemeral_bridge() -> Result<(TcpListener, u16, String), IntegrationError> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let rng = SystemRandom::new();
    let mut raw = [0u8; 32];
    rng.fill(&mut raw)
        .map_err(|_| IntegrationError::Crypto("CSPRNG failure generating bridge token".into()))?;
    let token = B64_URL.encode(raw);
    Ok((listener, port, token))
}

struct ParsedRequest {
    method: String,
    path: String,
    origin: Option<String>,
    token: Option<String>,
    body: Vec<u8>,
}

fn read_http_request(stream: &mut TcpStream) -> Result<ParsedRequest, u16> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos;
            break;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(431);
        }
    }

    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| 400u16)?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or(400u16)?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(400u16)?.to_owned();
    let raw_target = parts.next().ok_or(400u16)?;
    let path = raw_target
        .split_once('?')
        .map_or(raw_target, |(p, _)| p)
        .to_owned();

    let mut content_length = 0usize;
    let mut origin = None;
    let mut token = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("content-length") {
                content_length = val.parse::<usize>().map_err(|_| 400u16)?;
                if content_length > MAX_BODY_BYTES {
                    return Err(413);
                }
            } else if key.eq_ignore_ascii_case("origin") {
                origin = Some(val.to_owned());
            } else if key.eq_ignore_ascii_case("x-folio-bridge-token") {
                token = Some(val.to_owned());
            }
        }
    }

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < content_length {
        let remaining = content_length - body.len();
        let to_read = remaining.min(chunk.len());
        let n = stream.read(&mut chunk[..to_read]).map_err(|_| 400u16)?;
        if n == 0 {
            return Err(400);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    Ok(ParsedRequest {
        method,
        path,
        origin,
        token,
        body,
    })
}

fn is_allowed_origin(origin: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(raw) => {
            let lower = raw.trim().to_ascii_lowercase();
            lower.starts_with("moz-extension://") || lower.starts_with("chrome-extension://")
        }
    }
}

fn token_matches(expected: &str, provided: Option<&str>) -> bool {
    let Some(given) = provided else {
        return false;
    };
    expected.len() == given.len() && bool::from(expected.as_bytes().ct_eq(given.as_bytes()))
}

fn is_verified_substack_result_url(raw_url: &str, expected_host: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) else {
        return false;
    };
    host == expected_host || is_substack_subdomain_host(&host)
}

fn handle_draft_result_post(
    stream: &mut TcpStream,
    body: &[u8],
    expected_host: &str,
) -> RequestOutcome {
    let Ok(val) = serde_json::from_slice::<Value>(body) else {
        write_json_response(stream, 400, &json!({ "error": "invalid JSON body" }));
        return RequestOutcome::Continue;
    };
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Substack browser extension reported an error.")
            .to_owned();
        write_json_response(stream, 200, &json!({ "received": true }));
        return RequestOutcome::DraftDone(Err(IntegrationError::Protocol(msg)));
    }

    let draft_id = val
        .get("draft_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let draft_url = val
        .get("draft_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_verified_substack_result_url(s, expected_host))
        .map(str::to_owned);
    let post_url = val
        .get("post_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_verified_substack_result_url(s, expected_host))
        .map(str::to_owned);

    let (Some(draft_id), Some(draft_url)) = (draft_id, draft_url) else {
        write_json_response(
            stream,
            400,
            &json!({ "error": "invalid draft_id or draft_url host" }),
        );
        return RequestOutcome::Continue;
    };

    write_json_response(stream, 200, &json!({ "received": true }));
    RequestOutcome::DraftDone(Ok(SubstackBridgeResult {
        draft_id,
        draft_url,
        post_url,
    }))
}

fn handle_discover_post(stream: &mut TcpStream, body: &[u8]) -> RequestOutcome {
    let Ok(val) = serde_json::from_slice::<Value>(body) else {
        write_json_response(stream, 400, &json!({ "error": "invalid JSON body" }));
        return RequestOutcome::Continue;
    };
    let ok = val.get("ok").and_then(Value::as_bool).unwrap_or(false);
    if !ok {
        let msg = val
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Substack browser discovery failed.")
            .to_owned();
        write_json_response(stream, 200, &json!({ "received": true }));
        return RequestOutcome::DiscoverDone(Err(IntegrationError::Protocol(msg)));
    }
    let Some(items) = val.get("publications").and_then(Value::as_array) else {
        write_json_response(stream, 400, &json!({ "error": "missing publications array" }));
        return RequestOutcome::Continue;
    };

    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for item in items {
        let Some(raw_url) = item.get("url").and_then(Value::as_str) else {
            continue;
        };
        let Ok(url) = normalize_substack_publication_url(raw_url) else {
            continue;
        };
        if !seen.insert(url.clone()) {
            continue;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&url)
            .to_owned();
        out.push(DiscoveredSubstackPublication { name, url });
    }
    write_json_response(stream, 200, &json!({ "received": true }));
    RequestOutcome::DiscoverDone(Ok(out))
}

fn status_reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

fn write_json_response(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_binary_response(stream, status, "application/json", &body);
}

fn write_binary_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let reason = status_reason(status);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}
