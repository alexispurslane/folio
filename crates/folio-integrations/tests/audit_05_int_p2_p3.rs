//! RED/GREEN specifications for Audit 05 P2/P3 findings in `folio-integrations`
//! (`INT-09`..`INT-14`).

use folio_core::{BlockData, DocumentBuffer};
use folio_integrations::EndpointPolicy;
use folio_integrations::atproto::types::{BlobLink, ListedRecord};
use folio_integrations::atproto::{
    AtprotoClientConfig, AtprotoRpc, BlobRef, RecordListPage, ScannedPublication,
    StandardContentTarget, StandardDocumentBuildArgs, UploadedBlobInfo, UploadedBlobMap,
    build_standard_document_record, resolve_handle_and_pds, scan_publications,
};
use folio_integrations::firefox_sync::{
    FirefoxSyncCredentials, HawkCredentials, SyncEndpoints, build_hawk_header,
    sync_cloud_collections,
};
use folio_integrations::oauth::save_secret_json;
use folio_integrations::publish::{
    CommonFacet, FacetKind, FacetedText, extract_common_publish_doc, validate_image_bytes,
};
use folio_integrations::substack::{
    SubstackBridgeServer, SubstackDraftPayload, SubstackImagePayload,
};
use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

fn spawn_mock_http<F>(listener: TcpListener, max_conns: usize, respond: F) -> tokio::task::JoinHandle<()>
where
    F: Fn(&str) -> (&'static str, String) + Send + Sync + 'static,
{
    let respond = Arc::new(respond);
    tokio::spawn(async move {
        for _ in 0..max_conns {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let respond = Arc::clone(&respond);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let (status, body) = respond(first);
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    })
}

#[tokio::test]
async fn int09_did_also_known_as_spoofing_falls_back_to_did_and_markpub_cid_is_validated() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base = format!("http://{addr}");
    let did = "did:plc:spoofedhandle23456723456";
    let base_bg = base.clone();

    let server = spawn_mock_http(listener, 4, move |first| {
        if first.contains("/did:plc:spoofedhandle23456723456") {
            (
                "200 OK",
                json!({
                    "id": did,
                    "alsoKnownAs": ["at://victim.example"],
                    "service": [{
                        "id": "#atproto_pds",
                        "type": "AtprotoPersonalDataServer",
                        "serviceEndpoint": base_bg
                    }]
                })
                .to_string(),
            )
        } else if first.contains("resolveHandle") {
            (
                "200 OK",
                json!({ "did": "did:plc:realvictim23456723456723" }).to_string(),
            )
        } else {
            ("404 Not Found", "{}".to_owned())
        }
    });

    let cfg = AtprotoClientConfig {
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
        ..AtprotoClientConfig::default()
    };
    let client = reqwest::Client::new();
    let (resolved_did, resolved_handle, _) = resolve_handle_and_pds(&client, did, &cfg)
        .await
        .expect("resolve did");
    server.abort();
    assert_eq!(resolved_did, did);
    assert_eq!(
        resolved_handle, did,
        "unverified spoofed alsoKnownAs handle must fall back to DID, got `{resolved_handle}`"
    );

    let doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Post"),
        BlockData::Image {
            alt: "Photo".into(),
            path: "pic.png".into(),
            raw_edit: None,
        },
    ]);
    let common =
        extract_common_publish_doc(&doc.snapshot(), Some(std::path::Path::new("/tmp")), "Post");
    let mut blobs = UploadedBlobMap::new();
    blobs.insert(
        PathBuf::from("/tmp/pic.png"),
        UploadedBlobInfo {
            blob: BlobRef {
                kind: "blob".into(),
                link: BlobLink {
                    cid: "bafybad) [inject](javascript:alert(1)".into(),
                },
                mime_type: "image/png".into(),
                size: 100,
            },
            width: 10,
            height: 10,
        },
    );
    let rec = build_standard_document_record(
        &common,
        &blobs,
        &StandardDocumentBuildArgs {
            publication_uri: "at://did:plc:abc/site.standard.publication/1",
            path: "/p",
            target: StandardContentTarget::Markpub,
            published_at: "2026-12-14T00:00:00Z",
            updated_at: None,
            pds_url: "https://pds.example",
            did: "did:plc:abc",
        },
    );
    let content_md = rec
        .pointer("/content/markdown")
        .or_else(|| rec.get("content"))
        .and_then(Value::as_str)
        .unwrap_or("");
    assert!(
        !content_md.contains("javascript:alert"),
        "invalid CID with ')'/whitespace must not break out of Markdown image syntax: {rec}"
    );
}

