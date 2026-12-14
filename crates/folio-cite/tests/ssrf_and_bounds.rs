use folio_cite::{
    build_public_http_client, fetch_citation_metadata, fetch_domain_favicon,
    fetch_favicon_from_urls, is_noise_auth_or_local_url, is_public_ip, normalize_domain,
    normalize_favicon_to_png, parse_manual_citation_url, validate_public_http_url,
};
use proptest::prelude::*;
use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use url::Url;

fn encode_solid_png(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba([20, 120, 210, 255]));
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

#[test]
fn regression_public_url_validator_blocks_loopback_private_metadata_and_mapped_ipv6() {
    let blocked = [
        "http://127.0.0.1:8080/internal",
        "http://127.0.0.2/admin",
        "http://0.0.0.0/",
        "http://10.0.0.1/secret",
        "http://172.16.0.1/router",
        "http://192.168.1.1/config",
        "http://169.254.169.254/latest/meta-data/",
        "http://100.64.0.1/cgnat",
        "http://[::1]:8080/",
        "http://[::ffff:127.0.0.1]/",
        "http://[::ffff:169.254.169.254]/latest/meta-data/",
        "http://[fe80::1]/",
        "http://[fc00::1]/",
        "http://[fd12:3456:789a::1]/",
        "http://localhost/dev",
        "http://api.localhost/dev",
        "http://printer.local/",
        "https://user:pass@example.org/secret",
        "file:///etc/passwd",
        "ftp://example.org/file",
    ];
    for raw in blocked {
        assert!(
            validate_public_http_url(raw).is_err(),
            "validate_public_http_url must reject {raw}"
        );
        assert!(
            parse_manual_citation_url(raw).is_none(),
            "parse_manual_citation_url must reject {raw}"
        );
    }

    for local_url in [
        "http://127.0.0.2/",
        "http://10.0.0.1/",
        "http://172.16.0.1/",
        "http://192.168.1.1/",
        "http://169.254.169.254/latest/meta-data/",
        "http://[fc00::1]/",
        "http://[fe80::1]/",
        "http://[::ffff:127.0.0.1]/",
        "http://sub.localhost/",
    ] {
        let parsed = Url::parse(local_url).expect("valid url syntax");
        assert!(
            is_noise_auth_or_local_url(&parsed),
            "is_noise_auth_or_local_url must flag {local_url}"
        );
    }

    for allowed in [
        "https://example.org/paper",
        "http://93.184.216.34/doc",
        "https://[2606:2800:220:1:248:1893:25c8:1946]/",
    ] {
        assert!(
            validate_public_http_url(allowed).is_ok(),
            "validate_public_http_url must allow public URL {allowed}"
        );
    }
}

#[test]
fn regression_normalize_domain_rejects_injection_and_fetch_blocks_loopback_server() {
    for bad_dom in [
        "evil.com?x=1#",
        "evil.com#frag",
        "user@evil.com",
        "user:pass@evil.com",
        "evil.com /bad",
        "127.0.0.1",
        "169.254.169.254",
    ] {
        if bad_dom.contains('@') || bad_dom.contains('?') || bad_dom.contains('#') || bad_dom.contains(' ') {
            assert!(
                normalize_domain(bad_dom).is_empty(),
                "normalize_domain must reject injected scheme-less domain {bad_dom:?}, got {:?}",
                normalize_domain(bad_dom)
            );
        }
    }
    assert_eq!(normalize_domain("https://www.Example.ORG/path?a=1"), "example.org");
    assert_eq!(normalize_domain("www.nature.com/articles/1"), "nature.com");

    // Spin up a real loopback listener and prove zero TCP packets reach it from enrich or favicon.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let server = tokio::spawn(async move {
            while let Ok((_sock, _)) = listener.accept().await {
                hits_bg.fetch_add(1, Ordering::SeqCst);
            }
        });

        let hardened = build_public_http_client(Duration::from_secs(3));
        let default_client = reqwest::Client::new();
        let loopback_url = format!("http://127.0.0.1:{port}/secret");

        for client in [&hardened, &default_client] {
            assert!(
                fetch_citation_metadata(client, &loopback_url, None)
                    .await
                    .is_err(),
                "fetch_citation_metadata must block loopback URL"
            );
            let fav_urls = vec![format!("http://127.0.0.1:{port}/favicon.ico")];
            assert_eq!(
                fetch_favicon_from_urls(client, &fav_urls)
                    .await
                    .expect("blocked favicon returns Ok(None)"),
                None
            );
            assert_eq!(
                fetch_domain_favicon(client, "127.0.0.1")
                    .await
                    .expect("IP literal favicon returns Ok(None)"),
                None
            );
        }

        server.abort();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "zero outbound connections may ever reach loopback services"
        );
    });
}

#[test]
fn regression_normalize_favicon_rejects_oversized_dimension_png_bomb_and_keeps_valid_icons() {
    // 2048x2048 solid PNG compresses to < 30 KiB (well below 512 KiB raw limit) yet expands to
    // 16 MiB RGBA; `normalize_favicon_to_png` must reject dimensions > 1024 before full decode.
    let bomb = encode_solid_png(2048, 2048);
    assert!(
        bomb.len() < 512 * 1024,
        "test fixture must fit under 512 KiB raw byte cap (got {} bytes)",
        bomb.len()
    );
    assert!(
        normalize_favicon_to_png(&bomb).is_none(),
        "oversized-dimension PNG favicon bomb must be rejected before full decode"
    );

    // Normal 64x64 favicon decodes and downscales cleanly to 32x32 PNG.
    let ok_png = encode_solid_png(64, 64);
    let normalized = normalize_favicon_to_png(&ok_png).expect("valid 64x64 png must normalize");
    let decoded = image::load_from_memory(&normalized).expect("valid output png");
    assert_eq!((decoded.width(), decoded.height()), (32, 32));
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_is_public_ip_rejects_all_non_global_ipv4_and_ipv6_ranges(
        a in any::<u8>(),
        b in any::<u8>(),
        c in any::<u8>(),
        d in any::<u8>(),
    ) {
        let v4 = Ipv4Addr::new(a, b, c, d);
        let non_public_v4 = a == 0
            || a == 10
            || a == 127
            || (a == 100 && (64..=127).contains(&b))
            || (a == 169 && b == 254)
            || (a == 172 && (16..=31).contains(&b))
            || (a == 192 && b == 0 && (c == 0 || c == 2))
            || (a == 192 && b == 168)
            || (a == 198 && (b == 18 || b == 19))
            || (a == 198 && b == 51 && c == 100)
            || (a == 203 && b == 0 && c == 113)
            || a >= 224;
        prop_assert_eq!(is_public_ip(IpAddr::V4(v4)), !non_public_v4);

        // IPv4-mapped IPv6 (`::ffff:a.b.c.d`) must agree with the embedded IPv4 classification.
        let mapped = v4.to_ipv6_mapped();
        prop_assert_eq!(is_public_ip(IpAddr::V6(mapped)), !non_public_v4);

        // NAT64 well-known prefix (`64:ff9b::a.b.c.d`) must also agree.
        let nat64 = Ipv6Addr::new(
            0x0064,
            0xff9b,
            0,
            0,
            0,
            0,
            u16::from_be_bytes([a, b]),
            u16::from_be_bytes([c, d]),
        );
        prop_assert_eq!(is_public_ip(IpAddr::V6(nat64)), !non_public_v4);
    }
}
