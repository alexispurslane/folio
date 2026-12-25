//! One-shot authenticated `127.0.0.1:0` HTTP bridge server for handing Substack draft jobs and
//! publication discovery requests to the Folio browser companion WebExtension via URL `#fragment`.

use crate::IntegrationError;
use crate::oauth::zeroize_string;
use crate::substack::types::{
    DiscoveredSubstackPublication, SubstackBridgeResult, SubstackDraftPayload,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::substack::types::{is_substack_subdomain_host, normalize_substack_publication_url};
#[cfg(not(target_arch = "wasm32"))]
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
#[cfg(not(target_arch = "wasm32"))]
use base64::Engine;
#[cfg(not(target_arch = "wasm32"))]
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
#[cfg(not(target_arch = "wasm32"))]
use folio_core::time::Instant;
#[cfg(not(target_arch = "wasm32"))]
use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{ErrorKind, Read, Write};
#[cfg(not(target_arch = "wasm32"))]
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Mutex, mpsc};
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use subtle::ConstantTimeEq;
#[cfg(not(target_arch = "wasm32"))]
use url::{Host, Url};

#[cfg(not(target_arch = "wasm32"))]
const MAX_HEADER_BYTES: usize = 16 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_BODY_BYTES: usize = 256 * 1024;
#[cfg(not(target_arch = "wasm32"))]
const MAX_CONCURRENT_CONNS: usize = 8;
#[cfg(not(target_arch = "wasm32"))]
const MAX_BRIDGE_ERROR_CHARS: usize = 256;
#[cfg(not(target_arch = "wasm32"))]
const POLL_INTERVAL: Duration = Duration::from_millis(5);
#[cfg(not(target_arch = "wasm32"))]
const STREAM_IO_TIMEOUT: Duration = Duration::from_secs(2);
#[cfg(not(target_arch = "wasm32"))]
const READ_POLL_SLICE: Duration = Duration::from_millis(25);

#[cfg(not(target_arch = "wasm32"))]
enum BridgeMode {
    Draft {
        payload: Box<SubstackDraftPayload>,
        expected_host: String,
        paired_substack_host: Option<String>,
        job_fetched: bool,
    },
    Discover,
}

#[cfg(not(target_arch = "wasm32"))]
enum RequestOutcome {
    Continue,
    DraftDone(Result<SubstackBridgeResult, IntegrationError>),
    DiscoverDone(Result<Vec<DiscoveredSubstackPublication>, IntegrationError>),
}

