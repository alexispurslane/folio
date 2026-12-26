//! End-to-end verification of Direct Mozilla Firefox Sync 1.5 cloud auth/crypto
//! (migrated onto `folio_integrations::firefox_sync` + `folio_integrations::oauth`),
//! URL noise filtering, permanent append-only SQLite archive, manual Forget URL/domain
//! controls, bookmark/frecency/cited ranking boosts, and 100,000-URL search latency.

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use aws_lc_rs::agreement::{self, ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey};
use aws_lc_rs::digest::{self, SHA256};
use aws_lc_rs::rand::SystemRandom;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use folio_cite::{
    BookmarkCitation, CitationKind, CitationSearchIndex, CitationStore, LibraryFilter,
    RawFirefoxBookmark, RawHistoryEntry, SourceKind, normalize_favicon_to_png,
    should_index_history_entry,
};
use folio_integrations::firefox_sync::{
    FirefoxSyncCredentials, HawkCredentials, KeyBundle, PendingFxAuth, SyncEndpoints,
    build_hawk_header, decrypt_keys_jwe, encrypt_keys_jwe_for_test, exchange_code_for_credentials,
    parse_oauth_redirect_input, revoke_refresh_token, sync_cloud_collections,
};
use folio_integrations::oauth::{OAuthRedirectInput, parse_oauth_redirect};
use proptest::prelude::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

#[test]
fn filters_redirects_untitled_stubs_search_engines_and_local_noise_while_keeping_real_articles() {
    assert!(should_index_history_entry(
        "https://arxiv.org/abs/2401.12345",
        "Optimal Line Breaking Revisited",
        false,
        &[1]
    ));
    assert!(should_index_history_entry(
        "https://scholar.google.com/citations?user=abc",
        "Donald Knuth - Google Scholar",
        false,
        &[2]
    ));
    assert!(should_index_history_entry(
        "https://docs.rs/ropey/latest/ropey/",
        "ropey - Rust",
        false,
        &[1]
    ));

    assert!(!should_index_history_entry(
        "https://example.org/hidden",
        "Hidden Page",
        true,
        &[1]
    ));
    assert!(!should_index_history_entry(
        "https://t.co/shortlink",
        "Short Link",
        false,
        &[5, 6]
    ));

    assert!(!should_index_history_entry(
        "https://example.org/page",
        "",
        false,
        &[1]
    ));
    assert!(!should_index_history_entry(
        "https://example.org/page",
        "https://example.org/page",
        false,
        &[1]
    ));
    assert!(!should_index_history_entry(
        "https://example.org/page",
        "Just a moment...",
        false,
        &[1]
    ));

    assert!(!should_index_history_entry(
        "https://www.google.com/search?q=knuth+plass",
        "knuth plass - Google Search",
        false,
        &[1]
    ));
    assert!(!should_index_history_entry(
        "https://duckduckgo.com/?q=rust+iced",
        "rust iced at DuckDuckGo",
        false,
        &[1]
    ));
    assert!(!should_index_history_entry(
        "https://kagi.com/search?q=firefox+sync",
        "firefox sync - Kagi Search",
        false,
        &[1]
    ));

    assert!(!should_index_history_entry(
        "http://localhost:3000/dashboard",
        "Dev Dashboard",
        false,
        &[1]
    ));
    assert!(!should_index_history_entry(
        "https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=xyz",
        "Mozilla Accounts",
        false,
        &[1]
    ));
}

#[test]
fn ecdh_es_a256gcm_keys_jwe_and_aes_cbc_hmac_bso_round_trip_and_reject_tampering() {
    let pending = PendingFxAuth::begin(SyncEndpoints::default()).expect("begin auth");
    let parsed_url = Url::parse(&pending.auth_url).expect("valid auth url");
    let keys_jwk = parsed_url
        .query_pairs()
        .find(|(k, _)| k == "keys_jwk")
        .map(|(_, v)| v.into_owned())
        .expect("keys_jwk present");

    let k_raw: Vec<u8> = (0u8..64u8).collect();
    let k_b64 = B64_URL.encode(&k_raw);
    let kid = "1700000000-test-kid";

    let jwe = encrypt_keys_jwe_for_test(&keys_jwk, kid, &k_b64).expect("encrypt keys_jwe");
    let priv_key = pending.take_private_key().expect("take key");
    let unwrapped = decrypt_keys_jwe(&jwe, priv_key).expect("decrypt keys_jwe");
    assert_eq!(unwrapped.kid, kid);
    assert_eq!(unwrapped.k_b64, k_b64);

    let bundle = KeyBundle::from_scoped_key_b64(&unwrapped.k_b64).expect("key bundle");
    let plaintext = br#"{"id":"abc","histUri":"https://example.org/essay","title":"Essay"}"#;
    let encrypted = bundle.encrypt_bso_payload(plaintext).expect("encrypt BSO");
    let decrypted = bundle.decrypt_bso_payload(&encrypted).expect("decrypt BSO");
    assert_eq!(decrypted, plaintext);

    let tampered = encrypted.replacen("\"hmac\":\"", "\"hmac\":\"00", 1);
    assert!(bundle.decrypt_bso_payload(&tampered).is_err());

    let target = Url::parse("https://sync.example.org/1.5/42/storage/history?full=1").unwrap();
    let hawk = build_hawk_header(
        "GET",
        &target,
        HawkCredentials {
            id: "id123",
            key: "secret-key",
        },
        1_700_000_000,
        "a1b2c3",
    )
    .expect("hawk header");
    assert!(hawk.starts_with("Hawk id=\"id123\", ts=\"1700000000\", nonce=\"a1b2c3\", mac=\""));

    let (code, state) = parse_oauth_redirect_input(
        "https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=abc123&state=st9",
    )
    .unwrap();
    assert_eq!(code, "abc123");
    assert_eq!(state.as_deref(), Some("st9"));
    let (bare, bare_st) = parse_oauth_redirect_input("raw-code-456").unwrap();
    assert_eq!(bare, "raw-code-456");
    assert!(bare_st.is_none());
}

