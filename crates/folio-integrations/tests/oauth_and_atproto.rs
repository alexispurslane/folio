//! Level 2 stateless property-based specifications and Level 1 BDD end-to-end scenarios for
//! `folio-integrations`: shared OAuth 2.0/2.1 core (`oauth`), ATProto OAuth 2.1 (PAR + ES256
//! DPoP + nonce retry + loopback callback), legacy `createSession` (email 2FA + `refreshSession`),
//! `AtprotoClient` XRPC, and `docs/oauth-client-metadata.json`.

use aws_lc_rs::digest::{self, SHA256};
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use folio_integrations::IntegrationError;
use folio_integrations::atproto::types::MAX_ICON_BYTES;
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoAuthOutcome, AtprotoClient, AtprotoClientConfig,
    AtprotoCredentials, AtprotoRpc, DEFAULT_ATPROTO_CLIENT_ID, DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
    DEFAULT_ATPROTO_OAUTH_SCOPE, LegacySessionCredentials, OAuthSessionCredentials,
    complete_atproto_deep_link_oauth, complete_atproto_oauth, create_legacy_session,
    default_atproto_client_id, discover_atproto_oauth_servers_with_policy, resolve_handle_and_pds,
    start_atproto_deep_link_oauth, start_atproto_oauth,
};
use folio_integrations::firefox_sync::{FirefoxSyncCredentials, ScopedSyncKey, SyncEndpoints};
use folio_integrations::oauth::{
    DpopKeyPair, LoopbackCallbackListener, P256PublicJwk, PkceChallenge, delete_secret_json,
    load_secret_json, parse_oauth_redirect_input, save_secret_json,
};
use folio_integrations::{
    EndpointPolicy, ParsedAtprotoOAuthCallback, oauth_callback_matches_redirect_uri,
    parse_atproto_oauth_callback_url,
};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

fn verify_dpop_jwt_independent(
    proof: &str,
    expected_method: &str,
    expected_htu: &str,
    expected_nonce: Option<&str>,
    expected_access_token: Option<&str>,
) -> P256PublicJwk {
    let parts: Vec<&str> = proof.split('.').collect();
    assert_eq!(parts.len(), 3, "DPoP proof must have 3 compact JWS segments");
    let (header_b64, payload_b64, sig_b64) = (parts[0], parts[1], parts[2]);

    let header_bytes = B64_URL.decode(header_b64).expect("base64url header");
    let header: Value = serde_json::from_slice(&header_bytes).expect("header JSON");
    assert_eq!(header["typ"], "dpop+jwt");
    assert_eq!(header["alg"], "ES256");

    let jwk: P256PublicJwk =
        serde_json::from_value(header["jwk"].clone()).expect("header.jwk is P256PublicJwk");
    assert_eq!(jwk.kty, "EC");
    assert_eq!(jwk.crv, "P-256");

    let x = B64_URL.decode(&jwk.x).expect("decode jwk.x");
    let y = B64_URL.decode(&jwk.y).expect("decode jwk.y");
    assert_eq!(x.len(), 32);
    assert_eq!(y.len(), 32);
    let mut sec1 = Vec::with_capacity(65);
    sec1.push(0x04);
    sec1.extend_from_slice(&x);
    sec1.extend_from_slice(&y);

    let sig = B64_URL.decode(sig_b64).expect("decode signature");
    assert_eq!(sig.len(), 64, "ES256 JWS signature must be 64-byte raw r||s");
    let signing_input = format!("{header_b64}.{payload_b64}");
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &sec1)
        .verify(signing_input.as_bytes(), &sig)
        .expect("ES256 DPoP signature must verify against header.jwk");

    let payload_bytes = B64_URL.decode(payload_b64).expect("base64url payload");
    let payload: Value = serde_json::from_slice(&payload_bytes).expect("payload JSON");
    assert_eq!(payload["htm"], expected_method.to_ascii_uppercase());
    assert_eq!(payload["htu"], expected_htu);
    assert!(
        !payload["htu"].as_str().unwrap().contains('?')
            && !payload["htu"].as_str().unwrap().contains('#'),
        "RFC 9449 §4.2: htu must strip query and fragment"
    );
    assert!(
        payload["jti"]
            .as_str()
            .is_some_and(|j| !j.is_empty()),
        "jti must be non-empty"
    );
    let now = chrono::Utc::now().timestamp();
    let iat = payload["iat"].as_i64().expect("numeric iat");
    assert!(
        (now - iat).abs() <= 60,
        "iat ({iat}) must be close to current time ({now})"
    );

    match expected_nonce.filter(|n| !n.is_empty()) {
        Some(n) => assert_eq!(payload["nonce"].as_str(), Some(n)),
        None => assert!(payload.get("nonce").is_none()),
    }

    match expected_access_token {
        Some(tok) => {
            let expected_ath = B64_URL.encode(digest::digest(&SHA256, tok.as_bytes()).as_ref());
            assert_eq!(payload["ath"].as_str(), Some(expected_ath.as_str()));
        }
        None => assert!(payload.get("ath").is_none()),
    }

    jwk
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct TestSecretRecord {
    account: String,
    token: String,
    nonce: Option<String>,
}

// ============================================================================
// Level 2: Stateless Property-Based Specifications
// ============================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn pbt_pkce_challenge_satisfies_rfc7636_s256_and_uniqueness(_seed in 0u64..1000) {
        let a = PkceChallenge::generate().expect("generate pkce A");
        let b = PkceChallenge::generate().expect("generate pkce B");

        prop_assert_eq!(a.code_verifier.len(), 43);
        prop_assert!(!a.code_verifier.contains('='));
        prop_assert_eq!(B64_URL.decode(&a.code_verifier).expect("b64url").len(), 32);

        let expected_challenge = B64_URL.encode(
            digest::digest(&SHA256, a.code_verifier.as_bytes()).as_ref(),
        );
        prop_assert_eq!(a.code_challenge.as_str(), expected_challenge.as_str());

        prop_assert!(!a.state.contains('='));
        prop_assert_eq!(B64_URL.decode(&a.state).expect("state b64url").len(), 16);

        prop_assert_ne!(a.code_verifier.as_str(), b.code_verifier.as_str());
        prop_assert_ne!(a.state.as_str(), b.state.as_str());
    }

    #[test]
    fn pbt_p256_public_jwk_round_trips_sec1_and_rejects_invalid_inputs(
        x in any::<[u8; 32]>(),
        y in any::<[u8; 32]>(),
        bad_prefix in (0u8..=255u8).prop_filter("non-0x04", |&b| b != 0x04),
        bad_len in (0usize..100usize).prop_filter("non-65", |&n| n != 65),
    ) {
        let mut sec1 = [0u8; 65];
        sec1[0] = 0x04;
        sec1[1..33].copy_from_slice(&x);
        sec1[33..65].copy_from_slice(&y);

        let jwk = P256PublicJwk::from_uncompressed_sec1(&sec1).expect("valid SEC1");
        prop_assert_eq!(jwk.kty.as_str(), "EC");
        prop_assert_eq!(jwk.crv.as_str(), "P-256");
        prop_assert_eq!(B64_URL.decode(&jwk.x).expect("decode x"), x.to_vec());
        prop_assert_eq!(B64_URL.decode(&jwk.y).expect("decode y"), y.to_vec());
        prop_assert_eq!(jwk.to_uncompressed_sec1().expect("round-trip sec1"), sec1);

        let mut wrong_kty = jwk.clone();
        wrong_kty.kty = "RSA".into();
        prop_assert!(wrong_kty.to_uncompressed_sec1().is_err());

        let mut wrong_crv = jwk.clone();
        wrong_crv.crv = "P-384".into();
        prop_assert!(wrong_crv.to_uncompressed_sec1().is_err());

        let mut wrong_x = jwk.clone();
        wrong_x.x = B64_URL.encode(&x[..31]);
        prop_assert!(wrong_x.to_uncompressed_sec1().is_err());

        let mut wrong_y = jwk;
        wrong_y.y = B64_URL.encode(&y[..31]);
        prop_assert!(wrong_y.to_uncompressed_sec1().is_err());

        let mut wrong_prefix = sec1;
        wrong_prefix[0] = bad_prefix;
        prop_assert!(P256PublicJwk::from_uncompressed_sec1(&wrong_prefix).is_err());

        let mut wrong_len = vec![0x04u8; bad_len];
        if !wrong_len.is_empty() {
            wrong_len[0] = 0x04;
        }
        prop_assert!(P256PublicJwk::from_uncompressed_sec1(&wrong_len).is_err());
    }

    #[test]
    fn pbt_dpop_proof_verifies_es256_strips_query_fragment_and_persists_pkcs8(
        method in prop_oneof![Just("GET"), Just("POST"), Just("post"), Just("get")],
        path_seg in "[a-z0-9][a-z0-9._-]{0,19}",
        query_val in "[a-zA-Z0-9_-]{0,16}",
        frag_val in "[a-zA-Z0-9_-]{0,12}",
        nonce in prop::option::of("[a-zA-Z0-9._-]{1,24}"),
        access_token in prop::option::of("[a-zA-Z0-9._-]{4,48}"),
    ) {
        let key = DpopKeyPair::generate().expect("generate DPoP key");
        let b64 = key.to_pkcs8_b64();
        let restored = DpopKeyPair::from_pkcs8_b64(&b64).expect("restore PKCS#8");
        prop_assert_eq!(key.public_jwk().expect("jwk"), restored.public_jwk().expect("jwk2"));

        let base_htu = format!("https://pds.example.test/xrpc/{path_seg}");
        let mut full_url = base_htu.clone();
        if !query_val.is_empty() {
            full_url.push_str("?q=");
            full_url.push_str(&query_val);
        }
        if !frag_val.is_empty() {
            full_url.push('#');
            full_url.push_str(&frag_val);
        }

        let proof = restored
            .sign_proof(method, &full_url, nonce.as_deref(), access_token.as_deref())
            .expect("sign proof");
        let embedded_jwk = verify_dpop_jwt_independent(
            &proof,
            method,
            &base_htu,
            nonce.as_deref(),
            access_token.as_deref(),
        );
        prop_assert_eq!(embedded_jwk, key.public_jwk().expect("jwk"));
        prop_assert!(
            restored
                .sign_proof(method, "ftp://pds.example.test/xrpc/a", None, None)
                .is_err()
        );
        prop_assert!(restored.sign_proof("  ", &base_htu, None, None).is_err());
    }

    #[test]
    fn pbt_secret_json_round_trips_atomically_with_0600_mode(
        account in "[a-zA-Z0-9@._ -]{1,32}",
        token in "[a-zA-Z0-9._+/=-]{1,64}",
        nonce in prop::option::of("[a-zA-Z0-9_-]{1,24}"),
    ) {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("nested").join("creds.json");
        prop_assert_eq!(load_secret_json::<TestSecretRecord>(&path).expect("absent"), None);

        let rec = TestSecretRecord { account, token, nonce };
        save_secret_json(&path, &rec).expect("save secret");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            prop_assert_eq!(mode, 0o600);
        }

        let entries: Vec<_> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("readdir")
            .filter_map(Result::ok)
            .collect();
        prop_assert_eq!(entries.len(), 1, "atomic write must leave zero orphan temp files");

        let loaded = load_secret_json::<TestSecretRecord>(&path).expect("load");
        prop_assert_eq!(loaded, Some(rec));

        delete_secret_json(&path).expect("delete");
        delete_secret_json(&path).expect("idempotent delete");
        prop_assert_eq!(load_secret_json::<TestSecretRecord>(&path).expect("gone"), None);
    }

    #[test]
    fn pbt_parse_oauth_redirect_input_accepts_urls_and_bare_codes(
        code in "[a-zA-Z0-9_-]{4,32}",
        state in "[a-zA-Z0-9_-]{4,24}",
    ) {
        let mut url = Url::parse("https://accounts.example.test/oauth/success").unwrap();
        {
            let mut qp = url.query_pairs_mut();
            qp.append_pair("extra", "1");
            qp.append_pair("code", &code);
            qp.append_pair("state", &state);
        }
        let (parsed_code, parsed_state) =
            parse_oauth_redirect_input(url.as_str()).expect("parse URL");
        prop_assert_eq!(parsed_code, code.clone());
        prop_assert_eq!(parsed_state, Some(state.clone()));

        let padded = format!("  {code}  ");
        let (bare_code, bare_state) = parse_oauth_redirect_input(&padded).expect("parse bare");
        prop_assert_eq!(bare_code, code.clone());
        prop_assert_eq!(bare_state, None);

        // Redirect URLs with empty or missing `state` MUST be rejected (CSRF protection).
        let empty_state = format!(
            "https://accounts.example.test/cb?code={code}&state=&error="
        );
        prop_assert!(parse_oauth_redirect_input(&empty_state).is_err());

        prop_assert!(
            parse_oauth_redirect_input("https://accounts.example.test/cb?code=").is_err()
        );
        let err_msg = parse_oauth_redirect_input(
            "https://accounts.example.test/cb?error=access_denied",
        )
        .expect_err("error query must fail")
        .to_string();
        prop_assert!(err_msg.contains("access_denied"));
        let empty_err_msg = parse_oauth_redirect_input(
            "https://accounts.example.test/cb?error=",
        )
        .expect_err("empty error without code must report missing code")
        .to_string();
        prop_assert!(empty_err_msg.contains("`code`"));
    }

    #[test]
    fn pbt_oauth_callback_matches_redirect_uri_across_https_reverse_dns_and_custom_schemes(
        rev_a in "[a-z]{2,6}",
        rev_b in "[a-z0-9]{2,8}",
        custom_scheme in "[a-z][a-z0-9+.-]{2,10}",
        custom_host in "[a-z][a-z0-9-]{1,10}",
        seg1 in "[a-z0-9_-]{1,12}",
        seg2 in "[a-z0-9_-]{1,12}",
        code in "[A-Za-z0-9_-]{3,16}",
        state in "[A-Za-z0-9_-]{3,16}",
        extra_key in "[a-z]{2,6}",
        extra_val in "[A-Za-z0-9_-]{1,12}",
        trailing_cb in any::<bool>(),
        trailing_exp in any::<bool>(),
    ) {
        let cb_slash = if trailing_cb { "/" } else { "" };
        let exp_slash = if trailing_exp { "/" } else { "" };
        let query = format!("?code={code}&state={state}&{extra_key}={extra_val}");

        // HTTPS default port and scheme/host case folding.
        let https_expected = format!("https://accounts.firefox.com/{seg1}/{seg2}{exp_slash}");
        let https_cb = format!(
            "HTTPS://ACCOUNTS.FIREFOX.COM:443/{seg1}/{seg2}{cb_slash}{query}"
        );
        prop_assert!(oauth_callback_matches_redirect_uri(&https_cb, &https_expected));
        for bad_https in [
            format!("http://accounts.firefox.com/{seg1}/{seg2}{query}"),
            format!("https://accounts.firefox.com:8443/{seg1}/{seg2}{query}"),
            format!("https://evil.example.com/{seg1}/{seg2}{query}"),
            format!("https://accounts.firefox.com/{seg1}/other{query}"),
            format!("https://user@accounts.firefox.com/{seg1}/{seg2}{query}"),
        ] {
            prop_assert!(!oauth_callback_matches_redirect_uri(&bad_https, &https_expected));
        }

        // Reverse-DNS single-slash custom scheme (RFC 8252 §7.1 / ATProto §Native Clients).
        let rev_scheme = format!("{rev_a}.{rev_b}");
        let rev_expected = format!("{rev_scheme}:/{seg1}/{seg2}{exp_slash}");
        let rev_cb_upper = format!("{}:/{seg1}/{seg2}{cb_slash}{query}", rev_scheme.to_ascii_uppercase());
        prop_assert!(oauth_callback_matches_redirect_uri(&rev_cb_upper, &rev_expected));
        // Double-slash authority form and triple-slash form MUST NOT match single-slash.
        for bad_rev in [
            format!("{rev_scheme}://{seg1}/{seg2}{query}"),
            format!("{rev_scheme}:///{seg1}/{seg2}{query}"),
            format!("{rev_scheme}:/{seg1}/wrong{query}"),
        ] {
            prop_assert!(!oauth_callback_matches_redirect_uri(&bad_rev, &rev_expected));
        }

        // Custom authority scheme (e.g. folio://oauth/firefox).
        let auth_expected = format!("{custom_scheme}://{custom_host}/{seg1}{exp_slash}");
        let auth_cb = format!(
            "{}://{}/{seg1}{cb_slash}{query}",
            custom_scheme.to_ascii_uppercase(),
            custom_host.to_ascii_uppercase()
        );
        prop_assert!(oauth_callback_matches_redirect_uri(&auth_cb, &auth_expected));
        let auth_cb_nl = format!("{auth_cb}\n");
        for bad_auth in [
            format!("{custom_scheme}://{custom_host}_other/{seg1}{query}"),
            format!("{custom_scheme}:/{custom_host}/{seg1}{query}"),
            "not a url".to_owned(),
            auth_cb_nl,
        ] {
            prop_assert!(!oauth_callback_matches_redirect_uri(&bad_auth, &auth_expected));
        }
        prop_assert!(!oauth_callback_matches_redirect_uri(&auth_cb, "not a url"));
    }

    #[test]
    fn pbt_parse_atproto_oauth_callback_url_extracts_valid_params_and_rejects_adversarial_inputs(
        base_kind in 0u8..3u8,
        code in "[A-Za-z0-9_-]{4,20}",
        state in "[A-Za-z0-9_-]{4,20}",
        iss_host in "[a-z][a-z0-9-]{2,12}",
        extra_key in "[a-z]{2,6}",
        extra_val in "[A-Za-z0-9_-]{1,10}",
        err_code in "[a-z_]{3,16}",
        err_desc in "[A-Za-z0-9 ]{3,24}",
        trailing_slash in any::<bool>(),
    ) {
        let (expected, mismatch) = match base_kind {
            0 => (
                "https://accounts.firefox.com/oauth/success/a2270f727f45f648",
                "https://accounts.firefox.com/oauth/other",
            ),
            1 => (
                DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
                "io.github.alexispurslane://oauth/callback",
            ),
            _ => ("folio://oauth/callback", "folio://evil/callback"),
        };
        let slash = if trailing_slash { "/" } else { "" };
        let iss = format!("https://{iss_host}.example.test");

        let mut valid_url = Url::parse(&format!("{expected}{slash}")).expect("valid base");
        valid_url
            .query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &state)
            .append_pair("iss", &iss)
            .append_pair(&extra_key, &extra_val);
        let parsed = parse_atproto_oauth_callback_url(valid_url.as_str(), expected)
            .expect("valid ATProto callback must parse");
        prop_assert_eq!(
            parsed,
            ParsedAtprotoOAuthCallback {
                code: code.clone(),
                state: state.clone(),
                iss: iss.clone(),
            }
        );

        let mut mismatch_url = Url::parse(mismatch).expect("mismatch base");
        mismatch_url
            .query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &state)
            .append_pair("iss", &iss);
        prop_assert!(matches!(
            parse_atproto_oauth_callback_url(mismatch_url.as_str(), expected),
            Err(IntegrationError::Auth(_))
        ));

        let mut err_url = Url::parse(expected).expect("err base");
        err_url
            .query_pairs_mut()
            .append_pair("error", &err_code)
            .append_pair("error_description", &err_desc);
        match parse_atproto_oauth_callback_url(err_url.as_str(), expected) {
            Err(IntegrationError::Auth(msg)) => {
                prop_assert!(msg.contains(&err_code), "missing err_code in {msg}");
                let trimmed_desc = err_desc.split_whitespace().collect::<Vec<_>>().join(" ");
                if !trimmed_desc.is_empty() {
                    prop_assert!(msg.contains(&trimmed_desc), "missing desc in {msg}");
                }
            }
            other => prop_assert!(false, "expected IntegrationError::Auth, got {other:?}"),
        }

        let mut err_only_url = Url::parse(expected).expect("err base");
        err_only_url.query_pairs_mut().append_pair("error", &err_code);
        match parse_atproto_oauth_callback_url(err_only_url.as_str(), expected) {
            Err(IntegrationError::Auth(msg)) => prop_assert!(msg.contains(&err_code)),
            other => prop_assert!(false, "expected IntegrationError::Auth, got {other:?}"),
        }

        for missing in ["code", "state", "iss"] {
            let mut partial = Url::parse(expected).expect("partial base");
            {
                let mut qp = partial.query_pairs_mut();
                if missing != "code" {
                    qp.append_pair("code", &code);
                } else {
                    qp.append_pair("code", "");
                }
                if missing != "state" {
                    qp.append_pair("state", &state);
                }
                if missing != "iss" {
                    qp.append_pair("iss", &iss);
                } else {
                    qp.append_pair("iss", "   ");
                }
            }
            prop_assert!(matches!(
                parse_atproto_oauth_callback_url(partial.as_str(), expected),
                Err(IntegrationError::Auth(_))
            ));
        }
    }
}

