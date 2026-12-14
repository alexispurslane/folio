use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use folio_core::sha256_hex;
use folio_integrations::updater::{
    GitHubRelease, GitHubReleaseAsset, SemVer, SignaturePolicy, UpdateCheckOutcome, UpdaterConfig,
    UpdaterOriginPolicy, build_updater_http_client, check_for_appimage_update,
    download_verify_and_install_appimage, expected_appimage_asset_name, is_appimage_dir_writable,
    parse_semver, parse_sha256sums, select_release_update_with_policy,
};
use proptest::prelude::*;
use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

struct MockRoute {
    status: u16,
    etag: Option<String>,
    body: Vec<u8>,
}

async fn spawn_mock_release_server(
    routes: HashMap<String, MockRoute>,
) -> (u16, String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock update server");
    let addr = listener.local_addr().expect("local addr");
    let routes = Arc::new(routes);

    let handle = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let req_etag = req.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("if-none-match")
                        .then(|| v.trim().to_owned())
                });

                let Some(route) = routes.get(path) else {
                    let _ = stream
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                        .await;
                    return;
                };

                if let (Some(want), Some(got)) = (route.etag.as_deref(), req_etag.as_deref())
                    && want == got
                {
                    let resp = format!(
                        "HTTP/1.1 304 Not Modified\r\nETag: {want}\r\nContent-Length: 0\r\n\r\n"
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                let etag_hdr = route
                    .etag
                    .as_deref()
                    .map(|e| format!("ETag: {e}\r\n"))
                    .unwrap_or_default();
                let reason = match route.status {
                    200 => "OK",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let head = format!(
                    "HTTP/1.1 {} {reason}\r\n{etag_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    route.status,
                    route.body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&route.body).await;
            });
        }
    });

    (addr.port(), format!("http://{addr}"), handle)
}

fn test_ed25519_keypair() -> (Ed25519KeyPair, [u8; 32]) {
    let key = Ed25519KeyPair::generate().expect("generate test ed25519 keypair");
    let pubkey: [u8; 32] = key
        .public_key()
        .as_ref()
        .try_into()
        .expect("32-byte ed25519 public key");
    (key, pubkey)
}

async fn serve_etag_release_connection(mut stream: tokio::net::TcpStream, body_bytes: Vec<u8>) {
    let mut buf = vec![0u8; 8192];
    let n = stream.read(&mut buf).await.unwrap_or(0);
    if n == 0 {
        return;
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let req_etag = req.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.eq_ignore_ascii_case("if-none-match")
            .then(|| v.trim().to_owned())
    });
    if req_etag.as_deref() == Some("\"etag-v050\"") {
        let _ = stream
            .write_all(
                b"HTTP/1.1 304 Not Modified\r\nETag: \"etag-v050\"\r\nContent-Length: 0\r\n\r\n",
            )
            .await;
        return;
    }
    let head = format!(
        "HTTP/1.1 200 OK\r\nETag: \"etag-v050\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&body_bytes).await;
}