#[test]
fn firefox_sync_credentials_persist_atomically_with_0600_mode_and_delete() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("firefox_sync_account.json");
    assert!(FirefoxSyncCredentials::load(&path).unwrap().is_none());

    let creds = FirefoxSyncCredentials {
        email: Some("writer@example.org".into()),
        refresh_token: "rt-secret".into(),
        kid: "1700000000-kid".into(),
        k_b64: B64_URL.encode(vec![7u8; 64]),
        last_history_modified: Some(1_700_000_300.75),
        last_bookmarks_modified: Some(1_700_000_200.25),
        endpoints: SyncEndpoints::default(),
    };
    creds.save(&path).expect("save credentials");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let loaded = FirefoxSyncCredentials::load(&path)
        .expect("load credentials")
        .expect("present");
    assert_eq!(loaded.email, creds.email);
    assert_eq!(loaded.refresh_token, creds.refresh_token);
    assert_eq!(loaded.kid, creds.kid);
    assert_eq!(loaded.k_b64, creds.k_b64);

    FirefoxSyncCredentials::delete(&path).expect("delete credentials");
    assert!(FirefoxSyncCredentials::load(&path).unwrap().is_none());
}

#[test]
fn permanent_archive_never_deletes_expired_history_and_enforces_forget_url_and_domain() {
    let mut store = CitationStore::open_in_memory().expect("in-memory store");

    let batch1 = vec![
        RawHistoryEntry {
            url: "https://tug.org/knuth-plass".into(),
            title: "Breaking Paragraphs into Lines".into(),
            visit_count: 5,
            last_visit_secs: 1_700_000_000,
            frecency: 500,
            hidden: false,
            visit_types: vec![1],
        },
        RawHistoryEntry {
            url: "https://noisy.example.com/post-1".into(),
            title: "Noisy Post One".into(),
            visit_count: 2,
            last_visit_secs: 1_700_000_000,
            frecency: 200,
            hidden: false,
            visit_types: vec![1],
        },
        RawHistoryEntry {
            url: "https://sub.noisy.example.com/post-2".into(),
            title: "Subdomain Noisy Post".into(),
            visit_count: 2,
            last_visit_secs: 1_700_000_000,
            frecency: 200,
            hidden: false,
            visit_types: vec![1],
        },
        RawHistoryEntry {
            url: "https://www.google.com/search?q=ignore+me".into(),
            title: "ignore me - Google Search".into(),
            visit_count: 1,
            last_visit_secs: 1_700_000_000,
            frecency: 100,
            hidden: false,
            visit_types: vec![1],
        },
    ];
    let st1 = store
        .upsert_history_entries(&batch1)
        .expect("upsert batch1");
    assert_eq!(st1.inserted, 3);
    assert_eq!(st1.skipped_filtered, 1);

    let batch2 = vec![RawHistoryEntry {
        url: "https://typographica.org/review".into(),
        title: "Typography Review".into(),
        visit_count: 1,
        last_visit_secs: 1_700_100_000,
        frecency: 100,
        hidden: false,
        visit_types: vec![1],
    }];
    store
        .upsert_history_entries(&batch2)
        .expect("upsert batch2");
    let all = store.list_all_with_usage().expect("list all");
    assert!(all.iter().any(|e| e.url == "https://tug.org/knuth-plass"));
    assert!(
        all.iter()
            .any(|e| e.url == "https://typographica.org/review")
    );

    store
        .upsert_firefox_bookmarks(&[RawFirefoxBookmark {
            title: "Knuth-Plass Paper".into(),
            url: "https://tug.org/knuth-plass".into(),
            folder: "Typography".into(),
            tags: vec!["classic".into()],
            date_added_secs: 1_700_000_000,
        }])
        .expect("upsert bookmark");
    let merged = store
        .list_all_with_usage()
        .unwrap()
        .into_iter()
        .find(|e| e.url == "https://tug.org/knuth-plass")
        .expect("merged entry");
    assert!(merged.is_bookmark);
    assert_eq!(merged.source, SourceKind::Both);
    assert_eq!(merged.visit_count, 5);

    let removed_url = store.forget_url("https://typographica.org/review").unwrap();
    assert_eq!(removed_url, 1);
    let st_re = store.upsert_history_entries(&batch2).unwrap();
    assert_eq!(st_re.inserted, 0);
    assert_eq!(st_re.skipped_ignored, 1);

    let removed_dom = store
        .forget_domain("https://noisy.example.com/post-1")
        .unwrap();
    assert_eq!(removed_dom, 2);
    let st_dom = store.upsert_history_entries(&batch1).unwrap();
    assert_eq!(st_dom.inserted, 0);
    assert_eq!(st_dom.skipped_ignored, 2);
    assert!(
        store
            .list_all_with_usage()
            .unwrap()
            .iter()
            .all(|e| !e.url.contains("noisy.example.com"))
    );
}