// ============================================================================
// HTTP test server helpers for Level 1 BDD scenarios
// ============================================================================

struct RawHttpRequest {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

struct RawHttpResponse {
    status: &'static str,
    content_type: &'static str,
    extra_headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawHttpResponse {
    fn json(status: &'static str, value: Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            extra_headers: Vec::new(),
            body: value.to_string().into_bytes(),
        }
    }

    fn with_header(mut self, name: &str, value: &str) -> Self {
        self.extra_headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

async fn read_http_request(sock: &mut tokio::net::TcpStream) -> Option<RawHttpRequest> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end;
    loop {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let head_str = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = head_str.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body = buf[header_end..buf.len().min(header_end + content_len)].to_vec();
    Some(RawHttpRequest {
        method,
        target,
        headers,
        body,
    })
}

async fn spawn_mock_http_server<F>(handler: F) -> (String, tokio::task::JoinHandle<()>)
where
    F: Fn(RawHttpRequest) -> RawHttpResponse + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mock");
    let addr = listener.local_addr().expect("local addr");
    let base = format!("http://{addr}");
    let handler = Arc::new(handler);
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let Some(req) = read_http_request(&mut sock).await else {
                    return;
                };
                let resp = h(req);
                let mut raw = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                    resp.status,
                    resp.content_type,
                    resp.body.len()
                );
                for (k, v) in resp.extra_headers {
                    raw.push_str(&format!("{k}: {v}\r\n"));
                }
                raw.push_str("\r\n");
                let _ = sock.write_all(raw.as_bytes()).await;
                let _ = sock.write_all(&resp.body).await;
            });
        }
    });
    (base, task)
}

fn parse_form_body(body: &[u8]) -> HashMap<String, String> {
    url::form_urlencoded::parse(body)
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

// ============================================================================
// Level 1: BDD Scenario Specifications
// ============================================================================

#[tokio::test]
async fn bdd_loopback_listener_ignores_unrelated_paths_serves_html_and_enforces_errors_and_timeout()
{
    // Scenario 1: Ignores /favicon.ico (404), captures callback query, returns 200 HTML.
    let listener = LoopbackCallbackListener::bind("/callback").expect("bind loopback");
    let redirect = listener.redirect_uri().to_owned();
    assert!(redirect.starts_with("http://127.0.0.1:"));
    assert!(redirect.ends_with("/callback"));

    let base_url = Url::parse(&redirect).unwrap();
    let favicon_url = format!(
        "http://127.0.0.1:{}/favicon.ico",
        base_url.port().unwrap()
    );
    let callback_url = format!(
        "{redirect}?code=cb-code-7&state=st-42&iss=https%3A%2F%2Fauth.example.test"
    );

    let wait_task = tokio::task::spawn_blocking(move || {
        listener.wait_for_callback("st-42", Duration::from_millis(500))
    });

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .expect("http client");
    let fav_resp = http.get(&favicon_url).send().await.expect("favicon req");
    assert_eq!(fav_resp.status().as_u16(), 404);

    let cb_resp = http.get(&callback_url).send().await.expect("callback req");
    assert_eq!(cb_resp.status().as_u16(), 200);
    let html = cb_resp.text().await.expect("html body");
    assert!(html.contains("Signed in to Folio"));

    let params = wait_task.await.unwrap().expect("callback params");
    assert_eq!(params.code, "cb-code-7");
    assert_eq!(params.state.as_deref(), Some("st-42"));
    assert_eq!(params.iss.as_deref(), Some("https://auth.example.test"));

    // Scenario 2: OAuth error query with matching state returns Auth error cleanly with description.
    let err_listener = LoopbackCallbackListener::bind("/callback").expect("bind err");
    let err_redirect = err_listener.redirect_uri().to_owned();
    let err_task = tokio::task::spawn_blocking(move || {
        err_listener.wait_for_callback("err-st-1", Duration::from_millis(500))
    });
    let _ = http
        .get(format!(
            "{err_redirect}?state=err-st-1&error=access_denied&error_description=User+cancelled"
        ))
        .send()
        .await
        .expect("error callback");
    let err = err_task.await.unwrap().expect_err("must return auth error");
    assert!(err.to_string().contains("access_denied"));
    assert!(err.to_string().contains("User cancelled"));

    // Scenario 3: Timeout elapses without any callback.
    let timeout_listener = LoopbackCallbackListener::bind("/callback").expect("bind timeout");
    let timeout_res = tokio::task::spawn_blocking(move || {
        timeout_listener.wait_for_callback("st-timeout", Duration::from_millis(60))
    })
    .await
    .unwrap();
    assert!(timeout_res.is_err());
}

#[derive(Default)]
struct OAuthMockState {
    par_attempts: usize,
    token_code_attempts: usize,
    refresh_attempts: usize,
    pds_nonce_challenges: usize,
    pds_expired_triggered: bool,
    stored_code_challenge: Option<String>,
    stored_client_id: Option<String>,
    stored_redirect_uri: Option<String>,
}

fn handle_oauth_par_route(
    req: &RawHttpRequest,
    base: &str,
    st: &mut OAuthMockState,
) -> RawHttpResponse {
    st.par_attempts += 1;
    let dpop = req.headers.get("dpop").expect("PAR must send DPoP");
    let form = parse_form_body(&req.body);
    assert_eq!(form.get("response_type").map(String::as_str), Some("code"));
    assert_eq!(
        form.get("code_challenge_method").map(String::as_str),
        Some("S256")
    );
    assert_eq!(
        form.get("login_hint").map(String::as_str),
        Some("alice.example.test")
    );
    if st.par_attempts == 1 {
        verify_dpop_jwt_independent(dpop, "POST", &format!("{base}/auth/par"), None, None);
        return RawHttpResponse::json("400 Bad Request", json!({ "error": "use_dpop_nonce" }))
            .with_header("DPoP-Nonce", "as-nonce-1");
    }
    verify_dpop_jwt_independent(
        dpop,
        "POST",
        &format!("{base}/auth/par"),
        Some("as-nonce-1"),
        None,
    );
    st.stored_code_challenge = form.get("code_challenge").cloned();
    st.stored_client_id = form.get("client_id").cloned();
    st.stored_redirect_uri = form.get("redirect_uri").cloned();
    RawHttpResponse::json(
        "201 Created",
        json!({
            "request_uri": "urn:ietf:params:oauth:request_uri:req-99",
            "expires_in": 60
        }),
    )
    .with_header("DPoP-Nonce", "as-nonce-2")
}

fn handle_oauth_token_route(
    req: &RawHttpRequest,
    base: &str,
    st: &mut OAuthMockState,
) -> RawHttpResponse {
    let dpop = req.headers.get("dpop").expect("token must send DPoP");
    let form = parse_form_body(&req.body);
    let grant = form.get("grant_type").map(String::as_str).unwrap_or("");
    let token_url = format!("{base}/auth/token");

    if grant == "authorization_code" {
        st.token_code_attempts += 1;
        if st.token_code_attempts == 1 {
            verify_dpop_jwt_independent(dpop, "POST", &token_url, Some("as-nonce-2"), None);
            return RawHttpResponse::json("400 Bad Request", json!({ "error": "use_dpop_nonce" }))
                .with_header("DPoP-Nonce", "as-nonce-3");
        }
        verify_dpop_jwt_independent(dpop, "POST", &token_url, Some("as-nonce-3"), None);
        let verifier = form.get("code_verifier").expect("code_verifier");
        let computed = B64_URL.encode(digest::digest(&SHA256, verifier.as_bytes()).as_ref());
        assert_eq!(st.stored_code_challenge.as_deref(), Some(computed.as_str()));
        assert_eq!(form.get("code").map(String::as_str), Some("oauth-code-1"));
        return RawHttpResponse::json(
            "200 OK",
            json!({
                "access_token": "at-1",
                "refresh_token": "rt-1",
                "token_type": "DPoP",
                "sub": "did:plc:alice234",
                "scope": DEFAULT_ATPROTO_OAUTH_SCOPE,
                "expires_in": 300
            }),
        )
        .with_header("DPoP-Nonce", "as-nonce-4");
    }

    if grant == "refresh_token" {
        st.refresh_attempts += 1;
        assert_eq!(form.get("refresh_token").map(String::as_str), Some("rt-1"));
        verify_dpop_jwt_independent(dpop, "POST", &token_url, Some("as-nonce-4"), None);
        return RawHttpResponse::json(
            "200 OK",
            json!({
                "access_token": "at-2",
                "refresh_token": "rt-2",
                "token_type": "DPoP",
                "sub": "did:plc:alice234",
                "expires_in": 300
            }),
        )
        .with_header("DPoP-Nonce", "as-nonce-5");
    }

    RawHttpResponse::json("400 Bad Request", json!({ "error": "unsupported_grant" }))
}

fn handle_oauth_pds_route(
    req: &RawHttpRequest,
    path: &str,
    base: &str,
    st: &mut OAuthMockState,
) -> Option<RawHttpResponse> {
    match (req.method.as_str(), path) {
        ("GET", "/pds/xrpc/com.atproto.repo.listRecords") => {
            let auth = req.headers.get("authorization").expect("auth header");
            let dpop = req.headers.get("dpop").expect("dpop header");
            let htu = format!("{base}/pds/xrpc/com.atproto.repo.listRecords");
            if st.pds_nonce_challenges == 0 {
                st.pds_nonce_challenges += 1;
                assert_eq!(auth, "DPoP at-1");
                verify_dpop_jwt_independent(dpop, "GET", &htu, None, Some("at-1"));
                return Some(
                    RawHttpResponse::json("401 Unauthorized", json!({ "error": "use_dpop_nonce" }))
                        .with_header("DPoP-Nonce", "pds-nonce-1"),
                );
            }
            assert_eq!(auth, "DPoP at-1");
            verify_dpop_jwt_independent(dpop, "GET", &htu, Some("pds-nonce-1"), Some("at-1"));
            Some(
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "records": [{
                            "uri": "at://did:plc:alice234/site.standard.publication/pub1",
                            "cid": "bafypub1",
                            "value": { "name": "Alice Notes" }
                        }],
                        "cursor": "next-1"
                    }),
                )
                .with_header("DPoP-Nonce", "pds-nonce-2"),
            )
        }
        ("POST", "/pds/xrpc/com.atproto.repo.uploadBlob") => {
            let auth = req.headers.get("authorization").expect("auth header");
            let dpop = req.headers.get("dpop").expect("dpop header");
            let htu = format!("{base}/pds/xrpc/com.atproto.repo.uploadBlob");
            if !st.pds_expired_triggered {
                st.pds_expired_triggered = true;
                assert_eq!(auth, "DPoP at-1");
                verify_dpop_jwt_independent(dpop, "POST", &htu, Some("pds-nonce-2"), Some("at-1"));
                return Some(RawHttpResponse::json(
                    "401 Unauthorized",
                    json!({ "error": "ExpiredToken", "message": "Token has expired" }),
                ));
            }
            assert_eq!(auth, "DPoP at-2");
            assert_eq!(
                req.headers.get("content-type").map(String::as_str),
                Some("image/png")
            );
            assert_eq!(req.body, b"png-bytes");
            verify_dpop_jwt_independent(dpop, "POST", &htu, Some("pds-nonce-2"), Some("at-2"));
            Some(RawHttpResponse::json(
                "200 OK",
                json!({
                    "blob": {
                        "$type": "blob",
                        "ref": { "$link": "bafyblob1" },
                        "mimeType": "image/png",
                        "size": 9
                    }
                }),
            ))
        }
        ("GET", "/pds/xrpc/com.atproto.sync.getBlob") => {
            assert_eq!(
                req.headers.get("authorization").map(String::as_str),
                Some("DPoP at-2")
            );
            Some(RawHttpResponse {
                status: "200 OK",
                content_type: "image/png",
                extra_headers: Vec::new(),
                body: b"icon-data".to_vec(),
            })
        }
        ("POST", "/pds/xrpc/com.atproto.repo.createRecord") => {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["repo"], "did:plc:alice234");
            assert_eq!(body["collection"], "site.standard.document");
            assert_eq!(body["rkey"], "3tid000000001");
            Some(RawHttpResponse::json(
                "200 OK",
                json!({
                    "uri": "at://did:plc:alice234/site.standard.document/3tid000000001",
                    "cid": "bafydoc1"
                }),
            ))
        }
        ("POST", "/pds/xrpc/com.atproto.repo.putRecord") => {
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["repo"], "did:plc:alice234");
            assert_eq!(body["rkey"], "3tid000000001");
            Some(RawHttpResponse::json(
                "200 OK",
                json!({
                    "uri": "at://did:plc:alice234/site.standard.document/3tid000000001",
                    "cid": "bafydoc2"
                }),
            ))
        }
        _ => None,
    }
}