#[tokio::test]
async fn check_for_update_detects_newer_release_honors_etag_304_and_skips_draft_or_older() {
    let tmp = tempdir().expect("tempdir");
    let appimage_path = tmp.path().join("Folio-v0.4.0-x86_64.AppImage");
    fs::write(&appimage_path, b"\x7fELF-old").expect("write old appimage");

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock update server");
    let addr = listener.local_addr().expect("local addr");
    let port = addr.port();
    let base = format!("http://{addr}");

    let release_json = serde_json::json!({
        "tag_name": "v0.5.0",
        "html_url": "https://github.com/alexispurslane/folio/releases/tag/v0.5.0",
        "body": "Release notes for v0.5.0",
        "draft": false,
        "prerelease": false,
        "assets": [
            {
                "name": "Folio-v0.5.0-x86_64.AppImage",
                "browser_download_url": format!("{base}/Folio-v0.5.0-x86_64.AppImage"),
                "size": 123456
            },
            {
                "name": "SHA256SUMS.txt",
                "browser_download_url": format!("{base}/SHA256SUMS.txt"),
                "size": 128
            },
            {
                "name": "SHA256SUMS.txt.sig",
                "browser_download_url": format!("{base}/SHA256SUMS.txt.sig"),
                "size": 64
            }
        ]
    });

    let body_bytes = serde_json::to_vec(&release_json).expect("json");
    let server = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve_etag_release_connection(stream, body_bytes.clone()));
        }
    });

    let policy = UpdaterOriginPolicy::LoopbackMock { port };
    let cfg = UpdaterConfig {
        releases_api_url: format!("{base}/releases/latest"),
        current_version: parse_semver("0.4.0").expect("0.4.0"),
        target_arch: "x86_64".into(),
        appimage_path,
        origin_policy: policy.clone(),
        signature_policy: SignaturePolicy::UnconfiguredFailClosed,
    };
    let client = build_updater_http_client(Duration::from_secs(5), policy.clone());

    // First check returns UpdateAvailable with ETag.
    let first = check_for_appimage_update(&client, &cfg, None)
        .await
        .expect("first update check");
    let (info, etag) = match first {
        UpdateCheckOutcome::UpdateAvailable { info, etag } => (info, etag),
        other => panic!("expected UpdateAvailable, got {other:?}"),
    };
    assert_eq!(info.tag_name, "v0.5.0");
    assert_eq!(info.asset_name, "Folio-v0.5.0-x86_64.AppImage");
    assert!(info.signature_url.is_some());
    assert_eq!(etag.as_deref(), Some("\"etag-v050\""));

    // Repeating with the same ETag receives 304 Not Modified -> UpToDate with same ETag.
    let second = check_for_appimage_update(&client, &cfg, etag.as_deref())
        .await
        .expect("304 check");
    assert_eq!(
        second,
        UpdateCheckOutcome::UpToDate {
            etag: Some("\"etag-v050\"".into()),
        }
    );

    // Draft, prerelease, or older versions are skipped by select_release_update_with_policy.
    let mut draft_rel: GitHubRelease =
        serde_json::from_value(release_json.clone()).expect("parse release");
    draft_rel.draft = true;
    assert_eq!(
        select_release_update_with_policy(&draft_rel, &cfg.current_version, "x86_64", &policy)
            .expect("draft"),
        None
    );

    let older = parse_semver("0.5.0").expect("0.5.0");
    let live_rel: GitHubRelease = serde_json::from_value(release_json).expect("parse release");
    assert_eq!(
        select_release_update_with_policy(&live_rel, &older, "x86_64", &policy)
            .expect("equal version"),
        None
    );

    server.abort();
}

#[tokio::test]
async fn download_verify_and_install_atomically_replaces_appimage_with_0755_and_zero_temp_files() {
    let tmp = tempdir().expect("tempdir");
    let appimage_path = tmp.path().join("Folio.AppImage");
    fs::write(&appimage_path, b"\x7fELF-old-version-0.4.0").expect("write old appimage");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&appimage_path, fs::Permissions::from_mode(0o755))
            .expect("chmod initial 0755");
    }
    assert!(is_appimage_dir_writable(&appimage_path));

    let (signing_key, pubkey) = test_ed25519_keypair();
    let mut new_bytes = b"\x7fELF\x02\x01\x01\x00".to_vec();
    new_bytes.extend_from_slice(&vec![0x5a; 32 * 1024]);
    let digest = sha256_hex(&new_bytes);
    let asset_name = expected_appimage_asset_name("v0.5.0", "x86_64");
    let sums_body = format!("{digest}  {asset_name}\n").into_bytes();
    let sig_body = signing_key.sign(&sums_body).as_ref().to_vec();

    let mut routes = HashMap::new();
    routes.insert(
        format!("/{asset_name}"),
        MockRoute {
            status: 200,
            etag: None,
            body: new_bytes.clone(),
        },
    );
    routes.insert(
        "/SHA256SUMS.txt".into(),
        MockRoute {
            status: 200,
            etag: None,
            body: sums_body,
        },
    );
    routes.insert(
        "/SHA256SUMS.txt.sig".into(),
        MockRoute {
            status: 200,
            etag: None,
            body: sig_body,
        },
    );
    let (port, base, server) = spawn_mock_release_server(routes).await;
    let policy = UpdaterOriginPolicy::LoopbackMock { port };

    let release = GitHubRelease {
        tag_name: "v0.5.0".into(),
        html_url: format!("{base}/releases/v0.5.0"),
        body: Some("Notes".into()),
        draft: false,
        prerelease: false,
        assets: vec![
            GitHubReleaseAsset {
                name: asset_name.clone(),
                browser_download_url: format!("{base}/{asset_name}"),
                size: Some(new_bytes.len() as u64),
            },
            GitHubReleaseAsset {
                name: "SHA256SUMS.txt".into(),
                browser_download_url: format!("{base}/SHA256SUMS.txt"),
                size: Some(100),
            },
            GitHubReleaseAsset {
                name: "SHA256SUMS.txt.sig".into(),
                browser_download_url: format!("{base}/SHA256SUMS.txt.sig"),
                size: Some(64),
            },
        ],
    };
    let current = parse_semver("0.4.0").expect("0.4.0");
    let info = select_release_update_with_policy(&release, &current, "x86_64", &policy)
        .expect("select")
        .expect("available");
    let cfg = UpdaterConfig {
        releases_api_url: format!("{base}/releases/latest"),
        current_version: current,
        target_arch: "x86_64".into(),
        appimage_path: appimage_path.clone(),
        origin_policy: policy.clone(),
        signature_policy: SignaturePolicy::RequireEd25519(pubkey),
    };
    let client = build_updater_http_client(Duration::from_secs(5), policy);

    let mut seen_bytes = 0u64;
    let installed = download_verify_and_install_appimage(
        &client,
        &cfg,
        &info,
        Arc::new(AtomicBool::new(false)),
        |downloaded, _total| {
            seen_bytes = downloaded;
        },
    )
    .await
    .expect("download, verify, and atomically install");

    assert_eq!(installed, fs::canonicalize(&appimage_path).expect("canonical"));
    assert_eq!(seen_bytes, new_bytes.len() as u64);
    assert_eq!(fs::read(&appimage_path).expect("read replaced"), new_bytes);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&appimage_path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o755, "replaced AppImage must be executable (0755)");
    }

    let remaining_entries: Vec<_> = fs::read_dir(tmp.path())
        .expect("read dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        remaining_entries,
        vec!["Folio.AppImage".to_owned()],
        "atomic swap must leave zero orphan temp files"
    );

    server.abort();
}