#[test]
fn search_index_boosts_cited_and_bookmarked_items_and_scales_to_100k_urls() {
    let mut entries = Vec::with_capacity(100_003);
    for i in 0..100_000usize {
        entries.push(BookmarkCitation {
            id: i as i64,
            cite_key: format!("hist-{i}"),
            title: format!("Archived Reading Note {i} about Systems"),
            url: format!("https://reading{i}.example.org/note/{i}"),
            folder: String::new(),
            firefox_tags: Vec::new(),
            authors: Vec::new(),
            date: None,
            publisher: None,
            doi: None,
            entry_type: CitationKind::Webpage,
            container_title: None,
            volume: None,
            issue: None,
            pages: None,
            accessed_at: "2026-12-08".into(),
            enriched: false,
            used_in_docs: Vec::new(),
            is_bookmark: false,
            visit_count: 1,
            last_visit_secs: 1_700_000_000,
            frecency: 50,
            source: SourceKind::History,
        });
    }
    entries.push(BookmarkCitation {
        id: 200_001,
        cite_key: "hist-typography".into(),
        title: "Kerning Pair Geometry Guide".into(),
        url: "https://a.example.org/kerning".into(),
        folder: String::new(),
        firefox_tags: Vec::new(),
        authors: Vec::new(),
        date: None,
        publisher: None,
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: false,
        used_in_docs: Vec::new(),
        is_bookmark: false,
        visit_count: 1,
        last_visit_secs: 1_700_000_000,
        frecency: 50,
        source: SourceKind::History,
    });
    entries.push(BookmarkCitation {
        id: 200_002,
        cite_key: "bm-typography".into(),
        title: "Kerning Pair Geometry Guide".into(),
        url: "https://b.example.org/kerning".into(),
        folder: "Type".into(),
        firefox_tags: Vec::new(),
        authors: Vec::new(),
        date: None,
        publisher: None,
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: false,
        used_in_docs: Vec::new(),
        is_bookmark: true,
        visit_count: 2,
        last_visit_secs: 1_700_000_000,
        frecency: 250,
        source: SourceKind::Both,
    });
    entries.push(BookmarkCitation {
        id: 200_003,
        cite_key: "cited-typography".into(),
        title: "Kerning Pair Geometry Guide".into(),
        url: "https://c.example.org/kerning".into(),
        folder: "Type".into(),
        firefox_tags: Vec::new(),
        authors: Vec::new(),
        date: None,
        publisher: None,
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: false,
        used_in_docs: vec!["thesis.md".into()],
        is_bookmark: true,
        visit_count: 8,
        last_visit_secs: 1_700_000_000,
        frecency: 900,
        source: SourceKind::Both,
    });

    let index = CitationSearchIndex::build(entries);
    assert_eq!(index.len(), 100_003);
    assert_eq!(index.bookmarks_count(), 2);

    let t0 = Instant::now();
    let hits = index.search("kerning pair geometry", 5);
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(hits[0].cite_key, "cited-typography");
    assert_eq!(hits[1].cite_key, "bm-typography");
    assert_eq!(hits[2].cite_key, "hist-typography");

    let bm_only = index.search_filtered("kerning", LibraryFilter::Bookmarks, 5);
    assert_eq!(bm_only.len(), 2);
    assert!(bm_only.iter().all(|h| h.is_bookmark));

    let budget_ms = if cfg!(debug_assertions) { 120.0 } else { 8.0 };
    assert!(
        elapsed_ms < budget_ms,
        "100k-URL search took {elapsed_ms:.2}ms (budget < {budget_ms:.1}ms)"
    );
}

struct MockSyncContext {
    kid: String,
    jwe: String,
    server_base: String,
    crypto_keys_payload: String,
    bm_bsos_json: String,
    hist_bsos_json: String,
    destroy_calls: Arc<AtomicUsize>,
}

fn handle_mock_sync_request(
    path: &str,
    req_str: &str,
    ctx: &MockSyncContext,
) -> (&'static str, &'static str, String) {
    if path == "/v1/token" {
        let body = if req_str.contains("authorization_code") {
            serde_json::json!({
                "access_token": "tok-initial",
                "refresh_token": "rt-mock-1",
                "keys_jwe": ctx.jwe,
                "expires_in": 3600
            })
        } else {
            serde_json::json!({
                "access_token": "tok-refreshed",
                "expires_in": 3600
            })
        };
        return ("200 OK", "", body.to_string());
    }
    if path == "/v1/profile" {
        return (
            "200 OK",
            "",
            serde_json::json!({ "email": "writer@example.org" }).to_string(),
        );
    }
    if path == "/1.0/sync/1.5" {
        assert!(
            req_str
                .to_ascii_lowercase()
                .contains(&format!("x-keyid: {}", ctx.kid)),
            "Token Server request missing X-KeyID header:\n{req_str}"
        );
        assert!(
            req_str
                .to_ascii_lowercase()
                .contains("authorization: bearer tok-refreshed"),
            "Token Server request must present refreshed FxA Bearer token:\n{req_str}"
        );
        return (
            "200 OK",
            "",
            serde_json::json!({
                "id": "hawk-id-1",
                "key": "hawk-secret-1",
                "api_endpoint": format!("{}/1.5/99", ctx.server_base),
                "uid": 99,
                "duration": 300
            })
            .to_string(),
        );
    }
    if path == "/1.5/99/storage/crypto/keys" {
        assert!(
            req_str
                .to_ascii_lowercase()
                .contains("authorization: hawk id=\"hawk-id-1\"")
        );
        return (
            "200 OK",
            "X-Weave-Timestamp: 1700000100.50\r\n",
            serde_json::json!({ "id": "keys", "payload": ctx.crypto_keys_payload }).to_string(),
        );
    }
    if path == "/v1/destroy" {
        ctx.destroy_calls.fetch_add(1, Ordering::SeqCst);
        return ("200 OK", "", "{}".into());
    }
    if path.starts_with("/1.5/99/storage/bookmarks") {
        assert!(
            req_str
                .to_ascii_lowercase()
                .contains("authorization: hawk id=\"hawk-id-1\"")
        );
        return (
            "200 OK",
            "X-Weave-Timestamp: 1700000200.25\r\nX-Weave-Next-Offset:   \r\n",
            ctx.bm_bsos_json.clone(),
        );
    }
    if path.starts_with("/1.5/99/storage/history") {
        assert!(
            req_str
                .to_ascii_lowercase()
                .contains("authorization: hawk id=\"hawk-id-1\"")
        );
        return (
            "200 OK",
            "X-Weave-Timestamp: 1700000300.75\r\n",
            ctx.hist_bsos_json.clone(),
        );
    }
    ("404 Not Found", "", "{}".into())
}