fn handle_oauth_full_flow_request(
    req: &RawHttpRequest,
    base: &str,
    st: &mut OAuthMockState,
) -> RawHttpResponse {
    let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
    let path = parsed.path().to_owned();
    if let Some(pds_resp) = handle_oauth_pds_route(req, &path, base, st) {
        return pds_resp;
    }

    match (req.method.as_str(), path.as_str()) {
        ("GET", "/xrpc/com.atproto.identity.resolveHandle") => {
            let handle = parsed
                .query_pairs()
                .find(|(k, _)| k == "handle")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            assert_eq!(handle, "alice.example.test");
            RawHttpResponse::json("200 OK", json!({ "did": "did:plc:alice234" }))
        }
        ("GET", "/did:plc:alice234") => RawHttpResponse::json(
            "200 OK",
            json!({
                "id": "did:plc:alice234",
                "alsoKnownAs": ["at://alice.example.test"],
                "service": [{
                    "id": "#atproto_pds",
                    "type": "AtprotoPersonalDataServer",
                    "serviceEndpoint": format!("{base}/pds")
                }]
            }),
        ),
        ("GET", "/pds/.well-known/oauth-protected-resource") => RawHttpResponse::json(
            "200 OK",
            json!({
                "resource": format!("{base}/pds"),
                "authorization_servers": [format!("{base}/auth")]
            }),
        ),
        ("GET", "/auth/.well-known/oauth-authorization-server") => RawHttpResponse::json(
            "200 OK",
            json!({
                "issuer": format!("{base}/auth"),
                "authorization_endpoint": format!("{base}/auth/authorize"),
                "token_endpoint": format!("{base}/auth/token"),
                "pushed_authorization_request_endpoint": format!("{base}/auth/par"),
                "revocation_endpoint": format!("{base}/auth/revoke")
            }),
        ),
        ("POST", "/auth/par") => handle_oauth_par_route(req, base, st),
        ("POST", "/auth/token") => handle_oauth_token_route(req, base, st),
        other => RawHttpResponse::json("404 Not Found", json!({ "unexpected": format!("{other:?}") })),
    }
}

#[tokio::test]
async fn bdd_atproto_oauth_full_flow_par_dpop_nonce_loopback_and_xrpc_refresh() {
    let state = Arc::new(Mutex::new(OAuthMockState::default()));
    let state_srv = Arc::clone(&state);
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        let mut st = state_srv.lock().unwrap();
        handle_oauth_full_flow_request(&req, &base, &mut st)
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let cfg = AtprotoClientConfig {
        client_id: "https://alexispurslane.github.io/folio/client-metadata.json".into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };
    let http = reqwest::Client::new();

    let pending = start_atproto_oauth(&http, " @Alice.Example.Test ", &cfg)
        .await
        .expect("start_atproto_oauth");
    assert_eq!(pending.did, "did:plc:alice234");
    assert_eq!(pending.handle, "alice.example.test");
    assert_eq!(pending.pds_url, format!("{base}/pds"));
    assert!(pending.authorize_url.starts_with(&format!("{base}/auth/authorize?")));
    assert!(pending.authorize_url.contains("urn%3Aietf%3Aparams%3Aoauth%3Arequest_uri%3Areq-99"));

    let callback_target = format!(
        "{}?code=oauth-code-1&state={}&iss={}",
        pending.redirect_uri,
        pending.pkce.state,
        url::form_urlencoded::byte_serialize(format!("{base}/auth").as_bytes()).collect::<String>()
    );
    let http_cb = http.clone();
    let cb_sender = tokio::spawn(async move {
        let resp = http_cb.get(&callback_target).send().await.expect("send cb");
        assert_eq!(resp.status().as_u16(), 200);
    });

    let mut session = complete_atproto_oauth(&http, pending, Duration::from_millis(500))
        .await
        .expect("complete_atproto_oauth");
    cb_sender.await.unwrap();

    assert_eq!(session.did, "did:plc:alice234");
    assert_eq!(session.handle, "alice.example.test");

    let mut rpc =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);
    assert_eq!(rpc.did(), "did:plc:alice234");
    assert_eq!(rpc.pds_url(), format!("{base}/pds"));

    let page = rpc
        .list_records("site.standard.publication", 50, None)
        .await
        .expect("list_records");
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.cursor.as_deref(), Some("next-1"));

    let blob = rpc
        .upload_blob(b"png-bytes".to_vec(), "image/png")
        .await
        .expect("upload_blob after token refresh");
    assert_eq!(blob.link.cid, "bafyblob1");
    assert_eq!(blob.size, 9);

    let icon = rpc.get_blob("bafyblob1").await.expect("get_blob");
    assert_eq!(icon, b"icon-data");

    let created = rpc
        .create_record(
            "site.standard.document",
            Some("3tid000000001"),
            json!({ "title": "First" }),
        )
        .await
        .expect("create_record");
    assert_eq!(created.cid, "bafydoc1");

    let updated = rpc
        .put_record(
            "site.standard.document",
            "3tid000000001",
            json!({ "title": "Updated" }),
        )
        .await
        .expect("put_record");
    assert_eq!(updated.cid, "bafydoc2");

    match &session.credentials {
        AtprotoCredentials::OAuth(o) => {
            assert_eq!(o.access_token, "at-2");
            assert_eq!(o.refresh_token.as_deref(), Some("rt-2"));
            assert_eq!(o.auth_dpop_nonce.as_deref(), Some("as-nonce-5"));
            assert_eq!(o.pds_dpop_nonce.as_deref(), Some("pds-nonce-2"));
        }
        AtprotoCredentials::Legacy(_) => panic!("expected OAuth credentials"),
    }

    let st = state.lock().unwrap();
    assert_eq!(st.par_attempts, 2);
    assert_eq!(st.token_code_attempts, 2);
    assert_eq!(st.refresh_attempts, 1);
    assert_eq!(st.pds_nonce_challenges, 1);

    server_task.abort();
}

#[tokio::test]
async fn bdd_atproto_oauth_loopback_client_id_and_security_rejections() {
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);
    let mode: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("normal"));
    let mode_srv = Arc::clone(&mode);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
        let path = parsed.path().to_owned();
        let current_mode = *mode_srv.lock().unwrap();

        match (req.method.as_str(), path.as_str()) {
            ("GET", "/did:plc:bob456") => RawHttpResponse::json(
                "200 OK",
                json!({
                    "id": "did:plc:bob456",
                    "alsoKnownAs": ["at://bob.example.test"],
                    "service": [{
                        "id": "#atproto_pds",
                        "type": "AtprotoPersonalDataServer",
                        "serviceEndpoint": format!("{base}/pds")
                    }]
                }),
            ),
            ("GET", "/pds/.well-known/oauth-protected-resource") => RawHttpResponse::json(
                "200 OK",
                json!({
                    "resource": format!("{base}/pds"),
                    "authorization_servers": [format!("{base}/auth")]
                }),
            ),
            ("GET", "/auth/.well-known/oauth-authorization-server") => {
                let issuer = if current_mode == "bad_issuer" {
                    "https://evil.example.test".to_owned()
                } else {
                    format!("{base}/auth")
                };
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "issuer": issuer,
                        "authorization_endpoint": format!("{base}/auth/authorize"),
                        "token_endpoint": format!("{base}/auth/token"),
                        "pushed_authorization_request_endpoint": format!("{base}/auth/par")
                    }),
                )
            }
            ("POST", "/auth/par") => {
                let form = parse_form_body(&req.body);
                let cid = form.get("client_id").cloned().unwrap_or_default();
                assert!(
                    cid.starts_with("http://localhost?"),
                    "loopback client_id must omit slash before query: got {cid}"
                );
                RawHttpResponse::json(
                    "201 Created",
                    json!({ "request_uri": "urn:req:loopback", "expires_in": 60 }),
                )
            }
            ("GET", "/xrpc/com.atproto.identity.resolveHandle") => {
                RawHttpResponse::json("200 OK", json!({ "did": "did:plc:bob456" }))
            }
            ("POST", "/auth/token") => RawHttpResponse::json(
                "200 OK",
                json!({
                    "access_token": "at-wrong-sub",
                    "token_type": "DPoP",
                    "scope": "atproto",
                    "sub": "did:plc:impostor234"
                }),
            ),
            _ => RawHttpResponse::json("404 Not Found", json!({})),
        }
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let http = reqwest::Client::new();
    let cfg = AtprotoClientConfig {
        client_id: "http://localhost".into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };

    // Direct DID resolution extracts handle from alsoKnownAs without handle RPC
    let (did, handle, pds) = resolve_handle_and_pds(&http, "did:plc:bob456", &cfg)
        .await
        .expect("resolve DID");
    assert_eq!(did, "did:plc:bob456");
    assert_eq!(handle, "bob.example.test");
    assert_eq!(pds, format!("{base}/pds"));

    // 1. Mismatched issuer in discovery metadata must be rejected
    *mode.lock().unwrap() = "bad_issuer";
    let bad_disc = discover_atproto_oauth_servers_with_policy(&http, &format!("{base}/pds"), EndpointPolicy::LoopbackHttpForTests).await;
    assert!(bad_disc.is_err(), "mismatched AS issuer must fail");
    *mode.lock().unwrap() = "normal";

    // 2. State mismatch in loopback callback must be rejected
    let pending_state = start_atproto_oauth(&http, "did:plc:bob456", &cfg)
        .await
        .expect("start loopback oauth");
    assert!(pending_state.client_id.starts_with("http://localhost?"));
    let cb_bad_state = format!(
        "{}?code=c1&state=wrong-state&iss={}",
        pending_state.redirect_uri,
        url::form_urlencoded::byte_serialize(format!("{base}/auth").as_bytes()).collect::<String>()
    );
    let h2 = http.clone();
    tokio::spawn(async move {
        let _ = h2.get(&cb_bad_state).send().await;
    });
    assert!(
        complete_atproto_oauth(&http, pending_state, Duration::from_millis(500))
            .await
            .is_err()
    );

    // 3. Issuer (`iss`) mismatch in loopback callback must be rejected
    let pending_iss = start_atproto_oauth(&http, "did:plc:bob456", &cfg)
        .await
        .expect("start loopback oauth 2");
    let cb_bad_iss = format!(
        "{}?code=c1&state={}&iss=https%3A%2F%2Fwrong.issuer",
        pending_iss.redirect_uri, pending_iss.pkce.state
    );
    let h3 = http.clone();
    tokio::spawn(async move {
        let _ = h3.get(&cb_bad_iss).send().await;
    });
    assert!(
        complete_atproto_oauth(&http, pending_iss, Duration::from_millis(500))
            .await
            .is_err()
    );

    // 4. Token `sub` mismatch against resolved DID must be rejected
    let pending_sub = start_atproto_oauth(&http, "did:plc:bob456", &cfg)
        .await
        .expect("start loopback oauth 3");
    let cb_ok = format!(
        "{}?code=c1&state={}&iss={}",
        pending_sub.redirect_uri,
        pending_sub.pkce.state,
        url::form_urlencoded::byte_serialize(format!("{base}/auth").as_bytes()).collect::<String>()
    );
    let h4 = http.clone();
    tokio::spawn(async move {
        let _ = h4.get(&cb_ok).send().await;
    });
    assert!(
        complete_atproto_oauth(&http, pending_sub, Duration::from_millis(500))
            .await
            .is_err()
    );

    server_task.abort();
}

