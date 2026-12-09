//! End-to-end verification of Direct Mozilla Firefox Sync 1.5 cloud auth/crypto,
//! URL noise filtering, permanent append-only SQLite archive, manual Forget URL/domain
//! controls, bookmark/frecency/cited ranking boosts, and 100,000-URL search latency.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD as B64_STD, URL_SAFE_NO_PAD as B64_URL};
use folio_cite::{
    BookmarkCitation, CitationKind, CitationSearchIndex, CitationStore, KeyBundle, LibraryFilter,
    PendingFxAuth, RawFirefoxBookmark, RawHistoryEntry, SourceKind, SyncEndpoints,
    build_hawk_header, decrypt_keys_jwe, encrypt_keys_jwe_for_test, exchange_code_for_credentials,
    parse_oauth_redirect_input, should_index_history_entry, sync_cloud_collections,
};
use std::time::Instant;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

#[test]
fn filters_redirects_untitled_stubs_search_engines_and_local_noise_while_keeping_real_articles() {
    // Keep genuine research/article pages (including non-search Google subdomains).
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

    // Drop hidden entries and redirect-only visits.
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

    // Drop untitled stubs and bare-URL titles.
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

    // Drop search-engine result pages.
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

    // Drop local dev / OAuth bounce pages.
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

    // Sync 1.5 BSO AES-256-CBC + HMAC-SHA256 round-trip and tamper detection.
    let bundle = KeyBundle::from_scoped_key_b64(&unwrapped.k_b64).expect("key bundle");
    let plaintext = br#"{"id":"abc","histUri":"https://example.org/essay","title":"Essay"}"#;
    let encrypted = bundle.encrypt_bso_payload(plaintext).expect("encrypt BSO");
    let decrypted = bundle.decrypt_bso_payload(&encrypted).expect("decrypt BSO");
    assert_eq!(decrypted, plaintext);

    // Tampering with HMAC must fail cleanly.
    let tampered = encrypted.replacen("\"hmac\":\"", "\"hmac\":\"00", 1);
    assert!(bundle.decrypt_bso_payload(&tampered).is_err());

    // Hawk header deterministic structure check.
    let target = Url::parse("https://sync.example.org/1.5/42/storage/history?full=1").unwrap();
    let hawk = build_hawk_header(
        "GET",
        &target,
        "id123",
        "secret-key",
        1_700_000_000,
        "a1b2c3",
    )
    .expect("hawk header");
    assert!(hawk.starts_with("Hawk id=\"id123\", ts=\"1700000000\", nonce=\"a1b2c3\", mac=\""));

    // Redirect input parsing supports both full URL and bare code.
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
fn permanent_archive_never_deletes_expired_history_and_enforces_forget_url_and_domain() {
    let mut store = CitationStore::open_in_memory().expect("in-memory store");

    // 1. Sync initial history batch (including noise that must be dropped).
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

    // 2. Subsequent sync omits `tug.org/knuth-plass` (simulating 60-day Firefox expiry).
    // Folio's permanent append-only archive MUST keep it!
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

    // 3. Merging a bookmark for an existing history URL upgrades source to `Both` + `is_bookmark = true`.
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

    // 4. Forget URL permanently removes and blocks future re-import.
    let removed_url = store.forget_url("https://typographica.org/review").unwrap();
    assert_eq!(removed_url, 1);
    let st_re = store.upsert_history_entries(&batch2).unwrap();
    assert_eq!(st_re.inserted, 0);
    assert_eq!(st_re.skipped_ignored, 1);

    // 5. Forget domain removes domain + subdomains and blocks future syncs from that site.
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
    // Three identical-title candidates differing only in history vs bookmark vs cited.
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
        used_in_docs: vec!["thesis.folio".into()],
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

    // Library filter splits cleanly.
    let bm_only = index.search_filtered("kerning", LibraryFilter::Bookmarks, 5);
    assert_eq!(bm_only.len(), 2);
    assert!(bm_only.iter().all(|h| h.is_bookmark));

    let budget_ms = if cfg!(debug_assertions) { 120.0 } else { 8.0 };
    assert!(
        elapsed_ms < budget_ms,
        "100k-URL search took {elapsed_ms:.2}ms (budget < {budget_ms:.1}ms)"
    );
}

#[tokio::test]
async fn end_to_end_mock_firefox_sync_15_protocol_auth_tokenserver_hawk_and_bso_decrypt() {
    // Prepare cryptographic material identical to live Mozilla Sync 1.5.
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

    let hist_bso_payload = bulk
        .encrypt_bso_payload(
            serde_json::json!({
                "id": "h1",
                "histUri": "https://press.stripe.com/the-making-of-prince-of-persia",
                "title": "The Making of Prince of Persia",
                "visits": [{ "date": 1700000000000000i64, "type": 1 }]
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();

    let bm_bso_payload = bulk
        .encrypt_bso_payload(
            serde_json::json!({
                "id": "b1",
                "type": "bookmark",
                "bmkUri": "https://tug.org/pracjourn/",
                "title": "The PracTeX Journal",
                "parentName": "Typography",
                "tags": ["tex"],
                "dateAdded": 1700000000000i64
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();

    // Bind ephemeral port 0 mock server implementing FxA OAuth + Token Server + Sync Storage 1.5.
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

    let server_base = base.clone();
    let server = tokio::spawn(async move {
        // Serve 7 sequential requests: token(code), profile, token(refresh), tokenserver,
        // crypto/keys, bookmarks, history.
        for _ in 0..7 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut req_buf = vec![0u8; 8192];
            let n = sock.read(&mut req_buf).await.unwrap();
            let req_str = String::from_utf8_lossy(&req_buf[..n]);
            let first_line = req_str.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");

            let (status, extra_headers, body) = if path == "/v1/token" {
                if req_str.contains("authorization_code") {
                    (
                        "200 OK",
                        "",
                        serde_json::json!({
                            "access_token": "tok-initial",
                            "refresh_token": "rt-mock-1",
                            "keys_jwe": jwe,
                            "expires_in": 3600
                        })
                        .to_string(),
                    )
                } else {
                    (
                        "200 OK",
                        "",
                        serde_json::json!({
                            "access_token": "tok-refreshed",
                            "expires_in": 3600
                        })
                        .to_string(),
                    )
                }
            } else if path == "/v1/profile" {
                (
                    "200 OK",
                    "",
                    serde_json::json!({ "email": "writer@example.org" }).to_string(),
                )
            } else if path == "/1.0/sync/1.5" {
                // Verify modern OAuth X-KeyID header is sent!
                assert!(
                    req_str
                        .to_ascii_lowercase()
                        .contains(&format!("x-keyid: {kid}")),
                    "Token Server request missing X-KeyID header:\n{req_str}"
                );
                (
                    "200 OK",
                    "",
                    serde_json::json!({
                        "id": "hawk-id-1",
                        "key": "hawk-secret-1",
                        "api_endpoint": format!("{server_base}/1.5/99"),
                        "uid": 99,
                        "duration": 300
                    })
                    .to_string(),
                )
            } else if path == "/1.5/99/storage/crypto/keys" {
                assert!(
                    req_str
                        .to_ascii_lowercase()
                        .contains("authorization: hawk id=\"hawk-id-1\"")
                );
                (
                    "200 OK",
                    "X-Weave-Timestamp: 1700000100.50\r\n",
                    serde_json::json!({ "id": "keys", "payload": crypto_keys_payload }).to_string(),
                )
            } else if path.starts_with("/1.5/99/storage/bookmarks") {
                assert!(
                    req_str
                        .to_ascii_lowercase()
                        .contains("authorization: hawk id=\"hawk-id-1\"")
                );
                (
                    "200 OK",
                    "X-Weave-Timestamp: 1700000200.25\r\n",
                    serde_json::json!([{ "id": "b1", "payload": bm_bso_payload }]).to_string(),
                )
            } else if path.starts_with("/1.5/99/storage/history") {
                assert!(
                    req_str
                        .to_ascii_lowercase()
                        .contains("authorization: hawk id=\"hawk-id-1\"")
                );
                (
                    "200 OK",
                    "X-Weave-Timestamp: 1700000300.75\r\n",
                    serde_json::json!([{ "id": "h1", "payload": hist_bso_payload }]).to_string(),
                )
            } else {
                ("404 Not Found", "", "{}".into())
            };

            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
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
    server.await.unwrap();

    assert_eq!(batch.bookmarks.len(), 1);
    assert_eq!(batch.bookmarks[0].title, "The PracTeX Journal");
    assert_eq!(batch.bookmarks[0].folder, "Typography");
    assert_eq!(batch.history.len(), 1);
    assert_eq!(batch.history[0].title, "The Making of Prince of Persia");
    assert_eq!(creds.last_bookmarks_modified, Some(1_700_000_200.25));
    assert_eq!(creds.last_history_modified, Some(1_700_000_300.75));
}

#[test]
fn reads_favicons_wal_safe_normalizes_and_caches_in_citation_store() {
    use folio_cite::{normalize_favicon_to_png, read_firefox_favicons_wal_safe};
    use image::{ImageBuffer, ImageFormat, Rgba};
    use rusqlite::Connection;
    use std::io::Cursor;
    use tempfile::TempDir;

    // Synthesize a 48x48 RGBA PNG icon and verify normalization downscales to <= 32x32 PNG.
    let img = ImageBuffer::from_pixel(48, 48, Rgba([40u8, 120, 220, 255]));
    let mut raw_png = Cursor::new(Vec::new());
    img.write_to(&mut raw_png, ImageFormat::Png).unwrap();
    let normalized = normalize_favicon_to_png(raw_png.get_ref()).expect("normalize png");
    let decoded = image::load_from_memory(&normalized).expect("decode normalized png");
    assert_eq!(decoded.width(), 32);
    assert_eq!(decoded.height(), 32);

    // Build a WAL-mode Firefox favicons.sqlite and read safely while writer is open.
    let dir = TempDir::new().unwrap();
    let fav_path = dir.path().join("favicons.sqlite");
    let conn = Connection::open(&fav_path).unwrap();
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE moz_pages_w_icons (id INTEGER PRIMARY KEY, page_url TEXT);
         CREATE TABLE moz_icons (id INTEGER PRIMARY KEY, icon_url TEXT, width INTEGER, data BLOB);
         CREATE TABLE moz_icons_to_pages (page_id INTEGER, icon_id INTEGER);
         INSERT INTO moz_pages_w_icons VALUES (1, 'https://www.tug.org/pracjourn/');",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO moz_icons VALUES (10, 'https://www.tug.org/favicon.ico', 32, ?1)",
        rusqlite::params![normalized],
    )
    .unwrap();
    conn.execute("INSERT INTO moz_icons_to_pages VALUES (1, 10)", [])
        .unwrap();

    let favs = read_firefox_favicons_wal_safe(&fav_path).expect("wal-safe favicons");
    assert_eq!(favs.len(), 1);
    assert_eq!(favs[0].0, "tug.org");

    let mut store = CitationStore::open_in_memory().unwrap();
    assert_eq!(store.upsert_domain_favicons(&favs).unwrap(), 1);
    let loaded = store.load_all_favicons().unwrap();
    assert!(loaded.contains_key("tug.org"));

    // Forgetting the domain clears its cached favicon too.
    store.forget_domain("tug.org").unwrap();
    assert!(!store.load_all_favicons().unwrap().contains_key("tug.org"));
}