fn build_mock_sync_bso_fixtures(bulk: &KeyBundle) -> (String, String) {
    let enc = |val: serde_json::Value| bulk.encrypt_bso_payload(val.to_string().as_bytes()).unwrap();
    let hist_bsos_json = serde_json::json!([
        {
            "id": "h1",
            "payload": enc(serde_json::json!({
                "id": "h1",
                "histUri": "https://press.stripe.com/the-making-of-prince-of-persia",
                "title": "The Making of Prince of Persia",
                "visits": [{ "date": 1_700_000_000_000_000i64, "type": 1 }]
            }))
        },
        {
            "id": "h2",
            "payload": enc(serde_json::json!({
                "id": "h2",
                "deleted": true,
                "histUri": "https://deleted.example.org/gone",
                "title": "Deleted",
                "visits": [{ "date": 1_700_000_000_000_000i64, "type": 1 }]
            }))
        },
        {
            "id": "h3",
            "payload": enc(serde_json::json!({ "id": "h3", "histUri": "", "title": "Empty" }))
        },
    ])
    .to_string();

    let bm_bsos_json = serde_json::json!([
        {
            "id": "b1",
            "payload": enc(serde_json::json!({
                "id": "b1",
                "type": "bookmark",
                "bmkUri": "https://tug.org/pracjourn/",
                "title": "The PracTeX Journal",
                "parentName": "Typography",
                "tags": ["tex"],
                "dateAdded": 1_700_000_000_000i64
            }))
        },
        {
            "id": "b2",
            "payload": enc(serde_json::json!({
                "id": "b2",
                "type": "bookmark",
                "bmkUri": "http://example.org/sec-ts",
                "title": "Seconds Timestamp",
                "parentName": "Bookmarks Menu",
                "tags": [],
                "dateAdded": 1_700_000_000i64
            }))
        },
        {
            "id": "b3",
            "payload": enc(serde_json::json!({
                "id": "b3",
                "type": "bookmark",
                "bmkUri": "https://example.org/boundary-ts",
                "title": "Boundary Timestamp",
                "parentName": "",
                "tags": [],
                "dateAdded": 1_000_000_000_000i64
            }))
        },
        {
            "id": "b4",
            "payload": enc(serde_json::json!({
                "id": "b4",
                "deleted": true,
                "type": "bookmark",
                "bmkUri": "https://example.org/deleted",
                "title": "Deleted"
            }))
        },
        {
            "id": "b5",
            "payload": enc(serde_json::json!({
                "id": "b5",
                "type": "folder",
                "bmkUri": "https://example.org/folder",
                "title": "Folder"
            }))
        },
        {
            "id": "b6",
            "payload": enc(serde_json::json!({ "id": "b6", "type": "bookmark", "bmkUri": "", "title": "Empty" }))
        },
        {
            "id": "b7",
            "payload": enc(serde_json::json!({
                "id": "b7",
                "type": "bookmark",
                "bmkUri": "javascript:alert(1)",
                "title": "Bad Scheme"
            }))
        },
    ])
    .to_string();

    (bm_bsos_json, hist_bsos_json)
}