#[tokio::test]
async fn bdd_atproto_legacy_create_session_handles_email_2fa_and_refresh_session() {
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);
    let refreshed = Arc::new(Mutex::new(false));
    let refreshed_srv = Arc::clone(&refreshed);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
        let path = parsed.path().to_owned();

        match (req.method.as_str(), path.as_str()) {
            ("GET", "/xrpc/com.atproto.identity.resolveHandle") => {
                RawHttpResponse::json("200 OK", json!({ "did": "did:plc:legacy77" }))
            }
            ("GET", "/did:plc:legacy77") => RawHttpResponse::json(
                "200 OK",
                json!({
                    "id": "did:plc:legacy77",
                    "alsoKnownAs": ["at://legacy.example.test"],
                    "service": [{
                        "id": "#atproto_pds",
                        "type": "AtprotoPersonalDataServer",
                        "serviceEndpoint": format!("{base}/pds")
                    }]
                }),
            ),
            ("POST", "/pds/xrpc/com.atproto.server.createSession") => {
                let body: Value = serde_json::from_slice(&req.body).unwrap();
                assert_eq!(body["password"], "my-pass");
                if body.get("authFactorToken").is_none() {
                    return RawHttpResponse::json(
                        "401 Unauthorized",
                        json!({
                            "error": "AuthFactorTokenRequired",
                            "message": "A sign in code has been sent to your email address"
                        }),
                    );
                }
                assert_eq!(body["authFactorToken"], "654321");
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "did": "did:plc:legacy77",
                        "handle": "legacy.example.test",
                        "accessJwt": "jwt-access-1",
                        "refreshJwt": "jwt-refresh-1"
                    }),
                )
            }
            ("POST", "/pds/xrpc/com.atproto.server.refreshSession") => {
                assert_eq!(
                    req.headers.get("authorization").map(String::as_str),
                    Some("Bearer jwt-refresh-1")
                );
                *refreshed_srv.lock().unwrap() = true;
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "did": "did:plc:legacy77",
                        "handle": "legacy.example.test",
                        "accessJwt": "jwt-access-2",
                        "refreshJwt": "jwt-refresh-2"
                    }),
                )
            }
            ("GET", "/pds/xrpc/com.atproto.repo.listRecords") => {
                let auth = req.headers.get("authorization").map(String::as_str);
                if auth == Some("Bearer jwt-access-1") {
                    return RawHttpResponse::json(
                        "401 Unauthorized",
                        json!({ "error": "ExpiredToken" }),
                    );
                }
                assert_eq!(auth, Some("Bearer jwt-access-2"));
                RawHttpResponse::json("200 OK", json!({ "records": [] }))
            }
            _ => RawHttpResponse::json("404 Not Found", json!({})),
        }
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let cfg = AtprotoClientConfig {
        client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };
    let http = reqwest::Client::new();

    // First attempt without 2FA token triggers NeedsEmail2Fa
    let first = create_legacy_session(&http, "@legacy.example.test", "my-pass", None, &cfg)
        .await
        .expect("first createSession");
    match first {
        AtprotoAuthOutcome::NeedsEmail2Fa {
            handle,
            pds_url,
            message,
        } => {
            assert_eq!(handle, "legacy.example.test");
            assert_eq!(pds_url, format!("{base}/pds"));
            assert!(message.contains("email"));
        }
        AtprotoAuthOutcome::Authenticated(_) => panic!("expected NeedsEmail2Fa"),
    }

    // Second attempt with email 2FA code authenticates
    let second = create_legacy_session(
        &http,
        "legacy.example.test",
        "my-pass",
        Some("654321"),
        &cfg,
    )
    .await
    .expect("second createSession");
    let mut session = match second {
        AtprotoAuthOutcome::Authenticated(s) => *s,
        AtprotoAuthOutcome::NeedsEmail2Fa { .. } => panic!("expected Authenticated"),
    };

    // Expired legacy access JWT refreshes via refreshSession and retries transparently
    let mut rpc =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);
    let page = rpc
        .list_records("site.standard.publication", 25, None)
        .await
        .expect("list_records after legacy refresh");
    assert!(page.records.is_empty());
    assert!(*refreshed.lock().unwrap());

    match &session.credentials {
        AtprotoCredentials::Legacy(l) => {
            assert_eq!(l.access_jwt, "jwt-access-2");
            assert_eq!(l.refresh_jwt, "jwt-refresh-2");
        }
        AtprotoCredentials::OAuth(_) => panic!("expected Legacy credentials"),
    }

    server_task.abort();
}

#[tokio::test]
async fn bdd_atproto_deep_link_oauth_happy_path_and_security_rejections() {
    let state = Arc::new(Mutex::new(OAuthMockState::default()));
    let state_srv = Arc::clone(&state);
    let token_redirect_uri = Arc::new(Mutex::new(None::<String>));
    let token_redirect_srv = Arc::clone(&token_redirect_uri);
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        if req.method == "POST" && req.target == "/auth/token" {
            let form = parse_form_body(&req.body);
            *token_redirect_srv.lock().unwrap() = form.get("redirect_uri").cloned();
        }
        let mut st = state_srv.lock().unwrap();
        handle_oauth_full_flow_request(&req, &base, &mut st)
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let cfg = AtprotoClientConfig {
        client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };
    let http = reqwest::Client::new();
    let encoded_iss: String =
        url::form_urlencoded::byte_serialize(format!("{base}/auth").as_bytes()).collect();

    // Scenario A: Happy path with DEFAULT_ATPROTO_MOBILE_REDIRECT_URI.
    let pending = start_atproto_deep_link_oauth(
        &http,
        " @Alice.Example.Test ",
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
        &cfg,
    )
    .await
    .expect("start_atproto_deep_link_oauth");
    assert_eq!(pending.redirect_uri, DEFAULT_ATPROTO_MOBILE_REDIRECT_URI);
    assert_eq!(
        state.lock().unwrap().stored_redirect_uri.as_deref(),
        Some(DEFAULT_ATPROTO_MOBILE_REDIRECT_URI)
    );
    let callback_url = format!(
        "{DEFAULT_ATPROTO_MOBILE_REDIRECT_URI}?code=oauth-code-1&state={}&iss={encoded_iss}",
        pending.pkce.state
    );
    let session = complete_atproto_deep_link_oauth(&http, pending, &callback_url)
        .await
        .expect("complete_atproto_deep_link_oauth");
    assert_eq!(session.did, "did:plc:alice234");
    assert_eq!(session.handle, "alice.example.test");
    assert_eq!(session.pds_url, format!("{base}/pds"));
    assert_eq!(
        token_redirect_uri.lock().unwrap().as_deref(),
        Some(DEFAULT_ATPROTO_MOBILE_REDIRECT_URI)
    );

    // Scenario B: State mismatch rejects before calling token endpoint.
    *state.lock().unwrap() = OAuthMockState::default();
    let pending = start_atproto_deep_link_oauth(
        &http,
        "alice.example.test",
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
        &cfg,
    )
    .await
    .expect("start B");
    let bad_state_cb = format!(
        "{DEFAULT_ATPROTO_MOBILE_REDIRECT_URI}?code=oauth-code-1&state=wrong-state&iss={encoded_iss}"
    );
    let err = complete_atproto_deep_link_oauth(&http, pending, &bad_state_cb)
        .await
        .expect_err("state mismatch must fail");
    assert!(matches!(err, IntegrationError::Auth(_)), "got {err:?}");
    assert_eq!(state.lock().unwrap().token_code_attempts, 0);

    // Scenario C: Issuer mismatch rejects before calling token endpoint.
    *state.lock().unwrap() = OAuthMockState::default();
    let pending = start_atproto_deep_link_oauth(
        &http,
        "alice.example.test",
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
        &cfg,
    )
    .await
    .expect("start C");
    let bad_iss_cb = format!(
        "{DEFAULT_ATPROTO_MOBILE_REDIRECT_URI}?code=oauth-code-1&state={}&iss=https%3A%2F%2Fevil.example.test",
        pending.pkce.state
    );
    let err = complete_atproto_deep_link_oauth(&http, pending, &bad_iss_cb)
        .await
        .expect_err("issuer mismatch must fail");
    assert!(matches!(err, IntegrationError::Auth(_)), "got {err:?}");
    assert_eq!(state.lock().unwrap().token_code_attempts, 0);

    // Scenario D: Wrong redirect URI (double-slash vs single-slash) rejects before token endpoint.
    *state.lock().unwrap() = OAuthMockState::default();
    let pending = start_atproto_deep_link_oauth(
        &http,
        "alice.example.test",
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
        &cfg,
    )
    .await
    .expect("start D");
    let double_slash_cb = format!(
        "io.github.alexispurslane://oauth/callback?code=oauth-code-1&state={}&iss={encoded_iss}",
        pending.pkce.state
    );
    let err = complete_atproto_deep_link_oauth(&http, pending, &double_slash_cb)
        .await
        .expect_err("double-slash callback must fail");
    assert!(matches!(err, IntegrationError::Auth(_)), "got {err:?}");
    assert_eq!(state.lock().unwrap().token_code_attempts, 0);

    // Scenario E: OAuth error=access_denied rejects with error and description before token endpoint.
    *state.lock().unwrap() = OAuthMockState::default();
    let pending = start_atproto_deep_link_oauth(
        &http,
        "alice.example.test",
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
        &cfg,
    )
    .await
    .expect("start E");
    let denied_cb = format!(
        "{DEFAULT_ATPROTO_MOBILE_REDIRECT_URI}?error=access_denied&error_description=User+cancelled&state={}",
        pending.pkce.state
    );
    let err = complete_atproto_deep_link_oauth(&http, pending, &denied_cb)
        .await
        .expect_err("access_denied callback must fail");
    assert!(matches!(err, IntegrationError::Auth(_)), "got {err:?}");
    assert!(err.to_string().contains("access_denied"), "got {err}");
    assert!(err.to_string().contains("User cancelled"), "got {err}");
    assert_eq!(state.lock().unwrap().token_code_attempts, 0);

    // Scenario F: Unsafe redirect URI passed to start_atproto_deep_link_oauth fails with Protocol.
    let unsafe_err = start_atproto_deep_link_oauth(
        &http,
        "alice.example.test",
        "javascript:alert(1)",
        &cfg,
    )
    .await
    .expect_err("javascript redirect_uri must fail");
    assert!(
        matches!(unsafe_err, IntegrationError::Protocol(_)),
        "got {unsafe_err:?}"
    );

    server_task.abort();
}