#[test]
fn int10_substack_bridge_handles_idle_preconnect_concurrently_sanitizes_headers_and_errors() {
    let server = SubstackBridgeServer::start_discover_job().expect("start discover bridge");
    let port = server.port();
    let token = server.token().to_owned();

    let idle_socket = TcpStream::connect(format!("127.0.0.1:{port}")).expect("idle preconnect");
    let waiter =
        std::thread::spawn(move || server.wait_for_discover_result(Duration::from_secs(4)));

    std::thread::sleep(Duration::from_millis(40));

    let started = Instant::now();
    let mut real = TcpStream::connect(format!("127.0.0.1:{port}")).expect("real extension conn");
    let body = json!({
        "ok": true,
        "publications": [{ "name": "Demo", "url": "https://demo.substack.com" }]
    })
    .to_string();
    let req = format!(
        "POST /v1/discover HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: moz-extension://abc123\r\nX-Folio-Bridge-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    real.write_all(req.as_bytes()).expect("write discover");
    let mut resp_buf = String::new();
    let _ = real.read_to_string(&mut resp_buf);
    let result = waiter.join().expect("join waiter").expect("discover ok");
    drop(idle_socket);
    assert_eq!(result.len(), 1);
    assert!(
        started.elapsed() < Duration::from_millis(1200),
        "idle preconnect socket must not stall concurrent extension POST (took {:?})",
        started.elapsed()
    );

    let job = SubstackDraftPayload {
        publication_url: "https://demo.substack.com".into(),
        substack_url: None,
        existing_draft_id: None,
        title: "T".into(),
        subtitle: String::new(),
        draft_body_json: "{}".into(),
        images: vec![SubstackImagePayload {
            placeholder_id: "img_0".into(),
            filename: "img.png".into(),
            mime_type: "image/png\r\nX-Injected: pwned".into(),
            width: 4,
            height: 4,
            bytes: vec![1, 2, 3, 4],
        }],
    };
    let img_server = SubstackBridgeServer::start_draft_job(job).expect("start draft bridge");
    let port2 = img_server.port();
    let token2 = img_server.token().to_owned();
    let waiter2 =
        std::thread::spawn(move || img_server.wait_for_draft_result(Duration::from_secs(3)));

    let mut img_conn = TcpStream::connect(format!("127.0.0.1:{port2}")).expect("connect img");
    let img_req = format!(
        "GET /v1/image/img_0 HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nOrigin: moz-extension://abc123\r\nX-Folio-Bridge-Token: {token2}\r\nConnection: close\r\n\r\n"
    );
    img_conn.write_all(img_req.as_bytes()).expect("send get img");
    let mut img_resp = Vec::new();
    let _ = img_conn.read_to_end(&mut img_resp);
    let img_resp_str = String::from_utf8_lossy(&img_resp);
    assert!(
        !img_resp_str.contains("X-Injected: pwned"),
        "CRLF in img.mime_type must not inject HTTP response headers:\n{img_resp_str}"
    );

    let huge_err = format!("bad\x07\r\n{}", "A".repeat(2048));
    let err_body = json!({ "ok": false, "error": huge_err }).to_string();
    let mut err_conn = TcpStream::connect(format!("127.0.0.1:{port2}")).expect("connect err");
    let err_req = format!(
        "POST /v1/result HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nOrigin: moz-extension://abc123\r\nX-Folio-Bridge-Token: {token2}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
        err_body.len()
    );
    err_conn.write_all(err_req.as_bytes()).expect("send err");
    let err = waiter2
        .join()
        .expect("join waiter2")
        .expect_err("must return Protocol error");
    let err_msg = err.to_string();
    assert!(
        err_msg.len() <= 320 && !err_msg.contains('\x07') && !err_msg.contains('\r'),
        "bridge error message must be sanitized and bounded (len={}): {err_msg:?}",
        err_msg.len()
    );
}

#[test]
fn int12_oauth_tightens_existing_dir_mode() {
    let dir = tempdir().expect("tempdir");
    let secret_dir = dir.path().join("folio-secrets");
    fs::create_dir_all(&secret_dir).expect("mkdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&secret_dir, fs::Permissions::from_mode(0o755)).expect("chmod 0755");
    }
    let path = secret_dir.join("cred.json");
    save_secret_json(&path, &json!({ "secret": "val" })).expect("save secret");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&secret_dir).expect("stat").permissions().mode() & 0o777;
        assert_eq!(
            dir_mode, 0o700,
            "save_secret_json must tighten an existing 0755 parent directory to 0700"
        );
    }

    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let cancel_bg = Arc::clone(&cancel);
    let listener = folio_integrations::oauth::LoopbackCallbackListener::bind("/callback")
        .expect("bind loopback")
        .with_cancel_flag(cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        cancel_bg.store(true, Ordering::Relaxed);
    });
    let started = Instant::now();
    let res = listener.wait_for_callback("expected-state", Duration::from_secs(10));
    assert!(res.is_err(), "cancelled OAuth callback must return Err");
    assert!(
        started.elapsed() < Duration::from_millis(600),
        "cancelled OAuth listener must exit promptly instead of waiting 10s (took {:?})",
        started.elapsed()
    );
}