#[tokio::test]
async fn end_to_end_mock_firefox_sync_15_protocol_auth_tokenserver_hawk_and_bso_decrypt() {
    let k_sync_raw: Vec<u8> = (10u8..74u8).collect();
    let k_sync_b64 = B64_URL.encode(&k_sync_raw);
    let kid = "1700000000-mock-kid";
    let k_sync = KeyBundle::from_scoped_key_b64(&k_sync_b64).unwrap();

    let bulk_enc = [0x42u8; 32];
    let bulk_hmac = [0x99u8; 32];
    let bulk = KeyBundle {
        enc_key: bulk_enc,
        hmac_key: bulk_hmac,
    };

    let crypto_keys_payload = k_sync
        .encrypt_bso_payload(
            serde_json::json!({
                "id": "keys",
                "collection": "crypto",
                "default": [B64_STD.encode(bulk_enc), B64_STD.encode(bulk_hmac)],
                "collections": {}
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();

    let (bm_bsos_json, hist_bsos_json) = build_mock_sync_bso_fixtures(&bulk);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let endpoints = SyncEndpoints {
        authorization_url: format!("{base}/authorization"),
        token_url: format!("{base}/v1/token"),
        revocation_url: format!("{base}/v1/destroy"),
        profile_url: format!("{base}/v1/profile"),
        tokenserver_url: format!("{base}/1.0/sync/1.5"),
        client_id: "a2270f727f45f648".into(),
        redirect_uri: format!("{base}/oauth/success"),
        endpoint_policy: folio_integrations::EndpointPolicy::LoopbackHttpForTests,
    };

    let pending = PendingFxAuth::begin(endpoints.clone()).unwrap();
    let auth_url = Url::parse(&pending.auth_url).unwrap();
    let keys_jwk = auth_url
        .query_pairs()
        .find(|(k, _)| k == "keys_jwk")
        .unwrap()
        .1
        .into_owned();
    let jwe = encrypt_keys_jwe_for_test(&keys_jwk, kid, &k_sync_b64).unwrap();
    let expected_state = pending.state.clone();

    let destroy_calls = Arc::new(AtomicUsize::new(0));
    let mock_ctx = MockSyncContext {
        kid: kid.to_owned(),
        jwe,
        server_base: base.clone(),
        crypto_keys_payload,
        bm_bsos_json,
        hist_bsos_json,
        destroy_calls: Arc::clone(&destroy_calls),
    };
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = vec![0u8; 8192];
            let Ok(n) = sock.read(&mut req_buf).await else {
                continue;
            };
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let first_line = req_str.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");

            let (status, extra_headers, body) = handle_mock_sync_request(path, &req_str, &mock_ctx);

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let client = reqwest::Client::new();
    let redirect = format!("{base}/oauth/success?code=auth-code-99&state={expected_state}");
    let mut creds = exchange_code_for_credentials(&client, &pending, &redirect)
        .await
        .expect("exchange code");
    assert_eq!(creds.email.as_deref(), Some("writer@example.org"));
    assert_eq!(creds.kid, kid);

    let batch = sync_cloud_collections(&client, &mut creds)
        .await
        .expect("sync cloud collections");
    assert_eq!(batch.bookmarks.len(), 3);
    assert_eq!(batch.bookmarks[0].title, "The PracTeX Journal");
    assert_eq!(batch.bookmarks[0].folder, "Typography");
    assert_eq!(batch.bookmarks[0].date_added_secs, 1_700_000_000);
    assert_eq!(batch.bookmarks[1].date_added_secs, 1_700_000_000);
    assert_eq!(batch.bookmarks[2].date_added_secs, 1_000_000_000_000);
    assert_eq!(batch.history.len(), 1);
    assert_eq!(batch.history[0].title, "The Making of Prince of Persia");
    assert_eq!(batch.history[0].last_visit_secs, 1_700_000_000);
    assert_eq!(creds.last_bookmarks_modified, Some(1_700_000_200.25));
    assert_eq!(creds.last_history_modified, Some(1_700_000_300.75));

    revoke_refresh_token(&client, &creds)
        .await
        .expect("revoke refresh token");
    assert_eq!(destroy_calls.load(Ordering::SeqCst), 1);
    server.abort();
}

#[test]
fn firefox_sync_crypto_kdf_validation_default_path_and_debug_redaction() {
    // 1. default_path points to .../folio/firefox_sync_account.json
    let def_path = FirefoxSyncCredentials::default_path().expect("default path");
    assert_eq!(
        def_path.file_name().and_then(|s| s.to_str()),
        Some("firefox_sync_account.json")
    );
    assert_eq!(
        def_path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str()),
        Some("folio")
    );

    // 2. Debug redaction outputs struct summaries without leaking raw secrets
    let pending = PendingFxAuth::begin(SyncEndpoints::default()).expect("begin");
    let pending_dbg = format!("{pending:?}");
    assert!(pending_dbg.contains("PendingFxAuth"));
    assert!(!pending_dbg.contains(&pending.code_verifier));

    let creds = FirefoxSyncCredentials {
        refresh_token: "super-secret-refresh".into(),
        kid: "kid-1".into(),
        k_b64: "super-secret-k-sync".into(),
        email: Some("a@b.com".into()),
        endpoints: SyncEndpoints::default(),
        last_bookmarks_modified: None,
        last_history_modified: None,
    };
    let creds_dbg = format!("{creds:?}");
    assert!(creds_dbg.contains("[REDACTED]"));
    assert!(!creds_dbg.contains("super-secret-refresh"));
    assert!(!creds_dbg.contains("super-secret-k-sync"));

    let key_bundle = KeyBundle {
        enc_key: [0x11; 32],
        hmac_key: [0x22; 32],
    };
    let kb_dbg = format!("{key_bundle:?}");
    assert!(kb_dbg.contains("[REDACTED]"));

    let hawk = HawkCredentials {
        id: "hawk-id",
        key: "super-secret-hawk-key",
    };
    let hawk_dbg = format!("{hawk:?}");
    assert!(hawk_dbg.contains("[REDACTED]"));
    assert!(!hawk_dbg.contains("super-secret-hawk-key"));

    // 3. KeyBundle::from_bulk_pair and decrypt_bso_payload validation guards
    let good_32 = B64_STD.encode([0xAAu8; 32]);
    let bad_16 = B64_STD.encode([0xBBu8; 16]);
    assert!(KeyBundle::from_bulk_pair(&bad_16, &good_32).is_err());
    assert!(KeyBundle::from_bulk_pair(&good_32, &bad_16).is_err());
    let empty_ct_env = serde_json::json!({
        "ciphertext": B64_STD.encode([]),
        "IV": B64_STD.encode([0u8; 16]),
        "hmac": hex::encode([0u8; 32])
    })
    .to_string();
    assert!(key_bundle.decrypt_bso_payload(&empty_ct_env).is_err());
    let short_iv_env = serde_json::json!({
        "ciphertext": B64_STD.encode([1u8; 16]),
        "IV": B64_STD.encode([0u8; 8]),
        "hmac": hex::encode([0u8; 32])
    })
    .to_string();
    assert!(key_bundle.decrypt_bso_payload(&short_iv_env).is_err());

    // 4. Independent RFC 7518 §4.6.2 Concat KDF JWE test + header alg/enc rejection
    let rng = SystemRandom::new();
    let recipient_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).expect("recipient key");
    let recipient_pub = recipient_priv.compute_public_key().expect("recipient pub");

    let ephem_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).expect("ephem key");
    let ephem_pub = ephem_priv.compute_public_key().expect("ephem pub");
    let ephem_bytes = ephem_pub.as_ref();
    let header_json = serde_json::json!({
        "alg": "ECDH-ES",
        "enc": "A256GCM",
        "epk": {
            "kty": "EC",
            "crv": "P-256",
            "x": B64_URL.encode(&ephem_bytes[1..33]),
            "y": B64_URL.encode(&ephem_bytes[33..65]),
        }
    });
    let protected_b64 = B64_URL.encode(header_json.to_string().as_bytes());
    let cek: [u8; 32] = agreement::agree_ephemeral(
        ephem_priv,
        UnparsedPublicKey::new(&ECDH_P256, recipient_pub.as_ref()),
        (),
        |z| {
            let mut ctx = digest::Context::new(&SHA256);
            ctx.update(&1u32.to_be_bytes());
            ctx.update(z);
            ctx.update(&7u32.to_be_bytes());
            ctx.update(b"A256GCM");
            ctx.update(&0u32.to_be_bytes());
            ctx.update(&0u32.to_be_bytes());
            ctx.update(&256u32.to_be_bytes());
            let mut out = [0u8; 32];
            out.copy_from_slice(ctx.finish().as_ref());
            Ok(out)
        },
    )
    .expect("independent concat kdf");
    let iv = [0x5Au8; 12];
    let mut pt = serde_json::json!({
        "https://identity.mozilla.com/apps/oldsync": {
            "kid": "rfc7518-kid",
            "k": B64_URL.encode([0x33u8; 64]),
        }
    })
    .to_string()
    .into_bytes();
    let sealing = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &cek).expect("cek"));
    let tag = sealing
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(iv),
            Aad::from(protected_b64.as_bytes()),
            &mut pt,
        )
        .expect("seal");
    let jwe = format!(
        "{protected_b64}..{}.{}.{}",
        B64_URL.encode(iv),
        B64_URL.encode(&pt),
        B64_URL.encode(tag.as_ref()),
    );
    let scoped = decrypt_keys_jwe(&jwe, recipient_priv).expect("decrypt independent JWE");
    assert_eq!(scoped.kid, "rfc7518-kid");
    let scoped_dbg = format!("{scoped:?}");
    assert!(scoped_dbg.contains("[REDACTED]"));
    assert!(!scoped_dbg.contains(&scoped.k_b64));

    // Reject wrong alg or wrong enc individually
    for (alg, enc) in [("RSA-OAEP", "A256GCM"), ("ECDH-ES", "A128GCM")] {
        let bad_priv = EphemeralPrivateKey::generate(&ECDH_P256, &rng).expect("key");
        let bad_hdr = B64_URL.encode(
            serde_json::json!({
                "alg": alg,
                "enc": enc,
                "epk": {
                    "kty": "EC",
                    "crv": "P-256",
                    "x": B64_URL.encode(&ephem_bytes[1..33]),
                    "y": B64_URL.encode(&ephem_bytes[33..65]),
                }
            })
            .to_string()
            .as_bytes(),
        );
        let bad_jwe = format!("{bad_hdr}..AAAA.BBBB.CCCC");
        assert!(decrypt_keys_jwe(&bad_jwe, bad_priv).is_err());
    }
}

