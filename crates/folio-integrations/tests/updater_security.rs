use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use folio_core::sha256_hex;
use folio_integrations::updater::{
    DEFAULT_GITHUB_RELEASES_API_URL, GitHubRelease, GitHubReleaseAsset, ReleaseUpdateInfo,
    SignaturePolicy, UpdaterConfig, UpdaterOriginPolicy, build_updater_http_client,
    check_for_appimage_update, download_verify_and_install_appimage, expected_appimage_asset_name,
    is_appimage_dir_writable, parse_semver, resolve_appimage_target_with_base,
    resolve_env_api_url, select_release_update, select_release_update_with_policy,
    validate_release_html_url, validate_updater_api_url, validate_updater_download_url,
    verify_sha256sums_signature,
};
use proptest::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct MockRoute {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    chunked_without_length: bool,
}

impl MockRoute {
    fn ok(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body,
            chunked_without_length: false,
        }
    }

    fn redirect(location: String) -> Self {
        Self {
            status: 302,
            headers: vec![("Location".into(), location)],
            body: Vec::new(),
            chunked_without_length: false,
        }
    }
}

async fn serve_mock_connection(mut stream: tokio::net::TcpStream, routes: Arc<HashMap<String, MockRoute>>) {
    let mut buf = vec![0u8; 8192];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let path = req
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let Some(route) = routes.get(path) else {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            .await;
        return;
    };
    let mut head = format!("HTTP/1.1 {} Status\r\n", route.status);
    for (k, v) in &route.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if route.chunked_without_length {
        head.push_str("Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
        let _ = stream.write_all(head.as_bytes()).await;
        for chunk in route.body.chunks(8192) {
            let chunk_hdr = format!("{:x}\r\n", chunk.len());
            if stream.write_all(chunk_hdr.as_bytes()).await.is_err()
                || stream.write_all(chunk).await.is_err()
                || stream.write_all(b"\r\n").await.is_err()
            {
                return;
            }
        }
        let _ = stream.write_all(b"0\r\n\r\n").await;
    } else {
        head.push_str(&format!(
            "Content-Length: {}\r\nConnection: close\r\n\r\n",
            route.body.len()
        ));
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(&route.body).await;
    }
}

async fn spawn_mock_server(
    routes: HashMap<String, MockRoute>,
) -> (u16, String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback mock server");
    let addr = listener.local_addr().expect("local addr");
    let routes = Arc::new(routes);

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_mock_connection(stream, Arc::clone(&routes)));
        }
    });

    (addr.port(), format!("http://{addr}"), handle)
}

fn generate_test_ed25519() -> (Ed25519KeyPair, [u8; 32]) {
    let key = Ed25519KeyPair::generate().expect("generate ed25519 test keypair");
    let pub_bytes: [u8; 32] = key
        .public_key()
        .as_ref()
        .try_into()
        .expect("32-byte ed25519 public key");
    (key, pub_bytes)
}