#[test]
fn bdd_oauth_client_metadata_document_satisfies_bluesky_native_provider_rules() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let metadata_path = manifest_dir
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("docs")
        .join("oauth-client-metadata.json");
    let raw = std::fs::read_to_string(&metadata_path).expect("read docs/oauth-client-metadata.json");
    let meta: Value = serde_json::from_str(&raw).expect("valid JSON");

    assert_eq!(meta["client_id"], DEFAULT_ATPROTO_CLIENT_ID);
    assert_eq!(meta["client_name"], "Folio");
    assert_eq!(meta["client_uri"], "https://alexispurslane.github.io/folio");
    assert_eq!(
        meta["redirect_uris"],
        json!([
            "http://127.0.0.1/callback",
            DEFAULT_ATPROTO_MOBILE_REDIRECT_URI
        ])
    );
    assert_eq!(meta["scope"], DEFAULT_ATPROTO_OAUTH_SCOPE);
    assert_eq!(
        meta["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(meta["response_types"], json!(["code"]));
    assert_eq!(meta["token_endpoint_auth_method"], "none");
    assert_eq!(meta["application_type"], "native");
    assert_eq!(meta["dpop_bound_access_tokens"], true);

    // Per @atproto/oauth-provider validateDiscoverableClientMetadata:
    // client_uri must share exact origin with client_id and be a parent path of client_id.
    let client_id_url = Url::parse(meta["client_id"].as_str().unwrap()).expect("valid client_id");
    let client_uri_url = Url::parse(meta["client_uri"].as_str().unwrap()).expect("valid client_uri");
    assert_eq!(client_id_url.origin(), client_uri_url.origin());
    assert!(client_uri_url.query().is_none());
    assert!(client_uri_url.fragment().is_none());
    let parent_prefix = format!("{}/", client_uri_url.path().trim_end_matches('/'));
    assert!(
        client_id_url.path().starts_with(&parent_prefix),
        "client_id path {:?} must be under client_uri path {:?}",
        client_id_url.path(),
        client_uri_url.path()
    );

    // Per ATProto OAuth Specification (§Native Clients) and RFC 8252 §7.1:
    // custom-scheme redirect URI uses reverse-DNS of client_id host with a single slash.
    let expected_reverse_dns = client_id_url
        .host_str()
        .expect("client_id host")
        .split('.')
        .rev()
        .collect::<Vec<_>>()
        .join(".");
    let mobile_redirect = Url::parse(DEFAULT_ATPROTO_MOBILE_REDIRECT_URI)
        .expect("valid mobile redirect URI");
    assert_eq!(mobile_redirect.scheme(), expected_reverse_dns);
    assert!(mobile_redirect.host().is_none());
    assert!(!mobile_redirect.has_authority());
    assert!(mobile_redirect.path().starts_with('/'));
}

// ============================================================================
// Level 1: Regression Specifications for Security & Protocol Audit Findings
// ============================================================================

#[test]
fn regression_save_secret_json_creates_0700_parent_dir_and_0600_file_atomically() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let nested_dir = dir.path().join("secrets").join("atproto");
    let path = nested_dir.join("creds.json");

    let rec = TestSecretRecord {
        account: "alice.example.test".into(),
        token: "tok-super-secret".into(),
        nonce: Some("n1".into()),
    };
    save_secret_json(&path, &rec).expect("save secret");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let top_mode = std::fs::metadata(dir.path().join("secrets"))
            .expect("top meta")
            .permissions()
            .mode()
            & 0o777;
        let nested_mode = std::fs::metadata(&nested_dir)
            .expect("nested meta")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = std::fs::metadata(&path)
            .expect("file meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(top_mode, 0o700, "newly created parent dir must be 0700");
        assert_eq!(nested_mode, 0o700, "newly created nested dir must be 0700");
        assert_eq!(file_mode, 0o600, "secret file must be 0600");

        // Overwriting a previously world-readable file must atomically replace it with 0600.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_secret_json(&path, &rec).expect("overwrite secret");
        let after_mode = std::fs::metadata(&path)
            .expect("after meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(after_mode, 0o600);
    }

    let entries: Vec<_> = std::fs::read_dir(&nested_dir)
        .expect("readdir")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(entries.len(), 1, "no orphan temp files allowed");
}

#[test]
fn regression_secret_debug_redaction_covers_all_credential_and_key_types() {
    let oauth = OAuthSessionCredentials {
        client_id: "https://alexispurslane.github.io/folio/client-metadata.json".into(),
        issuer: "https://auth.example.test".into(),
        token_endpoint: "https://auth.example.test/token".into(),
        revocation_endpoint: None,
        access_token: "SECRET_OAUTH_ACCESS_TOKEN".into(),
        refresh_token: Some("SECRET_OAUTH_REFRESH_TOKEN".into()),
        dpop_pkcs8_b64: "SECRET_DPOP_PKCS8_KEY".into(),
        auth_dpop_nonce: Some("nonce-a".into()),
        pds_dpop_nonce: Some("nonce-p".into()),
    };
    let oauth_dbg = format!("{oauth:?}");
    assert!(!oauth_dbg.contains("SECRET_OAUTH_ACCESS_TOKEN"));
    assert!(!oauth_dbg.contains("SECRET_OAUTH_REFRESH_TOKEN"));
    assert!(!oauth_dbg.contains("SECRET_DPOP_PKCS8_KEY"));
    assert!(oauth_dbg.contains("[REDACTED]"));

    let legacy = LegacySessionCredentials {
        access_jwt: "SECRET_LEGACY_ACCESS_JWT".into(),
        refresh_jwt: "SECRET_LEGACY_REFRESH_JWT".into(),
    };
    let legacy_dbg = format!("{legacy:?}");
    assert!(!legacy_dbg.contains("SECRET_LEGACY_ACCESS_JWT"));
    assert!(!legacy_dbg.contains("SECRET_LEGACY_REFRESH_JWT"));
    assert!(legacy_dbg.contains("[REDACTED]"));

    let session = AtprotoAccountSession {
        did: "did:plc:alice234".into(),
        handle: "alice.example.test".into(),
        pds_url: "https://pds.example.test".into(),
        credentials: AtprotoCredentials::OAuth(oauth),
        publications: Vec::new(),
    };
    let session_dbg = format!("{session:?}");
    assert!(!session_dbg.contains("SECRET_OAUTH_ACCESS_TOKEN"));
    assert!(!session_dbg.contains("SECRET_OAUTH_REFRESH_TOKEN"));
    assert!(!session_dbg.contains("SECRET_DPOP_PKCS8_KEY"));

    let pkce = PkceChallenge {
        code_verifier: "SECRET_PKCE_VERIFIER".into(),
        code_challenge: "public-challenge".into(),
        state: "SECRET_CSRF_STATE".into(),
    };
    let pkce_dbg = format!("{pkce:?}");
    assert!(!pkce_dbg.contains("SECRET_PKCE_VERIFIER"));
    assert!(!pkce_dbg.contains("SECRET_CSRF_STATE"));
    assert!(pkce_dbg.contains("[REDACTED]"));

    let fxa = FirefoxSyncCredentials {
        email: Some("alice@example.test".into()),
        refresh_token: "SECRET_FXA_REFRESH".into(),
        kid: "1700000000-kid".into(),
        k_b64: "SECRET_FXA_KSYNC_KEY".into(),
        last_history_modified: None,
        last_bookmarks_modified: None,
        endpoints: SyncEndpoints::default(),
    };
    let fxa_dbg = format!("{fxa:?}");
    assert!(!fxa_dbg.contains("SECRET_FXA_REFRESH"));
    assert!(!fxa_dbg.contains("SECRET_FXA_KSYNC_KEY"));
    assert!(fxa_dbg.contains("[REDACTED]"));

    let scoped = ScopedSyncKey {
        kid: "1700000000-kid".into(),
        k_b64: "SECRET_SCOPED_KEY_MATERIAL".into(),
    };
    let scoped_dbg = format!("{scoped:?}");
    assert!(!scoped_dbg.contains("SECRET_SCOPED_KEY_MATERIAL"));
    assert!(scoped_dbg.contains("[REDACTED]"));

    let dpop = DpopKeyPair::generate().expect("generate dpop");
    let dpop_b64 = dpop.to_pkcs8_b64();
    let dpop_dbg = format!("{dpop:?}");
    assert!(dpop_dbg.contains("DpopKeyPair"));
    assert!(dpop_dbg.contains("pkcs8_len"));
    assert!(!dpop_dbg.contains(&dpop_b64));
}

#[tokio::test]
async fn regression_http_errors_bound_json_details_and_suppress_raw_html_bodies() {
    let (base, server_task) = spawn_mock_http_server(move |req| {
        if req.target.contains("listRecords") {
            let huge_html = format!(
                "<!doctype html><html><body><h1>502 Bad Gateway</h1><p>{}</p></body></html>",
                "HTML_NOISE_".repeat(500)
            );
            return RawHttpResponse {
                status: "502 Bad Gateway",
                content_type: "text/html",
                extra_headers: Vec::new(),
                body: huge_html.into_bytes(),
            };
        }
        let long_msg = "M".repeat(600);
        RawHttpResponse::json(
            "400 Bad Request",
            json!({ "error": "InvalidRequest", "message": long_msg }),
        )
    })
    .await;

    let http = reqwest::Client::new();
    let mut session = AtprotoAccountSession {
        did: "did:plc:alice234".into(),
        handle: "alice.example.test".into(),
        pds_url: base,
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "jwt-1".into(),
            refresh_jwt: "jwt-r1".into(),
        }),
        publications: Vec::new(),
    };
    let mut client =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);

    let html_err = client
        .list_records("site.standard.publication", 10, None)
        .await
        .expect_err("502 must fail")
        .to_string();
    assert!(!html_err.contains("HTML_NOISE_"), "must not dump raw HTML: {html_err}");
    assert!(!html_err.contains("<html>"), "must not dump HTML markup: {html_err}");
    assert!(html_err.len() <= 350, "error must stay bounded: len {}", html_err.len());

    let json_err = client
        .create_record("site.standard.document", Some("3tid000000001"), json!({}))
        .await
        .expect_err("400 must fail")
        .to_string();
    assert!(json_err.contains("InvalidRequest"), "must extract JSON error: {json_err}");
    assert!(
        json_err.len() <= 380,
        "JSON error detail must be capped to 256 chars: len {} ({json_err})",
        json_err.len()
    );

    server_task.abort();
}

#[tokio::test]
async fn regression_atproto_identity_rejects_invalid_handles_dids_doc_id_and_unidirectional_alias() {
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);
    let doc_mode: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("ok"));
    let doc_mode_srv = Arc::clone(&doc_mode);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
        let mode = *doc_mode_srv.lock().unwrap();
        match (req.method.as_str(), parsed.path()) {
            ("GET", "/xrpc/com.atproto.identity.resolveHandle") => {
                RawHttpResponse::json("200 OK", json!({ "did": "did:plc:alice234" }))
            }
            ("GET", "/did:plc:alice234") => {
                let (doc_id, aliases) = match mode {
                    "wrong_id" => ("did:plc:other567", json!(["at://alice.example.test"])),
                    "missing_alias" => ("did:plc:alice234", json!(["at://someone-else.test"])),
                    _ => ("did:plc:alice234", json!(["at://alice.example.test"])),
                };
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "id": doc_id,
                        "alsoKnownAs": aliases,
                        "service": [{
                            "id": "#atproto_pds",
                            "type": "AtprotoPersonalDataServer",
                            "serviceEndpoint": format!("{base}/pds")
                        }]
                    }),
                )
            }
            ("POST", "/pds/xrpc/com.atproto.server.createSession") => RawHttpResponse::json(
                "200 OK",
                json!({
                    "did": "did:plc:wrong777",
                    "handle": "alice.example.test",
                    "accessJwt": "a1",
                    "refreshJwt": "r1"
                }),
            ),
            _ => RawHttpResponse::json("404 Not Found", json!({})),
        }
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let cfg = AtprotoClientConfig {
        client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };
    let http = reqwest::Client::new();

    for bad_handle in [
        "alice.example.test?x=1",
        "alice.example.test#frag",
        "a@b.example.test",
        "alice.example.test:443",
        "alice\\evil.test",
        "bad..example.test",
        "alice.123",
        "@@alice.example.test",
    ] {
        assert!(
            resolve_handle_and_pds(&http, bad_handle, &cfg).await.is_err(),
            "malformed handle `{bad_handle}` must be rejected"
        );
    }

    for bad_did in [
        "did:plc:",
        "did:plc:../admin",
        "did:plc:foo/bar",
        "did:plc:foo?a=1",
        "did:plc:foo#frag",
        "did:plc:ALICE234",
        "did:plc:alice189",
        "did:web:evil@internal.test",
        "did:web:example.com?a=1",
        "did:web:example.com#frag",
        "did:web:example.com/path",
    ] {
        assert!(
            resolve_handle_and_pds(&http, bad_did, &cfg).await.is_err(),
            "malformed DID `{bad_did}` must be rejected"
        );
    }

    // DID doc id mismatch rejected
    *doc_mode.lock().unwrap() = "wrong_id";
    assert!(
        resolve_handle_and_pds(&http, "did:plc:alice234", &cfg)
            .await
            .is_err(),
        "DID doc with mismatched `id` must be rejected"
    );

    // Unidirectional handle claim (missing from alsoKnownAs) rejected
    *doc_mode.lock().unwrap() = "missing_alias";
    assert!(
        resolve_handle_and_pds(&http, "alice.example.test", &cfg)
            .await
            .is_err(),
        "handle missing from DID doc alsoKnownAs must be rejected"
    );

    // create_legacy_session must verify parsed.did == resolved_did
    *doc_mode.lock().unwrap() = "ok";
    assert!(
        create_legacy_session(&http, "alice.example.test", "secret-pw", None, &cfg)
            .await
            .is_err(),
        "createSession returning a different DID must be rejected"
    );

    server_task.abort();
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum DiscoveryFault {
    #[default]
    None,
    ResourceMismatch,
    NonHttpsEndpoint,
    SwapIssuerAfterPar,
}

#[derive(Default)]
struct OAuthHardeningMode {
    discovery_fault: DiscoveryFault,
    token_mode: &'static str,
    par_completed: bool,
    refresh_mode: &'static str,
}