#[test]
fn int13_and_int14_utf8_facet_boundaries_linear_inline_scan_hawk_id_guard_and_svg_dtd_rejection() {
    let ft = FacetedText {
        plaintext: "élan".into(),
        facets: vec![CommonFacet {
            byte_start: 1,
            byte_end: 3,
            kind: FacetKind::Bold,
        }],
    };
    let bounds = ft.facet_boundaries();
    assert_eq!(bounds, vec![0, 5], "non-UTF-8-boundary facets must be ignored");

    let nasty = "*[~~`".repeat(4_000);
    let doc = DocumentBuffer::from_blocks(vec![BlockData::text(nasty)]);
    let started = Instant::now();
    let _ = extract_common_publish_doc(&doc.snapshot(), None, "Bench");
    assert!(
        started.elapsed() < Duration::from_millis(250),
        "20k unclosed inline delimiters must parse in linear time (took {:?})",
        started.elapsed()
    );

    let url = Url::parse("https://sync.example.org/1.5/1/storage/bookmarks").expect("url");
    let bad_creds = HawkCredentials {
        id: "abc\", mac=\"forged",
        key: "secret",
    };
    assert!(
        build_hawk_header("GET", &url, bad_creds, 1_700_000_000, "abc123").is_err(),
        "build_hawk_header must reject quotes in creds.id"
    );

    let bad_svg = br#"<?xml version="1.0"?><!DOCTYPE svg [ <!ENTITY xxe SYSTEM "file:///etc/passwd"> ]><svg width="10" height="10"></svg>"#;
    assert!(
        validate_image_bytes(std::path::Path::new("xxe.svg"), bad_svg).is_err(),
        "SVG with bracketed <!DOCTYPE [ <!ENTITY ...> ]> must be rejected"
    );
}