#[cfg(not(target_arch = "wasm32"))]
struct BridgeSharedState {
    port: u16,
    token: String,
    mode: Mutex<BridgeMode>,
    cancel: Arc<AtomicBool>,
    active_conns: AtomicUsize,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for BridgeSharedState {
    fn drop(&mut self) {
        zeroize_string(&mut self.token);
    }
}

/// Ephemeral one-shot loopback bridge bound strictly to `127.0.0.1:0` with a single-use random
/// authentication token.
pub struct SubstackBridgeServer {
    #[cfg(not(target_arch = "wasm32"))]
    listener: TcpListener,
    port: u16,
    token: String,
    handoff_url: String,
    #[cfg(not(target_arch = "wasm32"))]
    mode: BridgeMode,
    cancel: Arc<AtomicBool>,
}

impl Drop for SubstackBridgeServer {
    fn drop(&mut self) {
        zeroize_string(&mut self.token);
        zeroize_string(&mut self.handoff_url);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_paired_substack_host(raw: Option<&str>) -> Option<String> {
    let normalized = normalize_substack_publication_url(raw?).ok()?;
    let host = Url::parse(&normalized)
        .ok()?
        .host_str()?
        .to_ascii_lowercase();
    is_substack_subdomain_host(&host).then_some(host)
}

impl SubstackBridgeServer {
    /// Starts a one-shot bridge serving `payload` and its image binaries for one Substack draft.
    pub fn start_draft_job(payload: SubstackDraftPayload) -> Result<Self, IntegrationError> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = payload;
            Err(IntegrationError::UnsupportedPlatform(
                "Substack local loopback bridge is only supported on desktop".into(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let normalized = normalize_substack_publication_url(&payload.publication_url)?;
            let expected_host = Url::parse(&normalized)
                .ok()
                .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
                .ok_or_else(|| {
                    IntegrationError::Protocol("Invalid Substack publication host".into())
                })?;
            let paired_substack_host = parse_paired_substack_host(payload.substack_url.as_deref());
            let (listener, port, token) = bind_ephemeral_bridge()?;
            let handoff_url = format!("{normalized}/publish/posts#folio_job={port}:{token}");
            Ok(Self {
                listener,
                port,
                token,
                handoff_url,
                mode: BridgeMode::Draft {
                    payload: Box::new(payload),
                    expected_host,
                    paired_substack_host,
                    job_fetched: false,
                },
                cancel: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    /// Starts a one-shot bridge awaiting publication discovery from the logged-in browser tab.
    pub fn start_discover_job() -> Result<Self, IntegrationError> {
        #[cfg(target_arch = "wasm32")]
        {
            Err(IntegrationError::UnsupportedPlatform(
                "Substack local loopback bridge is only supported on desktop".into(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (listener, port, token) = bind_ephemeral_bridge()?;
            let handoff_url =
                format!("https://substack.com/publish/home#folio_connect={port}:{token}");
            Ok(Self {
                listener,
                port,
                token,
                handoff_url,
                mode: BridgeMode::Discover,
                cancel: Arc::new(AtomicBool::new(false)),
            })
        }
    }

    /// Attaches a shared cancellation flag so callers can abort the listener immediately on UI
    /// disconnect, dialog cancel, or shutdown.
    #[must_use]
    pub fn with_cancel_flag(mut self, cancel: Arc<AtomicBool>) -> Self {
        self.cancel = cancel;
        self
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
        #[cfg(target_arch = "wasm32")]
        {
            let _ = timeout;
            Err(IntegrationError::UnsupportedPlatform(
                "Substack local loopback bridge is only supported on desktop".into(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.run_concurrent_wait_loop(
                timeout,
                "Substack publishing cancelled.",
                "Timed out waiting for the Folio Substack browser extension.",
            )? {
                RequestOutcome::DraftDone(res) => res,
                _ => Err(IntegrationError::Protocol(
                    "Unexpected bridge completion outcome.".into(),
                )),
            }
        }
    }

    /// Waits up to `timeout` for the companion extension to return discovered publications.
    pub fn wait_for_discover_result(
        self,
        timeout: Duration,
    ) -> Result<Vec<DiscoveredSubstackPublication>, IntegrationError> {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = timeout;
            Err(IntegrationError::UnsupportedPlatform(
                "Substack local loopback bridge is only supported on desktop".into(),
            ))
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.run_concurrent_wait_loop(
                timeout,
                "Substack browser detection cancelled.",
                "Timed out waiting for Substack browser detection.",
            )? {
                RequestOutcome::DiscoverDone(res) => res,
                _ => Err(IntegrationError::Protocol(
                    "Unexpected bridge completion outcome.".into(),
                )),
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn run_concurrent_wait_loop(
        self,
        timeout: Duration,
        cancel_msg: &str,
        timeout_msg: &str,
    ) -> Result<RequestOutcome, IntegrationError> {
        let listener = self.listener.try_clone()?;
        let shared = Arc::new(BridgeSharedState {
            port: self.port,
            token: self.token.clone(),
            mode: Mutex::new(match self.mode {
                BridgeMode::Discover => BridgeMode::Discover,
                BridgeMode::Draft {
                    ref payload,
                    ref expected_host,
                    ref paired_substack_host,
                    job_fetched,
                } => BridgeMode::Draft {
                    payload: payload.clone(),
                    expected_host: expected_host.clone(),
                    paired_substack_host: paired_substack_host.clone(),
                    job_fetched,
                },
            }),
            cancel: Arc::clone(&self.cancel),
            active_conns: AtomicUsize::new(0),
        });
        let (done_tx, done_rx) = mpsc::channel::<RequestOutcome>();
        let deadline = Instant::now() + timeout;

        loop {
            if let Ok(outcome) = done_rx.try_recv() {
                shared.cancel.store(true, Ordering::Relaxed);
                return Ok(outcome);
            }
            if shared.cancel.load(Ordering::Relaxed) {
                return Err(IntegrationError::Protocol(cancel_msg.into()));
            }
            if Instant::now() >= deadline {
                shared.cancel.store(true, Ordering::Relaxed);
                return Err(IntegrationError::Protocol(timeout_msg.into()));
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    spawn_bridge_connection_worker(
                        stream,
                        Arc::clone(&shared),
                        done_tx.clone(),
                        deadline,
                    );
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    if let Ok(outcome) = done_rx.recv_timeout(POLL_INTERVAL) {
                        shared.cancel.store(true, Ordering::Relaxed);
                        return Ok(outcome);
                    }
                }
                Err(err) => {
                    shared.cancel.store(true, Ordering::Relaxed);
                    return Err(IntegrationError::Io(err));
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod server_impl {
    use super::*;

pub(super) fn spawn_bridge_connection_worker(
    mut stream: TcpStream,
    shared: Arc<BridgeSharedState>,
    done_tx: mpsc::Sender<RequestOutcome>,
    server_deadline: Instant,
) {
    let prev = shared.active_conns.fetch_add(1, Ordering::AcqRel);
    if prev >= MAX_CONCURRENT_CONNS {
        shared.active_conns.fetch_sub(1, Ordering::AcqRel);
        write_json_response(&mut stream, 503, &json!({ "error": "bridge busy" }));
        return;
    }
    let shared_bg = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("folio-substack-conn".into())
        .spawn(move || {
            let outcome = handle_shared_connection(&shared_bg, &mut stream, server_deadline);
            shared_bg.active_conns.fetch_sub(1, Ordering::AcqRel);
            if !matches!(outcome, RequestOutcome::Continue) {
                let _ = done_tx.send(outcome);
            }
        });
    if spawned.is_err() {
        shared.active_conns.fetch_sub(1, Ordering::AcqRel);
    }
}

fn handle_shared_connection(
    shared: &BridgeSharedState,
    stream: &mut TcpStream,
    server_deadline: Instant,
) -> RequestOutcome {
    let _ = stream.set_nonblocking(false);
    let conn_deadline = (Instant::now() + STREAM_IO_TIMEOUT).min(server_deadline);
    let write_timeout = conn_deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    let _ = stream.set_write_timeout(Some(write_timeout));

    let expected_host = format!("127.0.0.1:{}", shared.port);
    let req = match read_http_request(stream, &expected_host, conn_deadline, &shared.cancel) {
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
    if !token_matches(&shared.token, req.token.as_deref()) {
        write_json_response(stream, 403, &json!({ "error": "unauthorized" }));
        return RequestOutcome::Continue;
    }

    let mut mode = shared
        .mode
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    dispatch_bridge_request(&mut mode, stream, &req)
}

fn dispatch_bridge_request(
    mode: &mut BridgeMode,
    stream: &mut TcpStream,
    req: &ParsedRequest,
) -> RequestOutcome {
    match (mode, req.method.as_str(), req.path.as_str()) {
            (
                BridgeMode::Draft {
                    payload,
                    job_fetched,
                    ..
                },
                "GET",
                "/v1/job",
            ) => {
                if *job_fetched {
                    write_json_response(stream, 410, &json!({ "error": "job already claimed" }));
                    return RequestOutcome::Continue;
                }
                *job_fetched = true;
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
                        "substack_url": payload.substack_url,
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
            (
                BridgeMode::Draft {
                    expected_host,
                    paired_substack_host,
                    ..
                },
                "POST",
                "/v1/result",
            ) => handle_draft_result_post(
                stream,
                &req.body,
                expected_host,
                paired_substack_host.as_deref(),
            ),
            (BridgeMode::Discover, "POST", "/v1/discover") => {
                handle_discover_post(stream, &req.body)
            }
        _ => {
            write_json_response(stream, 404, &json!({ "error": "not found" }));
            RequestOutcome::Continue
        }
    }
}

pub(super) fn bind_ephemeral_bridge() -> Result<(TcpListener, u16, String), IntegrationError> {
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

struct ParsedHeaders {
    content_length: usize,
    origin: Option<String>,
    token: Option<String>,
}

fn read_chunk_bounded(
    stream: &mut TcpStream,
    buf: &mut [u8],
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<usize, u16> {
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(400);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(400);
        }
        let slice = (deadline - now).min(READ_POLL_SLICE);
        let _ = stream.set_read_timeout(Some(slice));
        match stream.read(buf) {
            Ok(n) => return Ok(n),
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                continue;
            }
            Err(_) => return Err(400),
        }
    }
}

fn parse_request_headers<'a>(
    lines: impl Iterator<Item = &'a str>,
    expected_host: &str,
) -> Result<ParsedHeaders, u16> {
    let mut host: Option<&'a str> = None;
    let mut content_length: Option<usize> = None;
    let mut origin: Option<String> = None;
    let mut token: Option<String> = None;

    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            return Err(400);
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("host") {
            if host.replace(val).is_some() {
                return Err(400);
            }
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            return Err(501);
        } else if key.eq_ignore_ascii_case("content-length") {
            let parsed = val.parse::<usize>().map_err(|_| 400u16)?;
            if parsed > MAX_BODY_BYTES {
                return Err(413);
            }
            if content_length.replace(parsed).is_some() {
                return Err(400);
            }
        } else if key.eq_ignore_ascii_case("origin") {
            if origin.replace(val.to_owned()).is_some() {
                return Err(400);
            }
        } else if key.eq_ignore_ascii_case("x-folio-bridge-token")
            && token.replace(val.to_owned()).is_some()
        {
            return Err(400);
        }
    }

    let Some(req_host) = host else {
        return Err(400);
    };
    if !req_host.eq_ignore_ascii_case(expected_host) {
        return Err(400);
    }

    Ok(ParsedHeaders {
        content_length: content_length.unwrap_or(0),
        origin,
        token,
    })
}

fn read_http_request(
    stream: &mut TcpStream,
    expected_host: &str,
    conn_deadline: Instant,
    cancel: &AtomicBool,
) -> Result<ParsedRequest, u16> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let prev_len = buf.len();
        let n = read_chunk_bounded(stream, &mut chunk, conn_deadline, cancel)?;
        if n == 0 {
            return Err(400);
        }
        buf.extend_from_slice(&chunk[..n]);
        let scan_start = prev_len.saturating_sub(3);
        if let Some(rel) = buf[scan_start..].windows(4).position(|w| w == b"\r\n\r\n") {
            let pos = scan_start + rel;
            if pos > MAX_HEADER_BYTES {
                return Err(431);
            }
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

    let headers = parse_request_headers(lines, expected_host)?;

    let mut body = buf[header_end + 4..].to_vec();
    while body.len() < headers.content_length {
        let remaining = headers.content_length - body.len();
        let to_read = remaining.min(chunk.len());
        let n = read_chunk_bounded(stream, &mut chunk[..to_read], conn_deadline, cancel)?;
        if n == 0 {
            return Err(400);
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(headers.content_length);

    Ok(ParsedRequest {
        method,
        path,
        origin: headers.origin,
        token: headers.token,
        body,
    })
}

fn is_allowed_origin(origin: Option<&str>) -> bool {
    let Some(raw) = origin else {
        return false;
    };
    let lower = raw.trim().to_ascii_lowercase();
    let rest = lower
        .strip_prefix("moz-extension://")
        .or_else(|| lower.strip_prefix("chrome-extension://"));
    let Some(ext_id) = rest else {
        return false;
    };
    !ext_id.is_empty()
        && ext_id.len() <= 128
        && ext_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn token_matches(expected: &str, provided: Option<&str>) -> bool {
    let Some(given) = provided else {
        return false;
    };
    expected.len() == given.len() && bool::from(expected.as_bytes().ct_eq(given.as_bytes()))
}

fn is_valid_substack_draft_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= 128
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn is_verified_substack_result_url(
    raw_url: &str,
    expected_host: &str,
    paired_substack_host: Option<&str>,
    require_draft_path: bool,
) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return false;
    }
    let Some(Host::Domain(domain)) = parsed.host() else {
        return false;
    };
    let host = domain.trim_end_matches('.').to_ascii_lowercase();
    let host_ok = host == expected_host
        || paired_substack_host.is_some_and(|paired| host == paired);
    if !host_ok {
        return false;
    }
    if require_draft_path {
        let Some(rest) = parsed.path().strip_prefix("/publish/post/") else {
            return false;
        };
        if rest.is_empty() || rest.contains("..") {
            return false;
        }
    }
    true
}

fn sanitize_bridge_error_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_BRIDGE_ERROR_CHARS));
    let mut prev_space = false;
    for ch in raw.chars() {
        let mapped = if ch == '\n' || ch == '\r' || ch == '\t' {
            ' '
        } else if ch.is_control() {
            continue;
        } else {
            ch
        };
        if mapped == ' ' {
            if prev_space || out.is_empty() {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        if out.chars().count() >= MAX_BRIDGE_ERROR_CHARS {
            out.push('…');
            break;
        }
        out.push(mapped);
    }
    out.trim_end().to_owned()
}

fn parse_bridge_ok_json(
    stream: &mut TcpStream,
    body: &[u8],
    default_error: &str,
) -> Option<Result<Value, IntegrationError>> {
    let Ok(val) = serde_json::from_slice::<Value>(body) else {
        write_json_response(stream, 400, &json!({ "error": "invalid JSON body" }));
        return None;
    };
    if val.get("ok").and_then(Value::as_bool).unwrap_or(false) {
        return Some(Ok(val));
    }
    let msg = val
        .get("error")
        .and_then(Value::as_str)
        .map(sanitize_bridge_error_message)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_error.to_owned());
    write_json_response(stream, 200, &json!({ "received": true }));
    Some(Err(IntegrationError::Protocol(msg)))
}

fn handle_draft_result_post(
    stream: &mut TcpStream,
    body: &[u8],
    expected_host: &str,
    paired_substack_host: Option<&str>,
) -> RequestOutcome {
    let val = match parse_bridge_ok_json(
        stream,
        body,
        "Substack browser extension reported an error.",
    ) {
        None => return RequestOutcome::Continue,
        Some(Err(err)) => return RequestOutcome::DraftDone(Err(err)),
        Some(Ok(val)) => val,
    };

    let draft_id = val
        .get("draft_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_valid_substack_draft_id(s))
        .map(str::to_owned);
    let draft_url = val
        .get("draft_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_verified_substack_result_url(s, expected_host, paired_substack_host, true))
        .map(str::to_owned);
    let post_url = val
        .get("post_url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_verified_substack_result_url(s, expected_host, paired_substack_host, false))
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
    let val = match parse_bridge_ok_json(stream, body, "Substack browser discovery failed.") {
        None => return RequestOutcome::Continue,
        Some(Err(err)) => return RequestOutcome::DiscoverDone(Err(err)),
        Some(Ok(val)) => val,
    };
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
        let substack_url = item
            .get("substack_url")
            .and_then(Value::as_str)
            .and_then(|raw| normalize_substack_publication_url(raw).ok())
            .filter(|sub_url| {
                !sub_url.eq_ignore_ascii_case(&url)
                    && Url::parse(sub_url)
                        .ok()
                        .and_then(|u| u.host_str().map(is_substack_subdomain_host))
                        .unwrap_or(false)
            });
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&url)
            .to_owned();
        out.push(DiscoveredSubstackPublication {
            name,
            url,
            substack_url,
        });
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
        410 => "Gone",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Error",
    }
}

fn sanitize_content_type(raw: &str) -> &str {
    let trimmed = raw.trim();
    let valid = !trimmed.is_empty()
        && trimmed.len() <= 128
        && trimmed.contains('/')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'.' | b'+' | b'_'));
    if valid {
        trimmed
    } else {
        "application/octet-stream"
    }
}

fn write_json_response(stream: &mut TcpStream, status: u16, value: &Value) {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_binary_response(stream, status, "application/json", &body);
}

fn write_binary_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    let reason = status_reason(status);
    let safe_ct = sanitize_content_type(content_type);
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {safe_ct}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}
}
#[cfg(not(target_arch = "wasm32"))]
use server_impl::{bind_ephemeral_bridge, spawn_bridge_connection_worker};