#[test]
fn regression_updater_url_allowlist_and_env_override_block_untrusted_origins() {
    let prod = UpdaterOriginPolicy::GitHubReleases;

    assert!(validate_updater_api_url(DEFAULT_GITHUB_RELEASES_API_URL, &prod).is_ok());
    for bad_api in [
        "http://api.github.com/repos/alexispurslane/folio/releases/latest",
        "https://attacker.example/latest.json",
        "https://github.com/alexispurslane/folio/releases/latest",
        "https://user:pass@api.github.com/repos/alexispurslane/folio/releases/latest",
        "http://127.0.0.1:8080/latest.json",
        "file:///etc/passwd",
    ] {
        assert!(
            validate_updater_api_url(bad_api, &prod).is_err(),
            "production API URL validator must reject {bad_api}"
        );
    }

    for good_dl in [
        "https://github.com/alexispurslane/folio/releases/download/v0.6.0/Folio-v0.6.0-x86_64.AppImage",
        "https://objects.githubusercontent.com/github-production-release-asset-123/foo",
        "https://release-assets.githubusercontent.com/github-production-release-asset-123/bar",
        "https://api.github.com/repos/alexispurslane/folio/releases/assets/123",
    ] {
        assert!(
            validate_updater_download_url(good_dl, &prod).is_ok(),
            "production download URL validator must allow {good_dl}"
        );
    }

    for bad_dl in [
        "http://github.com/alexispurslane/folio/releases/download/v0.6.0/Folio.AppImage",
        "https://evil.github.com.attacker.example/Folio.AppImage",
        "https://user@github.com/alexispurslane/folio/releases/download/v0.6.0/Folio.AppImage",
        "https://127.0.0.1/Folio.AppImage",
        "https://169.254.169.254/latest/meta-data/",
        "file:///tmp/Folio.AppImage",
    ] {
        assert!(
            validate_updater_download_url(bad_dl, &prod).is_err(),
            "production download URL validator must reject {bad_dl}"
        );
    }

    assert!(
        validate_release_html_url(
            "https://github.com/alexispurslane/folio/releases/tag/v0.6.0",
            &prod
        )
        .is_ok()
    );
    for bad_html in [
        "file:///etc/passwd",
        "javascript:alert(1)",
        "http://github.com/alexispurslane/folio/releases/tag/v0.6.0",
        "https://objects.githubusercontent.com/foo",
        "https://attacker.example/releases/tag/v0.6.0",
    ] {
        assert!(
            validate_release_html_url(bad_html, &prod).is_err(),
            "html_url validator must reject {bad_html}"
        );
    }

    // Release build mode ignores FOLIO_UPDATE_API_URL completely.
    let (rel_url, rel_policy) =
        resolve_env_api_url(Some("http://attacker.example/latest.json"), false)
            .expect("release ignores env override");
    assert_eq!(rel_url, DEFAULT_GITHUB_RELEASES_API_URL);
    assert_eq!(rel_policy, UpdaterOriginPolicy::GitHubReleases);

    // Debug build mode rejects arbitrary remote hosts and accepts only GitHub HTTPS or loopback.
    assert!(resolve_env_api_url(Some("http://attacker.example/latest.json"), true).is_err());
    let (dbg_loop_url, dbg_loop_policy) =
        resolve_env_api_url(Some("http://127.0.0.1:4321/releases/latest"), true)
            .expect("debug allows explicit loopback");
    assert_eq!(dbg_loop_url, "http://127.0.0.1:4321/releases/latest");
    assert_eq!(
        dbg_loop_policy,
        UpdaterOriginPolicy::LoopbackMock { port: 4321 }
    );
}