fn handle_oauth_hardening_request(
    req: &RawHttpRequest,
    base: &str,
    st: &mut OAuthHardeningMode,
) -> RawHttpResponse {
    let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
    match (req.method.as_str(), parsed.path()) {
        ("GET", "/did:plc:alice234") => RawHttpResponse::json(
            "200 OK",
            json!({
                "id": "did:plc:alice234",
                "alsoKnownAs": ["at://alice.example.test"],
                "service": [{
                    "id": "#atproto_pds",
                    "type": "AtprotoPersonalDataServer",
                    "serviceEndpoint": format!("{base}/pds")
                }]
            }),
        ),
        ("GET", "/pds/.well-known/oauth-protected-resource") => {
            let resource = if st.discovery_fault == DiscoveryFault::ResourceMismatch {
                "https://other-pds.example.test".to_owned()
            } else {
                format!("{base}/pds")
            };
            let auth_srv =
                if st.discovery_fault == DiscoveryFault::SwapIssuerAfterPar && st.par_completed {
                    format!("{base}/auth2")
                } else {
                    format!("{base}/auth")
                };
            RawHttpResponse::json(
                "200 OK",
                json!({
                    "resource": resource,
                    "authorization_servers": [auth_srv]
                }),
            )
        }
        ("GET", "/auth/.well-known/oauth-authorization-server") => {
            let token_ep = if st.discovery_fault == DiscoveryFault::NonHttpsEndpoint {
                "http://evil.example.test/token".to_owned()
            } else {
                format!("{base}/auth/token")
            };
            RawHttpResponse::json(
                "200 OK",
                json!({
                    "issuer": format!("{base}/auth"),
                    "authorization_endpoint": format!("{base}/auth/authorize"),
                    "token_endpoint": token_ep,
                    "pushed_authorization_request_endpoint": format!("{base}/auth/par")
                }),
            )
        }
        ("GET", "/auth2/.well-known/oauth-authorization-server") => RawHttpResponse::json(
            "200 OK",
            json!({
                "issuer": format!("{base}/auth2"),
                "authorization_endpoint": format!("{base}/auth2/authorize"),
                "token_endpoint": format!("{base}/auth2/token"),
                "pushed_authorization_request_endpoint": format!("{base}/auth2/par")
            }),
        ),
        ("POST", "/auth/par") => {
            st.par_completed = true;
            RawHttpResponse::json("201 Created", json!({ "request_uri": "urn:req:hardening" }))
        }
        ("POST", "/auth/token") => {
            let form = parse_form_body(&req.body);
            if form.get("grant_type").map(String::as_str) == Some("refresh_token") {
                return match st.refresh_mode {
                    "wrong_sub" => RawHttpResponse::json(
                        "200 OK",
                        json!({
                            "access_token": "at-new",
                            "token_type": "DPoP",
                            "sub": "did:plc:other567"
                        }),
                    ),
                    "wrong_type" => RawHttpResponse::json(
                        "200 OK",
                        json!({
                            "access_token": "at-new",
                            "token_type": "Bearer",
                            "sub": "did:plc:alice234"
                        }),
                    ),
                    _ => RawHttpResponse::json(
                        "200 OK",
                        json!({
                            "access_token": "at-new",
                            "token_type": "DPoP",
                            "sub": "did:plc:alice234"
                        }),
                    ),
                };
            }
            match st.token_mode {
                "missing_token_type" => RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "access_token": "at-1",
                        "sub": "did:plc:alice234",
                        "scope": "atproto"
                    }),
                ),
                "wrong_token_type" => RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "access_token": "at-1",
                        "token_type": "Bearer",
                        "sub": "did:plc:alice234",
                        "scope": "atproto"
                    }),
                ),
                "bad_scope" => RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "access_token": "at-1",
                        "token_type": "DPoP",
                        "sub": "did:plc:alice234",
                        "scope": "transition:generic"
                    }),
                ),
                _ => RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "access_token": "at-1",
                        "token_type": "DPoP",
                        "sub": "did:plc:alice234",
                        "scope": "atproto"
                    }),
                ),
            }
        }
        ("GET", "/pds/xrpc/com.atproto.repo.listRecords") => RawHttpResponse::json(
            "401 Unauthorized",
            json!({ "error": "ExpiredToken" }),
        ),
        _ => RawHttpResponse::json("404 Not Found", json!({})),
    }
}

#[tokio::test]
async fn regression_atproto_oauth_verifies_resource_https_token_type_scope_issuer_and_refresh() {
    let state = Arc::new(Mutex::new(OAuthHardeningMode::default()));
    let state_srv = Arc::clone(&state);
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        let mut st = state_srv.lock().unwrap();
        handle_oauth_hardening_request(&req, &base, &mut st)
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let http = reqwest::Client::new();
    let cfg = AtprotoClientConfig {
        client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };

    // 1. pr_meta.resource mismatch rejected
    state.lock().unwrap().discovery_fault = DiscoveryFault::ResourceMismatch;
    assert!(
        discover_atproto_oauth_servers_with_policy(&http, &format!("{base}/pds"), EndpointPolicy::LoopbackHttpForTests)
            .await
            .is_err(),
        "mismatched protected-resource `resource` must be rejected"
    );

    // 2. Non-HTTPS non-loopback endpoint rejected
    state.lock().unwrap().discovery_fault = DiscoveryFault::NonHttpsEndpoint;
    assert!(
        discover_atproto_oauth_servers_with_policy(&http, &format!("{base}/pds"), EndpointPolicy::LoopbackHttpForTests)
            .await
            .is_err(),
        "non-HTTPS non-loopback token_endpoint must be rejected"
    );

    // 3. Missing/wrong token_type, missing atproto scope, and sub->PDS->issuer mismatch rejected
    for (token_mode, fault) in [
        ("missing_token_type", DiscoveryFault::None),
        ("wrong_token_type", DiscoveryFault::None),
        ("bad_scope", DiscoveryFault::None),
        ("ok", DiscoveryFault::SwapIssuerAfterPar),
    ] {
        {
            let mut st = state.lock().unwrap();
            st.token_mode = token_mode;
            st.discovery_fault = fault;
            st.par_completed = false;
        }
        let pending = start_atproto_oauth(&http, "did:plc:alice234", &cfg)
            .await
            .expect("start oauth");
        let cb_url = format!(
            "{}?code=c1&state={}&iss={}",
            pending.redirect_uri,
            pending.pkce.state,
            url::form_urlencoded::byte_serialize(format!("{base}/auth").as_bytes())
                .collect::<String>()
        );
        let h = http.clone();
        tokio::spawn(async move {
            let _ = h.get(&cb_url).send().await;
        });
        assert!(
            complete_atproto_oauth(&http, pending, Duration::from_millis(500))
                .await
                .is_err(),
            "complete_atproto_oauth must reject ({token_mode})"
        );
    }

    // 4. Refresh response with mismatched `sub` or non-DPoP `token_type` rejected
    let dpop_b64 = DpopKeyPair::generate().unwrap().to_pkcs8_b64();
    for refresh_mode in ["wrong_sub", "wrong_type"] {
        state.lock().unwrap().refresh_mode = refresh_mode;
        let mut session = AtprotoAccountSession {
            did: "did:plc:alice234".into(),
            handle: "alice.example.test".into(),
            pds_url: format!("{base}/pds"),
            credentials: AtprotoCredentials::OAuth(OAuthSessionCredentials {
                client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
                issuer: format!("{base}/auth"),
                token_endpoint: format!("{base}/auth/token"),
                revocation_endpoint: None,
                access_token: "at-expired".into(),
                refresh_token: Some("rt-1".into()),
                dpop_pkcs8_b64: dpop_b64.clone(),
                auth_dpop_nonce: None,
                pds_dpop_nonce: None,
            }),
            publications: Vec::new(),
        };
        let mut client =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);
        assert!(
            client
                .list_records("site.standard.publication", 10, None)
                .await
                .is_err(),
            "refresh mode `{refresh_mode}` must be rejected"
        );
    }

    server_task.abort();
}

async fn serve_huge_blob_conn(mut sock: tokio::net::TcpStream) {
    let Some(req) = read_http_request(&mut sock).await else {
        return;
    };
    let (header, fill_byte, chunks) = if req.target.contains("cid=declared_huge") {
        (
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 2000000\r\nConnection: close\r\n\r\n",
            0u8,
            32usize,
        )
    } else if req.target.contains("cid=exact_declared") {
        (
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n",
            0xCDu8,
            16usize,
        )
    } else if req.target.contains("cid=exact_streamed") {
        (
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n",
            0xEFu8,
            16usize,
        )
    } else {
        (
            "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nConnection: close\r\n\r\n",
            0xABu8,
            17usize,
        )
    };
    let _ = sock.write_all(header.as_bytes()).await;
    let chunk = vec![fill_byte; 64 * 1024];
    for _ in 0..chunks {
        if sock.write_all(&chunk).await.is_err() {
            break;
        }
    }
}

#[tokio::test]
async fn regression_get_blob_enforces_content_length_and_streaming_size_cap() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");

    let server_task = tokio::spawn(async move {
        for _ in 0..4 {
            let Ok((sock, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(serve_huge_blob_conn(sock));
        }
    });

    let http = reqwest::Client::new();
    let mut session = AtprotoAccountSession {
        did: "did:plc:alice234".into(),
        handle: "alice.example.test".into(),
        pds_url: base,
        credentials: AtprotoCredentials::Legacy(LegacySessionCredentials {
            access_jwt: "jwt-1".into(),
            refresh_jwt: "jwt-r1".into(),
        }),
        publications: Vec::new(),
    };
    let mut client =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);

    assert!(
        client.get_blob("declared_huge").await.is_err(),
        "get_blob must reject Content-Length > 1_048_576"
    );
    assert!(
        client.get_blob("streamed_huge").await.is_err(),
        "get_blob must abort streaming response exceeding 1_048_576 bytes"
    );
    let exact_decl = client
        .get_blob("exact_declared")
        .await
        .expect("exact MAX_ICON_BYTES Content-Length must succeed");
    assert_eq!(exact_decl.len(), MAX_ICON_BYTES);
    let exact_stream = client
        .get_blob("exact_streamed")
        .await
        .expect("exact MAX_ICON_BYTES streamed body must succeed");
    assert_eq!(exact_stream.len(), MAX_ICON_BYTES);

    server_task.abort();
}

#[derive(Default)]
struct DpopEdgeState {
    scenario: &'static str,
    pds_calls: usize,
    refresh_calls: usize,
}

fn handle_dpop_edge_request(req: &RawHttpRequest, st: &mut DpopEdgeState) -> RawHttpResponse {
    if req.target.starts_with("/auth/token") {
        st.refresh_calls += 1;
        return RawHttpResponse::json(
            "200 OK",
            json!({
                "access_token": "at-rotated",
                "refresh_token": "rt-rotated",
                "token_type": "DPoP",
                "sub": "did:plc:alice234"
            }),
        )
        .with_header("DPoP-Nonce", "auth-n2");
    }
    st.pds_calls += 1;
    match st.scenario {
        "multi_www_auth" if st.pds_calls == 1 => RawHttpResponse {
            status: "401 Unauthorized",
            content_type: "text/plain",
            extra_headers: vec![
                ("WWW-Authenticate".into(), "Bearer realm=\"pds\"".into()),
                (
                    "WWW-Authenticate".into(),
                    "DPoP algs=\"ES256\", error=\"use_dpop_nonce\"".into(),
                ),
                ("DPoP-Nonce".into(), "pds-fresh-1".into()),
            ],
            body: Vec::new(),
        },
        "multi_www_auth" => RawHttpResponse::json("200 OK", json!({ "records": [] })),
        "invalid_dpop_proof" => RawHttpResponse {
            status: "401 Unauthorized",
            content_type: "text/plain",
            extra_headers: vec![(
                "WWW-Authenticate".into(),
                "DPoP error=\"invalid_dpop_proof\"".into(),
            )],
            body: Vec::new(),
        },
        "same_nonce" if st.pds_calls >= 3 => {
            RawHttpResponse::json("500 Internal Server Error", json!({ "error": "loop" }))
        }
        "same_nonce" => RawHttpResponse::json(
            "401 Unauthorized",
            json!({ "error": "use_dpop_nonce" }),
        )
        .with_header("DPoP-Nonce", "pds-fresh-1"),
        "refresh_then_fail" if st.pds_calls == 1 => {
            RawHttpResponse::json("401 Unauthorized", json!({ "error": "ExpiredToken" }))
        }
        "refresh_then_fail" => RawHttpResponse::json(
            "500 Internal Server Error",
            json!({ "error": "InternalServerError" }),
        ),
        _ => RawHttpResponse::json("404 Not Found", json!({})),
    }
}

#[tokio::test]
async fn regression_dpop_multi_www_authenticate_narrow_401_same_nonce_and_dirty_flag() {
    let state = Arc::new(Mutex::new(DpopEdgeState::default()));
    let state_srv = Arc::clone(&state);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let mut st = state_srv.lock().unwrap();
        handle_dpop_edge_request(&req, &mut st)
    })
    .await;

    let http = reqwest::Client::new();
    let dpop_b64 = DpopKeyPair::generate().unwrap().to_pkcs8_b64();
    let mut session = AtprotoAccountSession {
        did: "did:plc:alice234".into(),
        handle: "alice.example.test".into(),
        pds_url: base.clone(),
        credentials: AtprotoCredentials::OAuth(OAuthSessionCredentials {
            client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
            issuer: format!("{base}/auth"),
            token_endpoint: format!("{base}/auth/token"),
            revocation_endpoint: None,
            access_token: "at-1".into(),
            refresh_token: Some("rt-1".into()),
            dpop_pkcs8_b64: dpop_b64,
            auth_dpop_nonce: None,
            pds_dpop_nonce: None,
        }),
        publications: Vec::new(),
    };
    let mut client =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);
    assert!(!client.is_credentials_dirty());

    // 1. Multiple WWW-Authenticate headers: second carries use_dpop_nonce -> retry succeeds & sets dirty
    state.lock().unwrap().scenario = "multi_www_auth";
    let page = client
        .list_records("site.standard.publication", 10, None)
        .await
        .expect("multi-header use_dpop_nonce retry must succeed");
    assert!(page.records.is_empty());
    assert!(client.is_credentials_dirty());
    assert!(client.take_credentials_dirty());
    assert!(!client.is_credentials_dirty());

    // 2. Non-expiry 401 (invalid_dpop_proof) must NOT burn refresh token
    {
        let mut st = state.lock().unwrap();
        st.scenario = "invalid_dpop_proof";
        st.pds_calls = 0;
        st.refresh_calls = 0;
    }
    assert!(
        client
            .list_records("site.standard.publication", 10, None)
            .await
            .is_err()
    );
    assert_eq!(
        state.lock().unwrap().refresh_calls,
        0,
        "invalid_dpop_proof must not trigger refresh token exchange"
    );

    // 3. Same DPoP-Nonce returned on use_dpop_nonce must NOT loop/retry identically
    {
        let mut st = state.lock().unwrap();
        st.scenario = "same_nonce";
        st.pds_calls = 0;
    }
    assert!(
        client
            .list_records("site.standard.publication", 10, None)
            .await
            .is_err()
    );
    assert_eq!(
        state.lock().unwrap().pds_calls,
        1,
        "identical DPoP-Nonce must not retry"
    );

    // 4. Token refresh rotates credentials, subsequent PDS 500 fails -> credentials_dirty stays true!
    {
        let mut st = state.lock().unwrap();
        st.scenario = "refresh_then_fail";
        st.pds_calls = 0;
        st.refresh_calls = 0;
    }
    assert!(
        client
            .list_records("site.standard.publication", 10, None)
            .await
            .is_err()
    );
    assert_eq!(state.lock().unwrap().refresh_calls, 1);
    assert!(
        client.is_credentials_dirty(),
        "rotated credentials must mark client dirty even when follow-up XRPC fails"
    );

    server_task.abort();
}

// ============================================================================
// Mutation-hardening behavioral specifications (`oauth`, `auth`, `client`)
// ============================================================================