#[test]
fn normalizes_favicon_png_and_caches_in_citation_store() {
    use image::{ImageBuffer, ImageFormat, Rgba};
    use std::io::Cursor;

    let img = ImageBuffer::from_pixel(48, 48, Rgba([40u8, 120, 220, 255]));
    let mut raw_png = Cursor::new(Vec::new());
    img.write_to(&mut raw_png, ImageFormat::Png).unwrap();
    let normalized = normalize_favicon_to_png(raw_png.get_ref()).expect("normalize png");
    let decoded = image::load_from_memory(&normalized).expect("decode normalized png");
    assert_eq!(decoded.width(), 32);
    assert_eq!(decoded.height(), 32);

    let mut store = CitationStore::open_in_memory().unwrap();
    let favs = vec![("tug.org".to_owned(), normalized)];
    assert_eq!(store.upsert_domain_favicons(&favs).unwrap(), 1);
    let loaded = store.load_all_favicons().unwrap();
    assert!(loaded.contains_key("tug.org"));

    store.forget_domain("tug.org").unwrap();
    assert!(!store.load_all_favicons().unwrap().contains_key("tug.org"));
}

fn handle_retry_mock_request(
    path: &str,
    token_calls: &AtomicUsize,
    jwe: &str,
) -> (&'static str, String) {
    if path == "/v1/token" {
        let attempt = token_calls.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            return (
                "500 Internal Server Error",
                serde_json::json!({ "error": "temporary_failure" }).to_string(),
            );
        }
        return (
            "200 OK",
            serde_json::json!({
                "access_token": "tok-retry",
                "refresh_token": "rt-retry-1",
                "keys_jwe": jwe,
                "expires_in": 3600
            })
            .to_string(),
        );
    }
    if path == "/v1/profile" {
        return (
            "200 OK",
            serde_json::json!({ "email": "retry@example.org" }).to_string(),
        );
    }
    ("404 Not Found", "{}".into())
}

#[tokio::test]
async fn exchange_code_for_credentials_preserves_private_key_across_failed_attempt_for_retry() {
    let k_sync_raw: Vec<u8> = (20u8..84u8).collect();
    let k_sync_b64 = B64_URL.encode(&k_sync_raw);
    let kid = "1700000123-retry-kid";

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let endpoints = SyncEndpoints {
        authorization_url: format!("{base}/authorization"),
        token_url: format!("{base}/v1/token"),
        revocation_url: format!("{base}/v1/destroy"),
        profile_url: format!("{base}/v1/profile"),
        tokenserver_url: format!("{base}/1.0/sync/1.5"),
        client_id: "a2270f727f45f648".into(),
        redirect_uri: format!("{base}/oauth/success"),
        endpoint_policy: folio_integrations::EndpointPolicy::LoopbackHttpForTests,
    };

    let pending = PendingFxAuth::begin(endpoints).expect("begin auth");
    let auth_url = Url::parse(&pending.auth_url).expect("valid auth url");
    let keys_jwk = auth_url
        .query_pairs()
        .find(|(k, _)| k == "keys_jwk")
        .unwrap()
        .1
        .into_owned();
    let jwe = encrypt_keys_jwe_for_test(&keys_jwk, kid, &k_sync_b64).expect("encrypt jwe");
    let expected_state = pending.state.clone();

    let token_calls = Arc::new(AtomicUsize::new(0));
    let token_calls_srv = Arc::clone(&token_calls);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = vec![0u8; 8192];
            let Ok(n) = sock.read(&mut req_buf).await else {
                continue;
            };
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let first_line = req_str.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let (status, body) = handle_retry_mock_request(path, &token_calls_srv, &jwe);
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    // Given a fresh PendingFxAuth session
    assert!(pending.has_private_key());
    let client = reqwest::Client::new();
    let redirect = format!("{base}/oauth/success?code=retry-code&state={expected_state}");

    // When the first token exchange fails with HTTP 500
    assert!(
        exchange_code_for_credentials(&client, &pending, &redirect)
            .await
            .is_err()
    );
    // Then the ephemeral private key remains available for retry
    assert!(pending.has_private_key());
    assert_eq!(token_calls.load(Ordering::SeqCst), 1);

    // When the user retries with a quote-wrapped pasted redirect URL
    let wrapped_redirect = format!("  \"{redirect}\"  ");
    let creds = exchange_code_for_credentials(&client, &pending, &wrapped_redirect)
        .await
        .expect("retry exchange succeeds");
    assert_eq!(creds.kid, kid);
    assert_eq!(creds.k_b64, k_sync_b64);
    assert_eq!(creds.email.as_deref(), Some("retry@example.org"));
    assert!(!pending.has_private_key());
    assert_eq!(token_calls.load(Ordering::SeqCst), 2);

    // And a third attempt fails immediately without sending another HTTP request
    let reused_err = exchange_code_for_credentials(&client, &pending, &redirect)
        .await
        .expect_err("reused session must fail")
        .to_string();
    assert!(
        reused_err.contains("already used"),
        "expected already-used error, got: {reused_err}"
    );
    assert_eq!(token_calls.load(Ordering::SeqCst), 2);

    server.abort();
}