#[tokio::test]
async fn download_rejects_mismatched_sha256_or_non_elf_payload_and_preserves_existing_appimage() {
    let tmp = tempdir().expect("tempdir");
    let appimage_path = tmp.path().join("Folio.AppImage");
    let original = b"\x7fELF-intact-original".to_vec();
    fs::write(&appimage_path, &original).expect("write original");

    let (signing_key, pubkey) = test_ed25519_keypair();
    let bad_html = b"<html>502 Bad Gateway</html>".to_vec();
    let bad_html_sha = sha256_hex(&bad_html);
    let elf_payload = b"\x7fELF-tampered-payload".to_vec();
    let wrong_sha = "0".repeat(64);

    let asset_name = expected_appimage_asset_name("v0.5.0", "x86_64");
    let wrong_sums = format!("{wrong_sha}  {asset_name}\n").into_bytes();
    let wrong_sums_sig = signing_key.sign(&wrong_sums).as_ref().to_vec();
    let non_elf_sums = format!("{bad_html_sha}  {asset_name}\n").into_bytes();
    let non_elf_sums_sig = signing_key.sign(&non_elf_sums).as_ref().to_vec();

    let mut routes = HashMap::new();
    for (path, body) in [
        ("/bad-sha.AppImage", elf_payload),
        ("/wrong-sums.txt", wrong_sums),
        ("/wrong-sums.txt.sig", wrong_sums_sig),
        ("/non-elf.AppImage", bad_html),
        ("/non-elf-sums.txt", non_elf_sums),
        ("/non-elf-sums.txt.sig", non_elf_sums_sig),
    ] {
        routes.insert(
            path.into(),
            MockRoute {
                status: 200,
                etag: None,
                body,
            },
        );
    }
    let (port, base, server) = spawn_mock_release_server(routes).await;
    let policy = UpdaterOriginPolicy::LoopbackMock { port };

    let cfg = UpdaterConfig {
        releases_api_url: format!("{base}/releases/latest"),
        current_version: parse_semver("0.4.0").expect("0.4.0"),
        target_arch: "x86_64".into(),
        appimage_path: appimage_path.clone(),
        origin_policy: policy.clone(),
        signature_policy: SignaturePolicy::RequireEd25519(pubkey),
    };
    let client = build_updater_http_client(Duration::from_secs(5), policy);

    // Case 1: SHA-256 mismatch
    let bad_sha_info = folio_integrations::updater::ReleaseUpdateInfo {
        tag_name: "v0.5.0".into(),
        version: parse_semver("0.5.0").expect("0.5.0"),
        html_url: format!("{base}/releases/v0.5.0"),
        body: String::new(),
        asset_name: asset_name.clone(),
        asset_url: format!("{base}/bad-sha.AppImage"),
        asset_size: None,
        checksums_url: Some(format!("{base}/wrong-sums.txt")),
        signature_url: Some(format!("{base}/wrong-sums.txt.sig")),
    };
    let err1 = download_verify_and_install_appimage(
        &client,
        &cfg,
        &bad_sha_info,
        Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
    .await
    .expect_err("SHA-256 mismatch must fail");
    assert!(err1.to_ascii_lowercase().contains("sha-256") || err1.to_ascii_lowercase().contains("checksum"));
    assert_eq!(fs::read(&appimage_path).expect("original intact"), original);

    // Case 2: Non-ELF payload even if checksum matches
    let non_elf_info = folio_integrations::updater::ReleaseUpdateInfo {
        asset_url: format!("{base}/non-elf.AppImage"),
        checksums_url: Some(format!("{base}/non-elf-sums.txt")),
        signature_url: Some(format!("{base}/non-elf-sums.txt.sig")),
        ..bad_sha_info.clone()
    };
    let err2 = download_verify_and_install_appimage(
        &client,
        &cfg,
        &non_elf_info,
        Arc::new(AtomicBool::new(false)),
        |_, _| {},
    )
    .await
    .expect_err("non-ELF download must be rejected");
    assert!(err2.to_ascii_lowercase().contains("elf") || err2.to_ascii_lowercase().contains("appimage"));
    assert_eq!(fs::read(&appimage_path).expect("original intact"), original);

    // Case 3: Missing SHA256SUMS.txt or canceled token
    let no_sums_info = folio_integrations::updater::ReleaseUpdateInfo {
        checksums_url: None,
        ..bad_sha_info.clone()
    };
    assert!(
        download_verify_and_install_appimage(
            &client,
            &cfg,
            &no_sums_info,
            Arc::new(AtomicBool::new(false)),
            |_, _| {},
        )
        .await
        .is_err(),
        "missing SHA256SUMS.txt must refuse unverified install"
    );

    assert!(
        download_verify_and_install_appimage(
            &client,
            &cfg,
            &bad_sha_info,
            Arc::new(AtomicBool::new(true)),
            |_, _| {},
        )
        .await
        .is_err(),
        "pre-canceled token must abort cleanly"
    );

    let remaining_entries: Vec<_> = fs::read_dir(tmp.path())
        .expect("read dir")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        remaining_entries,
        vec!["Folio.AppImage".to_owned()],
        "rejected downloads must leave zero temp files"
    );

    server.abort();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_semver_parsing_and_total_ordering_handles_v_prefix_and_prereleases(
        maj_a in 0u64..100,
        min_a in 0u64..100,
        pat_a in 0u64..100,
        maj_b in 0u64..100,
        min_b in 0u64..100,
        pat_b in 0u64..100,
        with_v in any::<bool>(),
    ) {
        let s_a = if with_v {
            format!("v{maj_a}.{min_a}.{pat_a}")
        } else {
            format!("{maj_a}.{min_a}.{pat_a}")
        };
        let s_b = format!("v{maj_b}.{min_b}.{pat_b}");
        let va = parse_semver(&s_a).expect("parse va");
        let vb = parse_semver(&s_b).expect("parse vb");
        prop_assert_eq!(va.cmp(&vb), (maj_a, min_a, pat_a).cmp(&(maj_b, min_b, pat_b)));

        let pre = parse_semver(&format!("v{maj_a}.{min_a}.{pat_a}-rc.1")).expect("parse pre");
        prop_assert!(pre < va, "prerelease must order strictly below final release");
        prop_assert_eq!(
            va,
            SemVer {
                major: maj_a,
                minor: min_a,
                patch: pat_a,
                prerelease: None,
            }
        );
    }

    #[test]
    fn pbt_parse_sha256sums_extracts_exact_digest_across_whitespace_crlf_and_star_prefix(
        digest_bytes in prop::array::uniform32(any::<u8>()),
        other_bytes in prop::array::uniform32(any::<u8>()),
        use_crlf in any::<bool>(),
        use_star in any::<bool>(),
        use_dot_slash in any::<bool>(),
        uppercase_hex in any::<bool>(),
    ) {
        let mut target_hex = hex::encode(digest_bytes);
        if uppercase_hex {
            target_hex = target_hex.to_ascii_uppercase();
        }
        let other_hex = hex::encode(other_bytes);
        let target_name = "Folio-v0.5.0-x86_64.AppImage";
        let rendered_name = if use_dot_slash {
            format!("./{target_name}")
        } else {
            target_name.to_owned()
        };
        let sep = if use_star { " *" } else { "  " };
        let eol = if use_crlf { "\r\n" } else { "\n" };
        let contents = format!(
            "{other_hex}  Folio-v0.5.0-aarch64.AppImage{eol}{target_hex}{sep}{rendered_name}{eol}"
        );
        let got = parse_sha256sums(&contents, target_name);
        prop_assert_eq!(got, Some(hex::encode(digest_bytes)));
        prop_assert_eq!(parse_sha256sums(&contents, "Folio-v0.5.0-missing.AppImage"), None);
    }
}