#[tokio::test]
async fn int11_firefox_sync_404_crypto_keys_fails_clearly() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base = format!("http://{addr}");
    let base_bg = base.clone();

    let server = spawn_mock_http(listener, 8, move |first| {
        if first.contains("/oauth/token") {
            ("200 OK", json!({ "access_token": "tok123" }).to_string())
        } else if first.contains("/token/1.0/sync/1.5") {
            (
                "200 OK",
                json!({
                    "id": "hawk-id",
                    "key": "hawk-key",
                    "api_endpoint": format!("{base_bg}/storage_root")
                })
                .to_string(),
            )
        } else if first.contains("/storage/crypto/keys") {
            ("404 Not Found", "not found".to_owned())
        } else {
            ("404 Not Found", "{}".to_owned())
        }
    });

    let mut creds = FirefoxSyncCredentials {
        email: Some("u@example.org".into()),
        refresh_token: "rt".into(),
        kid: "kid1".into(),
        k_b64: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA==".into(),
        last_bookmarks_modified: None,
        last_history_modified: None,
        endpoints: SyncEndpoints {
            authorization_url: format!("{base}/oauth/auth"),
            token_url: format!("{base}/oauth/token"),
            revocation_url: format!("{base}/oauth/destroy"),
            profile_url: format!("{base}/profile"),
            tokenserver_url: format!("{base}/token/1.0/sync/1.5"),
            client_id: "client".into(),
            redirect_uri: "http://127.0.0.1:0/cb".into(),
            endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
        },
    };
    let client = reqwest::Client::new();
    let err = sync_cloud_collections(&client, &mut creds)
        .await
        .expect_err("404 on /storage/crypto/keys must fail clearly");
    server.abort();
    assert!(
        !err.to_string().contains("invalid crypto/keys BSO JSON"),
        "404 on /storage/crypto/keys must return a clear missing-keys error, not JSON parse error: {err}"
    );
}

#[tokio::test]
async fn int13_scan_publications_caps_icon_blob_downloads() {
    struct ManyPubsRpc {
        icon_fetches: Arc<AtomicUsize>,
    }
    impl AtprotoRpc for ManyPubsRpc {
        fn did(&self) -> &str {
            "did:plc:manypubs"
        }
        fn pds_url(&self) -> &str {
            "https://pds.example"
        }
        async fn list_records(
            &mut self,
            collection: &str,
            _limit: u32,
            cursor: Option<&str>,
        ) -> Result<RecordListPage, folio_integrations::IntegrationError> {
            if collection != "site.standard.publication" || cursor.is_some() {
                return Ok(RecordListPage {
                    records: Vec::new(),
                    cursor: None,
                });
            }
            let recs = (0..150)
                .map(|i| ListedRecord {
                    uri: format!("at://did:plc:manypubs/site.standard.publication/r{i:03}"),
                    cid: format!("cid{i}"),
                    value: json!({
                        "name": format!("Pub {i:03}"),
                        "url": format!("https://pub{i}.example.org"),
                        "icon": { "$type": "blob", "ref": { "$link": format!("bafyicon{i:03}") } }
                    }),
                })
                .collect();
            Ok(RecordListPage {
                records: recs,
                cursor: None,
            })
        }
        async fn get_blob(
            &mut self,
            _cid: &str,
        ) -> Result<Vec<u8>, folio_integrations::IntegrationError> {
            self.icon_fetches.fetch_add(1, Ordering::Relaxed);
            Err(folio_integrations::IntegrationError::Http("skip".into()))
        }
        async fn upload_blob(
            &mut self,
            _bytes: Vec<u8>,
            _mime: &str,
        ) -> Result<BlobRef, folio_integrations::IntegrationError> {
            unreachable!()
        }
        async fn create_record(
            &mut self,
            _collection: &str,
            _rkey: Option<&str>,
            _record: Value,
        ) -> Result<folio_integrations::atproto::RecordWriteReceipt, folio_integrations::IntegrationError>
        {
            unreachable!()
        }
        async fn put_record(
            &mut self,
            _collection: &str,
            _rkey: &str,
            _record: Value,
        ) -> Result<folio_integrations::atproto::RecordWriteReceipt, folio_integrations::IntegrationError>
        {
            unreachable!()
        }
    }

    let fetches = Arc::new(AtomicUsize::new(0));
    let mut rpc = ManyPubsRpc {
        icon_fetches: Arc::clone(&fetches),
    };
    let pubs: Vec<ScannedPublication> = scan_publications(&mut rpc).await.expect("scan");
    assert_eq!(pubs.len(), 150);
    assert!(
        fetches.load(Ordering::Relaxed) <= 100,
        "scan_publications must cap publication icon blob downloads to <= 100 (got {})",
        fetches.load(Ordering::Relaxed)
    );
}