#[test]
fn parse_oauth_redirect_unwraps_whitespace_quotes_and_angle_brackets_while_enforcing_validation() {
    let valid_url =
        "https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=abc_123&state=st-99";
    for candidate in [
        valid_url.to_owned(),
        format!("  \t{valid_url}\n  "),
        format!("\"{valid_url}\""),
        format!("'{valid_url}'"),
        format!("<{valid_url}>"),
        format!("  <\" {valid_url} \">  "),
    ] {
        match parse_oauth_redirect(&candidate).expect("wrapped valid redirect must parse") {
            OAuthRedirectInput::RedirectUrl { code, state, .. } => {
                assert_eq!(code, "abc_123");
                assert_eq!(state, "st-99");
            }
            OAuthRedirectInput::BareCode(other) => {
                panic!("expected RedirectUrl for {candidate}, got BareCode({other})")
            }
        }
    }

    for invalid in [
        format!("\"{valid_url}>"),
        "ftp://accounts.firefox.com/oauth/success?code=abc&state=st".to_owned(),
        "\"javascript://accounts.firefox.com/oauth/success?code=abc&state=st\"".to_owned(),
        "https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=abc".to_owned(),
        "\"https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=abc&state=\"".to_owned(),
        "<https://accounts.firefox.com/oauth/success/a2270f727f45f648?state=st>".to_owned(),
        String::new(),
        "   ".to_owned(),
        "\"\"".to_owned(),
        "<>".to_owned(),
        "''".to_owned(),
    ] {
        assert!(
            parse_oauth_redirect(&invalid).is_err(),
            "expected error for invalid input: {invalid:?}"
        );
    }
}