#[tokio::test]
async fn bdd_loopback_callback_handles_empty_params_long_headers_and_16kib_cap() {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(1))
        .build()
        .expect("http client");

    // 1. Empty optional query values (`iss=&error=`) are ignored cleanly when `state` matches.
    let l1 = LoopbackCallbackListener::bind("/callback").expect("bind l1");
    let u1 = l1.redirect_uri().to_owned();
    let t1 =
        tokio::task::spawn_blocking(move || l1.wait_for_callback("st-1", Duration::from_millis(500)));
    let resp1 = http
        .get(format!("{u1}?code=valid-code&state=st-1&iss=&error="))
        .send()
        .await
        .expect("send l1");
    assert_eq!(resp1.status().as_u16(), 200);
    let p1 = t1.await.unwrap().expect("empty optional params ok");
    assert_eq!(p1.code, "valid-code");
    assert_eq!(p1.state.as_deref(), Some("st-1"));
    assert_eq!(p1.iss, None);

    // 2. Empty `code=` with matching state is treated as missing authorization code (400 + Auth error).
    let l2 = LoopbackCallbackListener::bind("/callback").expect("bind l2");
    let u2 = l2.redirect_uri().to_owned();
    let t2 =
        tokio::task::spawn_blocking(move || l2.wait_for_callback("st-2", Duration::from_millis(500)));
    let resp2 = http
        .get(format!("{u2}?state=st-2&code="))
        .send()
        .await
        .expect("send l2");
    assert_eq!(resp2.status().as_u16(), 400);
    assert!(matches!(t2.await.unwrap(), Err(IntegrationError::Auth(_))));

    // 3. Empty `error_description=` with matching state does not append a trailing colon/blank description.
    let l3 = LoopbackCallbackListener::bind("/callback").expect("bind l3");
    let u3 = l3.redirect_uri().to_owned();
    let t3 =
        tokio::task::spawn_blocking(move || l3.wait_for_callback("st-3", Duration::from_millis(500)));
    let _ = http
        .get(format!("{u3}?state=st-3&error=access_denied&error_description="))
        .send()
        .await
        .expect("send l3");
    let err3 = t3.await.unwrap().expect_err("error must fail").to_string();
    assert!(err3.ends_with("(access_denied)"), "unexpected err: {err3}");

    // 4. Multi-chunk callback request (> 2 KiB, < 16 KiB) succeeds intact.
    let long_code = "c".repeat(2500);
    let l4 = LoopbackCallbackListener::bind("/callback").expect("bind l4");
    let u4 = l4.redirect_uri().to_owned();
    let t4 =
        tokio::task::spawn_blocking(move || l4.wait_for_callback("st-4", Duration::from_millis(500)));
    let resp4 = http
        .get(format!("{u4}?state=st-4&code={long_code}"))
        .send()
        .await
        .expect("send l4");
    assert_eq!(resp4.status().as_u16(), 200);
    let p4 = t4.await.unwrap().expect("2.5 KiB code accepted");
    assert_eq!(p4.code, long_code);

    // 5. Request head reading stops strictly at 16 KiB (parameters past byte 16,384 are not read).
    let l5 = LoopbackCallbackListener::bind("/callback").expect("bind l5");
    let u5 = Url::parse(l5.redirect_uri()).expect("parse u5");
    let port5 = u5.port().expect("port5");
    let t5 =
        tokio::task::spawn_blocking(move || l5.wait_for_callback("st-5", Duration::from_millis(200)));
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port5))
        .await
        .expect("connect l5");
    let prefix = "GET /callback?state=st-5&pad=";
    let pad_len = (16 * 1024) - prefix.len();
    let raw_req = format!(
        "{prefix}{}&code=past16k HTTP/1.1\r\nHost: 127.0.0.1:{port5}\r\n\r\n",
        "a".repeat(pad_len)
    );
    stream.write_all(raw_req.as_bytes()).await.expect("write l5");
    let _ = stream.shutdown().await;
    let res5 = t5.await.unwrap();
    assert!(
        res5.is_err(),
        "query parameter past 16 KiB cap must not be parsed: {res5:?}"
    );
}

#[test]
fn bdd_secret_json_propagates_non_notfound_io_errors_and_handles_bare_filenames() {
    let dir = tempfile::TempDir::new().expect("tempdir");

    // Non-NotFound I/O error (directory path) must propagate as Err(Io), not Ok(None)/Ok(()).
    let load_dir = load_secret_json::<TestSecretRecord>(dir.path());
    assert!(
        matches!(load_dir, Err(IntegrationError::Io(_))),
        "load_secret_json on directory must fail with Io error: {load_dir:?}"
    );
    let del_dir = delete_secret_json(dir.path());
    assert!(
        matches!(del_dir, Err(IntegrationError::Io(_))),
        "delete_secret_json on directory must fail with Io error: {del_dir:?}"
    );

    // Bare relative filename (where `path.parent()` is `Some("")`) persists cleanly in CWD.
    struct CwdGuard(PathBuf);
    impl Drop for CwdGuard {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }
    let orig_cwd = std::env::current_dir().expect("orig cwd");
    std::env::set_current_dir(dir.path()).expect("chdir tempdir");
    let _guard = CwdGuard(orig_cwd);

    let bare = Path::new("bare_creds.json");
    let rec = TestSecretRecord {
        account: "bare@example.test".into(),
        token: "tok-bare".into(),
        nonce: None,
    };
    save_secret_json(bare, &rec).expect("save bare filename");
    let loaded = load_secret_json::<TestSecretRecord>(bare).expect("load bare");
    assert_eq!(loaded, Some(rec));
    delete_secret_json(bare).expect("delete bare");
}

#[test]
fn bdd_default_atproto_client_id_respects_env_override_and_ignores_blank() {
    struct EnvGuard(Option<String>);
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            // SAFETY: single-test isolated env var (`FOLIO_ATPROTO_CLIENT_ID` is unused elsewhere).
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var("FOLIO_ATPROTO_CLIENT_ID", v),
                    None => std::env::remove_var("FOLIO_ATPROTO_CLIENT_ID"),
                }
            }
        }
    }
    let _guard = EnvGuard(std::env::var("FOLIO_ATPROTO_CLIENT_ID").ok());

    // SAFETY: isolated to this test; no other test reads `FOLIO_ATPROTO_CLIENT_ID`.
    unsafe { std::env::remove_var("FOLIO_ATPROTO_CLIENT_ID") };
    assert_eq!(default_atproto_client_id(), DEFAULT_ATPROTO_CLIENT_ID);

    // SAFETY: isolated to this test.
    unsafe { std::env::set_var("FOLIO_ATPROTO_CLIENT_ID", "   \t  ") };
    assert_eq!(default_atproto_client_id(), DEFAULT_ATPROTO_CLIENT_ID);

    // SAFETY: isolated to this test.
    unsafe {
        std::env::set_var(
            "FOLIO_ATPROTO_CLIENT_ID",
            "  https://custom.example.test/meta.json  ",
        );
    }
    assert_eq!(
        default_atproto_client_id(),
        "https://custom.example.test/meta.json"
    );
}

#[tokio::test]
async fn bdd_atproto_handle_and_did_validation_enforces_rfc_limits_before_network() {
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);
    let last_handle: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let last_handle_srv = Arc::clone(&last_handle);
    let req_count: Arc<Mutex<usize>> = Arc::new(Mutex::new(0));
    let req_count_srv = Arc::clone(&req_count);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        *req_count_srv.lock().unwrap() += 1;
        let base = base_srv.lock().unwrap().clone();
        let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
        match parsed.path() {
            "/xrpc/com.atproto.identity.resolveHandle" => {
                let h = parsed
                    .query_pairs()
                    .find(|(k, _)| k == "handle")
                    .map(|(_, v)| v.into_owned())
                    .unwrap_or_default();
                *last_handle_srv.lock().unwrap() = h;
                RawHttpResponse::json("200 OK", json!({ "did": "did:plc:valid234" }))
            }
            "/did:plc:valid234" => {
                let h = last_handle_srv.lock().unwrap().clone();
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "id": "did:plc:valid234",
                        "alsoKnownAs": [format!("at://{h}")],
                        "service": [{
                            "id": "#atproto_pds",
                            "type": "AtprotoPersonalDataServer",
                            "serviceEndpoint": format!("{base}/pds")
                        }]
                    }),
                )
            }
            _ => RawHttpResponse::json("404 Not Found", json!({})),
        }
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let cfg = AtprotoClientConfig {
        client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };
    let http = reqwest::Client::new();

    // Valid handles: 2-label, internal hyphens, 63-char label, 253-char total.
    let label63 = "a".repeat(63);
    let handle253 = format!(
        "{}.{}.{}.{}.com",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(57)
    );
    assert_eq!(handle253.len(), 253);
    for valid_handle in [
        "a.io".to_owned(),
        "my-blog.example-site.org".to_owned(),
        format!("{label63}.com"),
        handle253,
    ] {
        let res = resolve_handle_and_pds(&http, &valid_handle, &cfg).await;
        assert!(res.is_ok(), "valid handle `{valid_handle}` failed: {res:?}");
    }

    // Invalid handles MUST fail before hitting the network (req_count stays 0).
    let handle254 = format!(
        "{}.{}.{}.{}.com",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(58)
    );
    assert_eq!(handle254.len(), 254);
    let label64 = format!("{}.com", "a".repeat(64));
    for invalid_handle in [
        "café.example.com",
        handle254.as_str(),
        "localhost",
        label64.as_str(),
        "-abc.example.com",
        "abc-.example.com",
        "a_b.example.com",
    ] {
        *req_count.lock().unwrap() = 0;
        let res = resolve_handle_and_pds(&http, invalid_handle, &cfg).await;
        assert!(res.is_err(), "invalid handle `{invalid_handle}` must fail");
        assert_eq!(
            *req_count.lock().unwrap(),
            0,
            "invalid handle `{invalid_handle}` must be rejected before network call"
        );
    }

    // Invalid DIDs MUST fail with Protocol error and zero network calls.
    for invalid_did in ["did:plc:", "did:plc:INVALID", "did:foo:bar"] {
        *req_count.lock().unwrap() = 0;
        let res = resolve_handle_and_pds(&http, invalid_did, &cfg).await;
        assert!(
            matches!(res, Err(IntegrationError::Protocol(_))),
            "invalid DID `{invalid_did}` must return Protocol error, got {res:?}"
        );
        assert_eq!(*req_count.lock().unwrap(), 0);
    }

    server_task.abort();
}

#[tokio::test]
async fn bdd_atproto_did_web_validation_and_port_parsing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let accepted = Arc::new(Mutex::new(0usize));
    let accepted_srv = Arc::clone(&accepted);
    let accept_task = tokio::spawn(async move {
        while let Ok((sock, _)) = listener.accept().await {
            *accepted_srv.lock().unwrap() += 1;
            drop(sock);
        }
    });

    let http = reqwest::Client::builder()
        .resolve("didweb.test", SocketAddr::from(([127, 0, 0, 1], 0)))
        .resolve("localhost", SocketAddr::from(([127, 0, 0, 1], 0)))
        .resolve("xyzzy", SocketAddr::from(([127, 0, 0, 1], 0)))
        .timeout(Duration::from_millis(500))
        .build()
        .expect("http client");
    let prod_cfg = AtprotoClientConfig::default();
    let cfg = AtprotoClientConfig {
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
        ..AtprotoClientConfig::default()
    };

    // Production policy rejects localhost and custom ports in did:web without touching network.
    for blocked_in_prod in [
        format!("did:web:localhost%3A{port}"),
        format!("did:web:didweb.test%3a{port}"),
        "did:web:127.0.0.1".to_owned(),
    ] {
        let before = *accepted.lock().unwrap();
        let res = resolve_handle_and_pds(&http, &blocked_in_prod, &prod_cfg).await;
        assert!(
            matches!(res, Err(IntegrationError::Protocol(_))),
            "production did:web must reject `{blocked_in_prod}`: {res:?}"
        );
        assert_eq!(*accepted.lock().unwrap(), before);
    }

    // Test-only LoopbackHttpForTests policy allows localhost/domain with %3A/%3a port.
    for valid_with_port in [
        format!("did:web:localhost%3A{port}"),
        format!("did:web:didweb.test%3a{port}"),
    ] {
        let before = *accepted.lock().unwrap();
        let res = resolve_handle_and_pds(&http, &valid_with_port, &cfg).await;
        assert!(
            matches!(res, Err(IntegrationError::Http(_))),
            "valid `{valid_with_port}` should pass validation and fail at TLS/HTTP: {res:?}"
        );
        assert!(
            *accepted.lock().unwrap() > before,
            "valid `{valid_with_port}` must connect to local port {port}"
        );
    }

    // Valid did:web without port and with 5-digit port 65535 pass validation (reach network -> Http).
    for valid_other in ["did:web:didweb.test", "did:web:localhost%3a65535"] {
        let res = resolve_handle_and_pds(&http, valid_other, &cfg).await;
        assert!(
            matches!(res, Err(IntegrationError::Http(_))),
            "valid `{valid_other}` must pass validation and return Http error: {res:?}"
        );
    }

    // Invalid did:web inputs MUST be rejected with Protocol error without connecting.
    let before_invalid = *accepted.lock().unwrap();
    for invalid_did_web in [
        "did:web:",
        "did:web:a b.test",
        "did:web:a\x07b.test",
        "did:web:a:b.test",
        "did:web:localhost",
        "did:web:notdomain%3A443",
        "did:web:localhost%3A",
        "did:web:localhost%3A0",
        "did:web:localhost%3A000080",
        "did:web:localhost%3A+80",
        "did:web:localhost%3A99999",
        "did:web:bad%20host.test",
    ] {
        let res = resolve_handle_and_pds(&http, invalid_did_web, &cfg).await;
        assert!(
            matches!(res, Err(IntegrationError::Protocol(_))),
            "invalid `{invalid_did_web}` must fail with Protocol error: {res:?}"
        );
    }
    assert_eq!(*accepted.lock().unwrap(), before_invalid);

    accept_task.abort();
}