#[tokio::test]
async fn regression_updater_blocks_cross_origin_redirects_and_oversized_chunked_responses() {
    let tmp = tempdir().expect("tempdir");
    let appimage_path = tmp.path().join("Folio.AppImage");
    fs::write(&appimage_path, b"\x7fELF-old").expect("write old");

    // Victim server on a distinct port: redirect MUST NEVER reach it.
    let victim_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind victim");
    let victim_port = victim_listener.local_addr().expect("victim addr").port();
    let victim_hits = Arc::new(AtomicUsize::new(0));
    let hits_bg = Arc::clone(&victim_hits);
    let victim_handle = tokio::spawn(async move {
        while let Ok((_sock, _)) = victim_listener.accept().await {
            hits_bg.fetch_add(1, Ordering::SeqCst);
        }
    });

    let mut routes = HashMap::new();
    routes.insert(
        "/redirect-api".into(),
        MockRoute::redirect(format!("http://127.0.0.1:{victim_port}/evil.json")),
    );
    routes.insert(
        "/huge-json".into(),
        MockRoute {
            status: 200,
            headers: Vec::new(),
            body: vec![b' '; 2 * 1024 * 1024], // 2 MiB > 1 MiB cap, chunked with no Content-Length
            chunked_without_length: true,
        },
    );
    routes.insert(
        "/huge-sums".into(),
        MockRoute {
            status: 200,
            headers: Vec::new(),
            body: vec![b'a'; 512 * 1024], // 512 KiB > 256 KiB cap, chunked
            chunked_without_length: true,
        },
    );
    let (port, base, server) = spawn_mock_server(routes).await;
    let policy = UpdaterOriginPolicy::LoopbackMock { port };
    let client = build_updater_http_client(Duration::from_secs(5), policy.clone());

    let redirect_cfg = UpdaterConfig {
        releases_api_url: format!("{base}/redirect-api"),
        current_version: parse_semver("0.4.0").expect("0.4.0"),
        target_arch: "x86_64".into(),
        appimage_path: appimage_path.clone(),
        origin_policy: policy.clone(),
        signature_policy: SignaturePolicy::UnconfiguredFailClosed,
    };
    assert!(
        check_for_appimage_update(&client, &redirect_cfg, None)
            .await
            .is_err(),
        "cross-port redirect must be blocked by updater redirect policy"
    );
    assert_eq!(
        victim_hits.load(Ordering::SeqCst),
        0,
        "zero TCP packets may hit redirected non-allowlisted target"
    );

    let huge_json_cfg = UpdaterConfig {
        releases_api_url: format!("{base}/huge-json"),
        ..redirect_cfg.clone()
    };
    assert!(
        check_for_appimage_update(&client, &huge_json_cfg, None)
            .await
            .is_err(),
        "oversized chunked release JSON must fail before unbounded buffering"
    );

    let (_key, pubkey) = generate_test_ed25519();
    let huge_sums_cfg = UpdaterConfig {
        signature_policy: SignaturePolicy::RequireEd25519(pubkey),
        ..redirect_cfg
    };
    let asset_name = expected_appimage_asset_name("v0.5.0", "x86_64");
    let info = ReleaseUpdateInfo {
        tag_name: "v0.5.0".into(),
        version: parse_semver("0.5.0").expect("0.5.0"),
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.5.0".into(),
        body: String::new(),
        asset_name: asset_name.clone(),
        asset_url: format!("{base}/{asset_name}"),
        asset_size: None,
        checksums_url: Some(format!("{base}/huge-sums")),
        signature_url: Some(format!("{base}/SHA256SUMS.txt.sig")),
    };
    assert!(
        download_verify_and_install_appimage(
            &client,
            &huge_sums_cfg,
            &info,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
        .is_err(),
        "oversized chunked SHA256SUMS.txt must fail bounded streaming read"
    );

    server.abort();
    victim_handle.abort();
}

#[tokio::test]
async fn regression_ed25519_signature_verification_and_fail_closed_policy() {
    let tmp = tempdir().expect("tempdir");
    let appimage_path = tmp.path().join("Folio.AppImage");
    let original = b"\x7fELF-original-0.4.0".to_vec();
    fs::write(&appimage_path, &original).expect("write original");

    let (good_key, good_pub) = generate_test_ed25519();
    let (wrong_key, _wrong_pub) = generate_test_ed25519();

    let new_bytes = b"\x7fELF\x02\x01\x01\x00signed-payload".to_vec();
    let digest = sha256_hex(&new_bytes);
    let asset_name = expected_appimage_asset_name("v0.5.0", "x86_64");
    let sums_bytes = format!("{digest}  {asset_name}\n").into_bytes();
    let good_sig_raw = good_key.sign(&sums_bytes).as_ref().to_vec();
    let good_sig_hex = hex::encode(&good_sig_raw).into_bytes();
    let wrong_sig_raw = wrong_key.sign(&sums_bytes).as_ref().to_vec();

    // Unit-level signature verification accepts raw 64-byte and hex-encoded valid signatures,
    // and rejects tampered data or wrong keys.
    assert!(verify_sha256sums_signature(&sums_bytes, &good_sig_raw, &good_pub).is_ok());
    assert!(verify_sha256sums_signature(&sums_bytes, &good_sig_hex, &good_pub).is_ok());
    assert!(verify_sha256sums_signature(b"tampered", &good_sig_raw, &good_pub).is_err());
    assert!(verify_sha256sums_signature(&sums_bytes, &wrong_sig_raw, &good_pub).is_err());

    let mut routes = HashMap::new();
    routes.insert(format!("/{asset_name}"), MockRoute::ok(new_bytes.clone()));
    routes.insert("/SHA256SUMS.txt".into(), MockRoute::ok(sums_bytes));
    routes.insert("/good.sig".into(), MockRoute::ok(good_sig_raw));
    routes.insert("/wrong.sig".into(), MockRoute::ok(wrong_sig_raw));
    let (port, base, server) = spawn_mock_server(routes).await;
    let policy = UpdaterOriginPolicy::LoopbackMock { port };
    let client = build_updater_http_client(Duration::from_secs(5), policy.clone());

    let base_info = ReleaseUpdateInfo {
        tag_name: "v0.5.0".into(),
        version: parse_semver("0.5.0").expect("0.5.0"),
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.5.0".into(),
        body: String::new(),
        asset_name,
        asset_url: format!("{base}/Folio-v0.5.0-x86_64.AppImage"),
        asset_size: Some(new_bytes.len() as u64),
        checksums_url: Some(format!("{base}/SHA256SUMS.txt")),
        signature_url: Some(format!("{base}/good.sig")),
    };

    // 1. UnconfiguredFailClosed refuses unsigned/unpinned installs.
    let unconfigured_cfg = UpdaterConfig {
        releases_api_url: format!("{base}/releases/latest"),
        current_version: parse_semver("0.4.0").expect("0.4.0"),
        target_arch: "x86_64".into(),
        appimage_path: appimage_path.clone(),
        origin_policy: policy.clone(),
        signature_policy: SignaturePolicy::UnconfiguredFailClosed,
    };
    assert!(
        download_verify_and_install_appimage(
            &client,
            &unconfigured_cfg,
            &base_info,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
        .is_err(),
        "UnconfiguredFailClosed must refuse automatic AppImage replacement"
    );
    assert_eq!(fs::read(&appimage_path).expect("intact"), original);

    // 2. RequireEd25519 rejects missing signature_url and wrong-key signature.
    let pinned_cfg = UpdaterConfig {
        signature_policy: SignaturePolicy::RequireEd25519(good_pub),
        ..unconfigured_cfg
    };
    let missing_sig_info = ReleaseUpdateInfo {
        signature_url: None,
        ..base_info.clone()
    };
    assert!(
        download_verify_and_install_appimage(
            &client,
            &pinned_cfg,
            &missing_sig_info,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
        .is_err(),
        "missing SHA256SUMS.txt.sig must fail"
    );

    let wrong_sig_info = ReleaseUpdateInfo {
        signature_url: Some(format!("{base}/wrong.sig")),
        ..base_info.clone()
    };
    assert!(
        download_verify_and_install_appimage(
            &client,
            &pinned_cfg,
            &wrong_sig_info,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
        .is_err(),
        "wrong Ed25519 signature must fail"
    );
    assert_eq!(fs::read(&appimage_path).expect("intact"), original);

    // 3. Valid Ed25519 signature installs cleanly.
    download_verify_and_install_appimage(
        &client,
        &pinned_cfg,
        &base_info,
        Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
    .await
    .expect("valid Ed25519 signed update must succeed");
    assert_eq!(fs::read(&appimage_path).expect("updated"), new_bytes);

    server.abort();
}

#[tokio::test]
async fn regression_int07_preserves_0700_mode_follows_safe_symlink_resolves_relative_and_blocks_downgrade_or_prerelease()
{
    let tmp = tempdir().expect("tempdir");

    // 1. Relative AppImage filename resolves against base dir cleanly (instead of parent() == "").
    let rel_file = tmp.path().join("Folio-rel.AppImage");
    fs::write(&rel_file, b"\x7fELF-rel").expect("write rel");
    let resolved_rel = resolve_appimage_target_with_base(Path::new("Folio-rel.AppImage"), tmp.path())
        .expect("relative AppImage filename must resolve cleanly");
    assert_eq!(
        resolved_rel,
        fs::canonicalize(&rel_file).expect("canonical rel")
    );

    // 2. Private 0o700 mode preserved via fchmod, and symlink target updated without clobbering symlink.
    let target_dir = tmp.path().join("Applications");
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&target_dir).expect("mkdir target");
    fs::create_dir_all(&bin_dir).expect("mkdir bin");
    let real_target = target_dir.join("Folio-real.AppImage");
    let link_path = bin_dir.join("Folio.AppImage");
    fs::write(&real_target, b"\x7fELF-old").expect("write target");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        fs::set_permissions(&real_target, fs::Permissions::from_mode(0o700))
            .expect("chmod 0700");
        symlink(&real_target, &link_path).expect("create symlink");
    }
    assert!(is_appimage_dir_writable(&link_path));

    let (key, pubkey) = generate_test_ed25519();
    let new_bytes = b"\x7fELF\x02\x01\x01\x00updated-via-symlink".to_vec();
    let asset_name = expected_appimage_asset_name("v0.6.0", "x86_64");
    let sums = format!("{}  {asset_name}\n", sha256_hex(&new_bytes)).into_bytes();
    let sig = key.sign(&sums).as_ref().to_vec();

    let mut routes = HashMap::new();
    routes.insert(format!("/{asset_name}"), MockRoute::ok(new_bytes.clone()));
    routes.insert("/SHA256SUMS.txt".into(), MockRoute::ok(sums));
    routes.insert("/SHA256SUMS.txt.sig".into(), MockRoute::ok(sig));
    let (port, base, server) = spawn_mock_server(routes).await;
    let policy = UpdaterOriginPolicy::LoopbackMock { port };
    let client = build_updater_http_client(Duration::from_secs(5), policy.clone());

    let cfg = UpdaterConfig {
        releases_api_url: format!("{base}/releases/latest"),
        current_version: parse_semver("0.5.0").expect("0.5.0"),
        target_arch: "x86_64".into(),
        appimage_path: link_path.clone(),
        origin_policy: policy.clone(),
        signature_policy: SignaturePolicy::RequireEd25519(pubkey),
    };
    let info = ReleaseUpdateInfo {
        tag_name: "v0.6.0".into(),
        version: parse_semver("0.6.0").expect("0.6.0"),
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.6.0".into(),
        body: String::new(),
        asset_name: asset_name.clone(),
        asset_url: format!("{base}/{asset_name}"),
        asset_size: Some(new_bytes.len() as u64),
        checksums_url: Some(format!("{base}/SHA256SUMS.txt")),
        signature_url: Some(format!("{base}/SHA256SUMS.txt.sig")),
    };

    download_verify_and_install_appimage(
        &client,
        &cfg,
        &info,
        Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
    .await
    .expect("update through same-owner symlink must succeed");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert!(
            fs::symlink_metadata(&link_path)
                .expect("lstat symlink")
                .file_type()
                .is_symlink(),
            "symlink itself must remain a symlink (not clobbered by rename)"
        );
        let mode = fs::metadata(&real_target)
            .expect("target metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            mode, 0o700,
            "private 0o700 AppImage must NOT be widened to 0o755"
        );
    }
    assert_eq!(fs::read(&real_target).expect("read target"), new_bytes);

    // 3. Prerelease tag is rejected on stable channel even when GitHub's `prerelease` flag is false.
    let misflagged_pre = GitHubRelease {
        tag_name: "v0.7.0-rc.1".into(),
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.7.0-rc.1".into(),
        body: None,
        draft: false,
        prerelease: false,
        assets: vec![GitHubReleaseAsset {
            name: expected_appimage_asset_name("v0.7.0-rc.1", "x86_64"),
            browser_download_url:
                "https://github.com/alexispurslane/folio/releases/download/v0.7.0-rc.1/Folio-v0.7.0-rc.1-x86_64.AppImage"
                    .into(),
            size: Some(100),
        }],
    };
    assert_eq!(
        select_release_update(&misflagged_pre, &parse_semver("0.5.0").expect("0.5.0"), "x86_64")
            .expect("ok none"),
        None,
        "stable users must not receive prerelease SemVer tags even when release.prerelease is false"
    );

    // 4. Wildcard asset fallback is gone: older-version asset in a newer release tag is NOT picked.
    let mismatched_asset_release = GitHubRelease {
        tag_name: "v0.7.0".into(),
        html_url: "https://github.com/alexispurslane/folio/releases/tag/v0.7.0".into(),
        body: None,
        draft: false,
        prerelease: false,
        assets: vec![GitHubReleaseAsset {
            name: expected_appimage_asset_name("v0.4.0", "x86_64"),
            browser_download_url:
                "https://github.com/alexispurslane/folio/releases/download/v0.7.0/Folio-v0.4.0-x86_64.AppImage"
                    .into(),
            size: Some(100),
        }],
    };
    assert_eq!(
        select_release_update_with_policy(
            &mismatched_asset_release,
            &parse_semver("0.5.0").expect("0.5.0"),
            "x86_64",
            &UpdaterOriginPolicy::GitHubReleases,
        )
        .expect("ok none"),
        None,
        "release must match exact expected tag+arch asset filename"
    );

    // 5. Downgrade guard inside download_verify_and_install_appimage rejects stale/equal/older version.
    let downgrade_info = ReleaseUpdateInfo {
        tag_name: "v0.4.0".into(),
        version: parse_semver("0.4.0").expect("0.4.0"),
        asset_name: expected_appimage_asset_name("v0.4.0", "x86_64"),
        ..info
    };
    assert!(
        download_verify_and_install_appimage(
            &client,
            &cfg,
            &downgrade_info,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
        .is_err(),
        "download_verify_and_install_appimage must refuse downgrade or equal version"
    );

    server.abort();
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        cases: 64,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_ed25519_signature_roundtrip_accepts_exact_and_rejects_any_single_bit_flip(
        payload in prop::collection::vec(any::<u8>(), 1..1024),
        flip_idx in any::<prop::sample::Index>(),
        flip_bit in 0u8..8,
        use_hex in any::<bool>(),
    ) {
        let (key, pubkey) = generate_test_ed25519();
        let raw_sig = key.sign(&payload).as_ref().to_vec();
        let encoded = if use_hex {
            hex::encode(&raw_sig).into_bytes()
        } else {
            raw_sig.clone()
        };
        prop_assert!(verify_sha256sums_signature(&payload, &encoded, &pubkey).is_ok());

        let mut tampered_payload = payload.clone();
        let i = flip_idx.index(tampered_payload.len());
        tampered_payload[i] ^= 1u8 << flip_bit;
        prop_assert!(verify_sha256sums_signature(&tampered_payload, &encoded, &pubkey).is_err());

        let mut tampered_sig = raw_sig;
        let si = flip_idx.index(tampered_sig.len());
        tampered_sig[si] ^= 1u8 << flip_bit;
        prop_assert!(verify_sha256sums_signature(&payload, &tampered_sig, &pubkey).is_err());
    }
}