fn arb_oauth_wrapper() -> impl Strategy<Value = (&'static str, &'static str)> {
    prop_oneof![
        Just(("", "")),
        Just(("\"", "\"")),
        Just(("'", "'")),
        Just(("<", ">")),
        Just(("<\"", "\">")),
        Just((" \"", "\" ")),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_parse_oauth_redirect_strips_balanced_wrappers_and_rejects_invalid_inputs(
        code in "[A-Za-z0-9_-]{4,24}",
        state in "[A-Za-z0-9_-]{4,24}",
        pad_l in "[ \\t\\r\\n]{0,3}",
        pad_r in "[ \\t\\r\\n]{0,3}",
        (open_w, close_w) in arb_oauth_wrapper(),
        bad_scheme in prop_oneof![
            Just("ftp"),
            Just("file"),
            Just("data"),
            Just("javascript"),
        ],
    ) {
        let valid = format!(
            "{pad_l}{open_w}https://accounts.firefox.com/oauth/success/a2270f727f45f648?code={code}&state={state}{close_w}{pad_r}"
        );
        match parse_oauth_redirect(&valid).expect("valid wrapped redirect URL must parse") {
            OAuthRedirectInput::RedirectUrl { code: c, state: s, .. } => {
                prop_assert_eq!(c, code.clone());
                prop_assert_eq!(s, state.clone());
            }
            OAuthRedirectInput::BareCode(other) => {
                prop_assert!(false, "expected RedirectUrl, got BareCode({other})");
            }
        }

        let missing_state = format!(
            "{pad_l}{open_w}https://accounts.firefox.com/oauth/success/a2270f727f45f648?code={code}{close_w}{pad_r}"
        );
        prop_assert!(parse_oauth_redirect(&missing_state).is_err());

        let empty_state = format!(
            "{pad_l}{open_w}https://accounts.firefox.com/oauth/success/a2270f727f45f648?code={code}&state={close_w}{pad_r}"
        );
        prop_assert!(parse_oauth_redirect(&empty_state).is_err());

        let bad_scheme_url = format!(
            "{pad_l}{open_w}{bad_scheme}://accounts.firefox.com/oauth/success/a2270f727f45f648?code={code}&state={state}{close_w}{pad_r}"
        );
        prop_assert!(parse_oauth_redirect(&bad_scheme_url).is_err());

        for custom_base in [
            "folio://oauth/firefox",
            "io.github.alexispurslane:/oauth/callback",
        ] {
            let custom_valid = format!(
                "{pad_l}{open_w}{custom_base}?code={code}&state={state}{close_w}{pad_r}"
            );
            match parse_oauth_redirect(&custom_valid)
                .expect("valid custom-scheme redirect URL must parse")
            {
                OAuthRedirectInput::RedirectUrl { code: c, state: s, .. } => {
                    prop_assert_eq!(c, code.clone());
                    prop_assert_eq!(s, state.clone());
                }
                OAuthRedirectInput::BareCode(other) => {
                    prop_assert!(false, "expected RedirectUrl, got BareCode({other})");
                }
            }
        }
        let blob_url = format!("{pad_l}{open_w}blob:https://example.com/{code}{close_w}{pad_r}");
        prop_assert!(parse_oauth_redirect(&blob_url).is_err());
    }
}

#[tokio::test]
async fn bdd_firefox_sync_custom_scheme_redirect_uri_validates_exchanges_and_rejects_unsafe_schemes()
{
    let custom_endpoints = SyncEndpoints {
        redirect_uri: "folio://oauth/firefox".into(),
        ..SyncEndpoints::default()
    };
    assert!(custom_endpoints.validate().is_ok());

    for bad_redirect in [
        "javascript:alert(1)",
        "javascript://oauth/firefox",
        "data:text/html,hi",
        "file:///etc/passwd",
        "blob:https://example.com/uuid",
        "ftp://oauth/firefox",
        "folio://oauth/firefox?extra=1",
        "folio://oauth/firefox#frag",
        "folio://oauth/firefox with space",
        "folio://oauth/firefox\n",
        "folio:opaque",
        "folio:///oauth/firefox",
    ] {
        let ep = SyncEndpoints {
            redirect_uri: bad_redirect.into(),
            ..SyncEndpoints::default()
        };
        assert!(
            ep.validate().is_err(),
            "expected redirect_uri `{bad_redirect}` to be rejected"
        );
    }

    for field in [
        "authorization_url",
        "token_url",
        "revocation_url",
        "profile_url",
        "tokenserver_url",
    ] {
        let mut ep = SyncEndpoints::default();
        let target = "folio://oauth/firefox".to_owned();
        match field {
            "authorization_url" => ep.authorization_url = target,
            "token_url" => ep.token_url = target,
            "revocation_url" => ep.revocation_url = target,
            "profile_url" => ep.profile_url = target,
            _ => ep.tokenserver_url = target,
        }
        assert!(
            ep.validate().is_err(),
            "expected custom scheme in `{field}` to be rejected"
        );
    }

    let k_sync_b64 = B64_URL.encode(vec![0x33u8; 64]);
    let kid = "1700000999-mobile-kid";
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());

    let endpoints = SyncEndpoints {
        authorization_url: format!("{base}/authorization"),
        token_url: format!("{base}/v1/token"),
        revocation_url: format!("{base}/v1/destroy"),
        profile_url: format!("{base}/v1/profile"),
        tokenserver_url: format!("{base}/1.0/sync/1.5"),
        client_id: "a2270f727f45f648".into(),
        redirect_uri: "folio://oauth/firefox".into(),
        endpoint_policy: folio_integrations::EndpointPolicy::LoopbackHttpForTests,
    };

    let pending = PendingFxAuth::begin(endpoints).expect("begin mobile FxA auth");
    let auth_url = Url::parse(&pending.auth_url).unwrap();
    let encoded_redirect = auth_url
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .map(|(_, v)| v.into_owned());
    assert_eq!(encoded_redirect.as_deref(), Some("folio://oauth/firefox"));
    let keys_jwk = auth_url
        .query_pairs()
        .find(|(k, _)| k == "keys_jwk")
        .unwrap()
        .1
        .into_owned();
    let jwe = encrypt_keys_jwe_for_test(&keys_jwk, kid, &k_sync_b64).unwrap();
    let expected_state = pending.state.clone();

    let token_hits = Arc::new(AtomicUsize::new(0));
    let token_hits_srv = Arc::clone(&token_hits);
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut req_buf = vec![0u8; 8192];
            let Ok(n) = sock.read(&mut req_buf).await else {
                continue;
            };
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let path = req_str
                .lines()
                .next()
                .unwrap_or("")
                .split_whitespace()
                .nth(1)
                .unwrap_or("/");
            let (status, body) = if path == "/v1/token" {
                token_hits_srv.fetch_add(1, Ordering::SeqCst);
                (
                    "200 OK",
                    serde_json::json!({
                        "access_token": "tok-mobile",
                        "refresh_token": "rt-mobile-1",
                        "keys_jwe": jwe,
                        "expires_in": 3600
                    })
                    .to_string(),
                )
            } else if path == "/v1/profile" {
                (
                    "200 OK",
                    serde_json::json!({ "email": "mobile@example.org" }).to_string(),
                )
            } else {
                ("404 Not Found", "{}".into())
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let client = reqwest::Client::new();
    for bad_cb in [
        format!("folio://evil/firefox?code=c1&state={expected_state}"),
        format!("folio:/oauth/firefox?code=c1&state={expected_state}"),
        format!("https://accounts.firefox.com/oauth/success/a2270f727f45f648?code=c1&state={expected_state}"),
        format!("javascript://oauth/firefox?code=c1&state={expected_state}"),
        format!("file:///oauth/firefox?code=c1&state={expected_state}"),
    ] {
        let err = exchange_code_for_credentials(&client, &pending, &bad_cb)
            .await
            .expect_err("mismatched callback must fail");
        assert!(
            matches!(err, folio_integrations::IntegrationError::Auth(_)),
            "expected Auth error for {bad_cb}, got {err:?}"
        );
    }
    assert_eq!(token_hits.load(Ordering::SeqCst), 0);

    let ok_cb = format!("folio://oauth/firefox?code=mobile-code-1&state={expected_state}");
    let creds = exchange_code_for_credentials(&client, &pending, &ok_cb)
        .await
        .expect("custom-scheme callback exchange succeeds");
    assert_eq!(creds.kid, kid);
    assert_eq!(creds.k_b64, k_sync_b64);
    assert_eq!(creds.email.as_deref(), Some("mobile@example.org"));
    assert_eq!(token_hits.load(Ordering::SeqCst), 1);

    server.abort();
}