#[tokio::test]
async fn bdd_atproto_pds_service_selection_and_discovery_https_validation() {
    let base_holder: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let base_srv = Arc::clone(&base_holder);
    let rev_mode: Arc<Mutex<&'static str>> = Arc::new(Mutex::new("https"));
    let rev_mode_srv = Arc::clone(&rev_mode);

    let (base, server_task) = spawn_mock_http_server(move |req| {
        let base = base_srv.lock().unwrap().clone();
        let parsed = Url::parse(&format!("{base}{}", req.target)).unwrap();
        match parsed.path() {
            "/did:plc:byid2345" => RawHttpResponse::json(
                "200 OK",
                json!({
                    "id": "did:plc:byid2345",
                    "service": [
                        { "id": "#other", "type": "OtherType", "serviceEndpoint": "https://wrong.example.test" },
                        { "id": "#atproto_pds", "type": "CustomType", "serviceEndpoint": "https://pds-by-id.example.test/" }
                    ]
                }),
            ),
            "/did:plc:byfull23" => RawHttpResponse::json(
                "200 OK",
                json!({
                    "id": "did:plc:byfull23",
                    "service": [
                        { "id": "#other", "type": "OtherType", "serviceEndpoint": "https://wrong.example.test" },
                        { "id": "did:plc:byfull23#atproto_pds", "type": "CustomType", "serviceEndpoint": "https://pds-by-full.example.test" }
                    ]
                }),
            ),
            "/did:plc:bytype23" => RawHttpResponse::json(
                "200 OK",
                json!({
                    "id": "did:plc:bytype23",
                    "service": [
                        { "id": "#other", "type": "OtherType", "serviceEndpoint": "https://wrong.example.test" },
                        { "id": "#custom_pds", "type": "AtprotoPersonalDataServer", "serviceEndpoint": "https://pds-by-type.example.test" }
                    ]
                }),
            ),
            "/pds/.well-known/oauth-protected-resource" => RawHttpResponse::json(
                "200 OK",
                json!({
                    "resource": format!("{base}/pds"),
                    "authorization_servers": [format!("{base}/auth")]
                }),
            ),
            "/auth/.well-known/oauth-authorization-server" => {
                let (auth_ep, rev) = match *rev_mode_srv.lock().unwrap() {
                    "https" => (
                        "https://auth.example.test/authorize",
                        json!("https://auth.example.test/revoke"),
                    ),
                    "ep_user" => ("https://user@auth.example.test/authorize", Value::Null),
                    "ep_pass" => ("https://:pass@auth.example.test/authorize", Value::Null),
                    "ep_frag" => ("https://auth.example.test/authorize#frag", Value::Null),
                    _ => ("https://auth.example.test/authorize", json!("   ")),
                };
                RawHttpResponse::json(
                    "200 OK",
                    json!({
                        "issuer": format!("{base}/auth"),
                        "authorization_endpoint": auth_ep,
                        "token_endpoint": format!("{base}/auth/token"),
                        "pushed_authorization_request_endpoint": format!("{base}/auth/par"),
                        "revocation_endpoint": rev
                    }),
                )
            }
            _ => RawHttpResponse::json("404 Not Found", json!({})),
        }
    })
    .await;
    *base_holder.lock().unwrap() = base.clone();

    let cfg = AtprotoClientConfig {
        client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
        scope: DEFAULT_ATPROTO_OAUTH_SCOPE.into(),
        plc_directory_url: base.clone(),
        public_api_url: base.clone(),
        endpoint_policy: EndpointPolicy::LoopbackHttpForTests,
    };
    let http = reqwest::Client::new();

    // PDS service selection works independently by `#atproto_pds`, `<did>#atproto_pds`, and type.
    let (_, _, pds1) = resolve_handle_and_pds(&http, "did:plc:byid2345", &cfg)
        .await
        .expect("by #atproto_pds");
    assert_eq!(pds1, "https://pds-by-id.example.test");
    let (_, _, pds2) = resolve_handle_and_pds(&http, "did:plc:byfull23", &cfg)
        .await
        .expect("by full id");
    assert_eq!(pds2, "https://pds-by-full.example.test");
    let (_, _, pds3) = resolve_handle_and_pds(&http, "did:plc:bytype23", &cfg)
        .await
        .expect("by type");
    assert_eq!(pds3, "https://pds-by-type.example.test");

    // Discovery rejects endpoints containing user, password, or fragment individually.
    for bad_mode in ["ep_user", "ep_pass", "ep_frag"] {
        *rev_mode.lock().unwrap() = bad_mode;
        let res = discover_atproto_oauth_servers_with_policy(&http, &format!("{base}/pds"), EndpointPolicy::LoopbackHttpForTests).await;
        assert!(
            matches!(res, Err(IntegrationError::Protocol(_))),
            "authorization_endpoint mode `{bad_mode}` must be rejected, got {res:?}"
        );
    }

    // Discovery accepts HTTPS endpoints + revocation_endpoint, and treats blank revocation as None.
    *rev_mode.lock().unwrap() = "https";
    let disc_https = discover_atproto_oauth_servers_with_policy(&http, &format!("{base}/pds"), EndpointPolicy::LoopbackHttpForTests)
        .await
        .expect("discover https endpoints");
    assert_eq!(
        disc_https.authorization_endpoint,
        "https://auth.example.test/authorize"
    );
    assert_eq!(
        disc_https.revocation_endpoint.as_deref(),
        Some("https://auth.example.test/revoke")
    );

    *rev_mode.lock().unwrap() = "blank";
    let disc_blank = discover_atproto_oauth_servers_with_policy(&http, &format!("{base}/pds"), EndpointPolicy::LoopbackHttpForTests)
        .await
        .expect("discover blank revocation");
    assert_eq!(disc_blank.revocation_endpoint, None);

    server_task.abort();
}

#[derive(Default)]
struct ClientEdgeState {
    scenario: &'static str,
    pds_calls: usize,
    refresh_calls: usize,
    seen_cursors: Vec<Option<String>>,
    seen_custom_header: bool,
}

fn handle_client_edge_request(req: &RawHttpRequest, st: &mut ClientEdgeState) -> RawHttpResponse {
    if req.target == "/probe" {
        st.seen_custom_header = req
            .headers
            .get("x-folio-probe")
            .is_some_and(|v| v == "ok");
        return RawHttpResponse::json("200 OK", json!({ "ok": true }));
    }
    if req.target.starts_with("/auth/token") {
        st.refresh_calls += 1;
        return match st.scenario {
            "refresh_fail_same_nonce" => {
                RawHttpResponse::json("400 Bad Request", json!({ "error": "invalid_grant" }))
            }
            "refresh_fail_new_nonce" => {
                RawHttpResponse::json("400 Bad Request", json!({ "error": "invalid_grant" }))
                    .with_header("DPoP-Nonce", "auth-rotated-on-fail")
            }
            _ => RawHttpResponse::json(
                "200 OK",
                json!({
                    "access_token": format!("at-rot-{}", st.refresh_calls),
                    "refresh_token": format!("rt-rot-{}", st.refresh_calls),
                    "token_type": "DPoP",
                    "sub": "did:plc:alice234"
                }),
            ),
        };
    }
    st.pds_calls += 1;
    let parsed = Url::parse(&format!("http://127.0.0.1{}", req.target)).unwrap();
    let cur = parsed
        .query_pairs()
        .find(|(k, _)| k == "cursor")
        .map(|(_, v)| v.into_owned());
    st.seen_cursors.push(cur);

    match st.scenario {
        "cursor_ok" => RawHttpResponse::json("200 OK", json!({ "records": [] })),
        "unquoted_nonce_ok" if st.pds_calls == 1 => RawHttpResponse {
            status: "401 Unauthorized",
            content_type: "text/plain",
            extra_headers: vec![
                (
                    "WWW-Authenticate".into(),
                    "DPoP realm=\"pds\", error=use_dpop_nonce_v2, error=use_dpop_nonce".into(),
                ),
                ("DPoP-Nonce".into(), "pds-unq-1".into()),
            ],
            body: Vec::new(),
        },
        "unquoted_nonce_ok" => RawHttpResponse::json("200 OK", json!({ "records": [] })),
        "unquoted_prefix_only" => RawHttpResponse {
            status: "401 Unauthorized",
            content_type: "text/plain",
            extra_headers: vec![
                ("WWW-Authenticate".into(), "DPoP error=use_dpop_nonce_v2".into()),
                ("DPoP-Nonce".into(), "pds-unq-2".into()),
            ],
            body: Vec::new(),
        },
        "rotating_nonce" if st.pds_calls <= 3 => {
            RawHttpResponse::json("401 Unauthorized", json!({ "error": "use_dpop_nonce" }))
                .with_header("DPoP-Nonce", &format!("pds-rot-{}", st.pds_calls))
        }
        "rotating_nonce" => RawHttpResponse::json("500 Internal Server Error", json!({})),
        "expired_400_json" if st.pds_calls == 1 => {
            RawHttpResponse::json("400 Bad Request", json!({ "error": "ExpiredToken" }))
        }
        "expired_400_json" => RawHttpResponse::json("200 OK", json!({ "records": [] })),
        "expired_401_header" if st.pds_calls == 1 => RawHttpResponse {
            status: "401 Unauthorized",
            content_type: "text/plain",
            extra_headers: vec![("WWW-Authenticate".into(), "DPoP error=\"invalid_token\"".into())],
            body: Vec::new(),
        },
        "expired_401_header" => RawHttpResponse::json("200 OK", json!({ "records": [] })),
        "refresh_fail_same_nonce" | "refresh_fail_new_nonce" => {
            RawHttpResponse::json("401 Unauthorized", json!({ "error": "ExpiredToken" }))
        }
        "status_403" => RawHttpResponse::json("403 Forbidden", json!({ "error": "Forbidden" })),
        "status_500" => RawHttpResponse::json("500 Internal Server Error", json!({})),
        _ => RawHttpResponse::json("404 Not Found", json!({})),
    }
}

#[tokio::test]
async fn bdd_atproto_client_cursor_http_accessor_unquoted_dpop_expiry_and_status_errors() {
    let state = Arc::new(Mutex::new(ClientEdgeState::default()));
    let state_srv = Arc::clone(&state);
    let (base, server_task) = spawn_mock_http_server(move |req| {
        let mut st = state_srv.lock().unwrap();
        handle_client_edge_request(&req, &mut st)
    })
    .await;

    let mut default_headers = reqwest::header::HeaderMap::new();
    default_headers.insert(
        "x-folio-probe",
        reqwest::header::HeaderValue::from_static("ok"),
    );
    let http = reqwest::Client::builder()
        .default_headers(default_headers)
        .build()
        .expect("http");
    let dpop_b64 = DpopKeyPair::generate().unwrap().to_pkcs8_b64();
    let mut session = AtprotoAccountSession {
        did: "did:plc:alice234".into(),
        handle: "alice.example.test".into(),
        pds_url: base.clone(),
        credentials: AtprotoCredentials::OAuth(OAuthSessionCredentials {
            client_id: DEFAULT_ATPROTO_CLIENT_ID.into(),
            issuer: format!("{base}/auth"),
            token_endpoint: format!("{base}/auth/token"),
            revocation_endpoint: None,
            access_token: "at-1".into(),
            refresh_token: Some("rt-1".into()),
            dpop_pkcs8_b64: dpop_b64,
            auth_dpop_nonce: None,
            pds_dpop_nonce: None,
        }),
        publications: Vec::new(),
    };
    let mut client =
        AtprotoClient::new(&http, &mut session).with_endpoint_policy(EndpointPolicy::LoopbackHttpForTests);

    // 1. `http()` returns the caller's configured client, and `list_records` forwards non-empty cursor.
    let probe = client.http().get(format!("{base}/probe")).send().await.expect("probe");
    assert_eq!(probe.status().as_u16(), 200);
    assert!(state.lock().unwrap().seen_custom_header);

    state.lock().unwrap().scenario = "cursor_ok";
    client.list_records("site.standard.publication", 10, Some("cur-2")).await.expect("cur-2");
    client.list_records("site.standard.publication", 10, Some("")).await.expect("empty cur");
    assert_eq!(
        state.lock().unwrap().seen_cursors,
        vec![Some("cur-2".to_owned()), None]
    );

    // 2. Unquoted WWW-Authenticate skips prefix collision and matches exact `error=use_dpop_nonce`.
    {
        let mut st = state.lock().unwrap();
        st.scenario = "unquoted_nonce_ok";
        st.pds_calls = 0;
    }
    client.list_records("site.standard.publication", 10, None).await.expect("unquoted retry");
    assert_eq!(state.lock().unwrap().pds_calls, 2);

    {
        let mut st = state.lock().unwrap();
        st.scenario = "unquoted_prefix_only";
        st.pds_calls = 0;
    }
    let err_unq = client.list_records("site.standard.publication", 10, None).await.expect_err("no match");
    assert!(matches!(err_unq, IntegrationError::Auth(_)));
    assert_eq!(state.lock().unwrap().pds_calls, 1);

    // 3. Rotating DPoP nonces on consecutive 401s retry at most once (2 total calls).
    {
        let mut st = state.lock().unwrap();
        st.scenario = "rotating_nonce";
        st.pds_calls = 0;
    }
    let err_rot = client.list_records("site.standard.publication", 10, None).await.expect_err("cap retries");
    assert!(matches!(err_rot, IntegrationError::Auth(_)));
    assert_eq!(state.lock().unwrap().pds_calls, 2);

    // 4. Token expiry via 400 JSON ExpiredToken and 401 WWW-Authenticate invalid_token both refresh.
    for sc in ["expired_400_json", "expired_401_header"] {
        {
            let mut st = state.lock().unwrap();
            st.scenario = sc;
            st.pds_calls = 0;
        }
        client.list_records("site.standard.publication", 10, None).await.expect(sc);
        assert_eq!(state.lock().unwrap().pds_calls, 2, "scenario {sc} must refresh and retry");
    }

    // 5. Failed refresh leaves dirty=false when auth_dpop_nonce is unchanged, dirty=true when rotated.
    let _ = client.take_credentials_dirty();
    state.lock().unwrap().scenario = "refresh_fail_same_nonce";
    assert!(client.list_records("site.standard.publication", 10, None).await.is_err());
    assert!(!client.is_credentials_dirty());

    state.lock().unwrap().scenario = "refresh_fail_new_nonce";
    assert!(client.list_records("site.standard.publication", 10, None).await.is_err());
    assert!(client.is_credentials_dirty());
    let _ = client.take_credentials_dirty();

    // 6. Status error mapping: 403 -> Auth, 500 -> Http.
    state.lock().unwrap().scenario = "status_403";
    assert!(matches!(
        client.list_records("site.standard.publication", 10, None).await,
        Err(IntegrationError::Auth(_))
    ));
    state.lock().unwrap().scenario = "status_500";
    assert!(matches!(
        client.list_records("site.standard.publication", 10, None).await,
        Err(IntegrationError::Http(_))
    ));

    server_task.abort();
}
