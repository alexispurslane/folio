use folio_cite::{
    CitationSearchIndex, CitationStore, LocalBrowserProfile, LocalBrowserWatcher,
    chromium_time_to_unix_secs, discover_chromium_profiles_in_home,
    discover_firefox_profiles_in_home, parse_chromium_bookmarks_json, read_chromium_bookmarks,
    read_chromium_favicons_wal_safe, read_chromium_history_wal_safe,
    read_chromium_profile_wal_safe,
};
use proptest::prelude::*;
use rusqlite::Connection;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;
use tempfile::tempdir;

const CHROME_EPOCH_OFFSET_SECS: i64 = 11_644_473_600;

fn unix_secs_to_chrome_us(unix_secs: i64) -> i64 {
    (unix_secs + CHROME_EPOCH_OFFSET_SECS) * 1_000_000
}

fn tiny_png_bytes() -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([0x30, 0x60, 0xc0, 0xff]));
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, image::ImageFormat::Png)
        .expect("encode tiny png");
    buf.into_inner()
}

fn create_minimal_firefox_places(profile_dir: &Path, url: &str, title: &str) {
    fs::create_dir_all(profile_dir).expect("mkdir firefox profile");
    let db_path = profile_dir.join("places.sqlite");
    let conn = Connection::open(&db_path).expect("open firefox places");
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        CREATE TABLE moz_places (
            id INTEGER PRIMARY KEY,
            url TEXT NOT NULL,
            title TEXT,
            visit_count INTEGER DEFAULT 0,
            last_visit_date INTEGER DEFAULT 0,
            frecency INTEGER DEFAULT 0,
            hidden INTEGER DEFAULT 0
        );
        CREATE TABLE moz_bookmarks (
            id INTEGER PRIMARY KEY,
            type INTEGER NOT NULL,
            fk INTEGER,
            parent INTEGER,
            title TEXT,
            dateAdded INTEGER
        );
        INSERT INTO moz_bookmarks(id, type, fk, parent, title, dateAdded)
            VALUES (1, 2, NULL, 0, 'root', 0), (2, 2, NULL, 1, 'Research', 0);
        ",
    )
    .expect("init firefox schema");
    conn.execute(
        "INSERT INTO moz_places(id, url, title, visit_count, last_visit_date, frecency, hidden)
         VALUES (1, ?1, ?2, 3, 1730000000000000, 400, 0)",
        rusqlite::params![url, title],
    )
    .expect("insert firefox place");
    conn.execute(
        "INSERT INTO moz_bookmarks(id, type, fk, parent, title, dateAdded)
         VALUES (10, 1, 1, 2, ?1, 1730000000000000)",
        rusqlite::params![title],
    )
    .expect("insert firefox bookmark");
}

#[test]
fn discovers_full_firefox_family_profiles_including_waterfox_librewolf_floorp_and_mullvad() {
    let fake_home = tempdir().expect("fake home");
    let h = fake_home.path();

    let expected_profiles = [
        h.join(".mozilla/firefox/ff.default-release"),
        h.join(".var/app/org.mozilla.firefox/.mozilla/firefox/flatpak.default"),
        h.join("snap/firefox/common/.mozilla/firefox/snap.default"),
        h.join(".zen/zen.default"),
        h.join(".waterfox/wf.default"),
        h.join(".config/waterfox/wf-cfg.default"),
        h.join(".librewolf/lw.default"),
        h.join(".var/app/io.gitlab.librewolf-community/.librewolf/lw-flatpak.default"),
        h.join(".floorp/fl.default"),
        h.join(".mullvad/mullvadbrowser/mb.default"),
        h.join(".mozilla/icecat/ic.default"),
        h.join("Library/Application Support/Waterfox/Profiles/mac-wf.default"),
        h.join("Library/Application Support/LibreWolf/Profiles/mac-lw.default"),
        h.join("Library/Application Support/Floorp/Profiles/mac-fl.default"),
    ];

    for dir in &expected_profiles {
        fs::create_dir_all(dir).expect("mkdir firefox family profile");
        fs::write(dir.join("places.sqlite"), b"stub").expect("write places stub");
    }
    // Non-profile directory without places.sqlite must be ignored.
    let empty_dir = h.join(".waterfox/Crash Reports");
    fs::create_dir_all(&empty_dir).expect("mkdir empty dir");

    let found = discover_firefox_profiles_in_home(h);
    for expected in &expected_profiles {
        assert!(
            found.contains(expected),
            "expected Firefox-family profile {} in {:?}",
            expected.display(),
            found
        );
    }
    assert!(!found.contains(&empty_dir));
}

#[test]
fn discovers_full_chromium_family_profiles_across_linux_flatpak_and_macos() {
    let fake_home = tempdir().expect("fake home");
    let h = fake_home.path();

    let expected_profiles = [
        h.join(".config/google-chrome/Default"),
        h.join(".config/google-chrome/Profile 1"),
        h.join(".var/app/com.google.Chrome/config/google-chrome/Default"),
        h.join(".config/chromium/Default"),
        h.join("snap/chromium/common/chromium/Default"),
        h.join(".config/BraveSoftware/Brave-Browser/Default"),
        h.join(".config/vivaldi/Default"),
        h.join(".config/microsoft-edge/Default"),
        h.join(".config/opera"),
        h.join("Library/Application Support/Google/Chrome/Default"),
        h.join("Library/Application Support/BraveSoftware/Brave-Browser/Profile 2"),
        h.join("Library/Application Support/Arc/User Data/Default"),
    ];

    for dir in &expected_profiles {
        fs::create_dir_all(dir).expect("mkdir chromium profile");
        fs::write(dir.join("History"), b"stub").expect("write History stub");
    }

    // System Profile, Guest Profile, and directories without History/Bookmarks must be skipped.
    let skipped = [
        h.join(".config/google-chrome/System Profile"),
        h.join(".config/google-chrome/Guest Profile"),
        h.join(".config/google-chrome/ShaderCache"),
    ];
    for dir in &skipped {
        fs::create_dir_all(dir).expect("mkdir skipped dir");
        if dir.file_name().and_then(|n| n.to_str()).unwrap_or("").contains("Profile") {
            fs::write(dir.join("History"), b"stub").expect("write skipped History");
        }
    }

    let found = discover_chromium_profiles_in_home(h);
    for expected in &expected_profiles {
        assert!(
            found.contains(expected),
            "expected Chromium-family profile {} in {:?}",
            expected.display(),
            found
        );
    }
    for bad in &skipped {
        assert!(
            !found.contains(bad),
            "unexpected skipped Chromium dir {} in {:?}",
            bad.display(),
            found
        );
    }
}

fn seed_chromium_profile_fixtures(profile: &Path, ts_article: i64) -> Connection {
    fs::create_dir_all(profile).expect("mkdir Default");

    let hist_conn = Connection::open(profile.join("History")).expect("open History");
    hist_conn
        .execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA wal_autocheckpoint = 0;
            CREATE TABLE urls (
                id INTEGER PRIMARY KEY,
                url LONGVARCHAR NOT NULL,
                title LONGVARCHAR,
                visit_count INTEGER DEFAULT 0 NOT NULL,
                typed_count INTEGER DEFAULT 0 NOT NULL,
                last_visit_time INTEGER NOT NULL,
                hidden INTEGER DEFAULT 0 NOT NULL
            );
            ",
        )
        .expect("init History schema");
    hist_conn
        .execute(
            "INSERT INTO urls(url, title, visit_count, typed_count, last_visit_time, hidden)
             VALUES (?1, ?2, 5, 2, ?3, 0)",
            rusqlite::params![
                "https://plato.stanford.edu/entries/phenomenology/",
                "Phenomenology (Stanford Encyclopedia of Philosophy)",
                unix_secs_to_chrome_us(ts_article),
            ],
        )
        .expect("insert history row");
    hist_conn
        .execute(
            "INSERT INTO urls(url, title, visit_count, typed_count, last_visit_time, hidden)
             VALUES (?1, ?2, 1, 0, ?3, 1)",
            rusqlite::params![
                "https://hidden.example.org/redirect",
                "Hidden Redirect",
                unix_secs_to_chrome_us(ts_article),
            ],
        )
        .expect("insert hidden history row");
    hist_conn
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold open write lock");

    let bm_ts = unix_secs_to_chrome_us(1_731_500_000).to_string();
    let bookmarks_json = format!(
        r#"{{
          "version": 1,
          "roots": {{
            "bookmark_bar": {{
              "type": "folder",
              "name": "Bookmarks bar",
              "children": [{{
                "type": "folder",
                "name": "Philosophy",
                "children": [
                  {{"type": "url", "name": "Merleau-Ponty Archive", "url": "https://example.edu/merleau-ponty", "date_added": "{bm_ts}"}},
                  {{"type": "url", "name": "Duplicate Entry", "url": "https://example.edu/merleau-ponty", "date_added": "{bm_ts}"}},
                  {{"type": "url", "name": "Internal Settings", "url": "chrome://settings/", "date_added": "{bm_ts}"}}
                ]
              }}]
            }},
            "other": {{
              "type": "folder",
              "name": "Other bookmarks",
              "children": [
                {{"type": "url", "name": "Typographic Systems", "url": "https://press.example.org/typography", "date_added": "{bm_ts}"}}
              ]
            }}
          }}
        }}"#
    );
    fs::write(profile.join("Bookmarks"), &bookmarks_json).expect("write Bookmarks");

    let fav_conn = Connection::open(profile.join("Favicons")).expect("open Favicons");
    fav_conn
        .execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE icon_mapping (id INTEGER PRIMARY KEY, page_url LONGVARCHAR, icon_id INTEGER);
            CREATE TABLE favicon_bitmaps (id INTEGER PRIMARY KEY, icon_id INTEGER, image_data BLOB, width INTEGER, height INTEGER);
            ",
        )
        .expect("init Favicons schema");
    fav_conn
        .execute(
            "INSERT INTO icon_mapping(page_url, icon_id) VALUES (?1, 7)",
            rusqlite::params!["https://plato.stanford.edu/entries/phenomenology/"],
        )
        .expect("insert icon mapping");
    fav_conn
        .execute(
            "INSERT INTO favicon_bitmaps(icon_id, image_data, width, height) VALUES (7, ?1, 4, 4)",
            rusqlite::params![tiny_png_bytes()],
        )
        .expect("insert favicon bitmap");
    hist_conn
}

#[test]
fn reads_chromium_history_bookmarks_and_favicons_safely_while_wal_writer_holds_open_connection() {
    let tmp = tempdir().expect("tempdir");
    let profile = tmp.path().join("Default");
    let ts_article = 1_732_000_000i64;
    let hist_conn = seed_chromium_profile_fixtures(&profile, ts_article);
    let history_path = profile.join("History");
    let fav_path = profile.join("Favicons");

    let hist = read_chromium_history_wal_safe(&history_path).expect("read History WAL-safe");
    assert_eq!(hist.len(), 1, "hidden history rows must be excluded in SQL");
    let visible = hist
        .iter()
        .find(|h| h.url.contains("phenomenology"))
        .expect("visible article");
    assert_eq!(visible.last_visit_secs, ts_article);
    assert_eq!(visible.visit_count, 5);
    assert!(visible.frecency > 0);
    assert!(!visible.hidden);

    let bms = read_chromium_bookmarks(&profile.join("Bookmarks")).expect("read Bookmarks");
    assert_eq!(bms.len(), 2);
    assert_eq!(bms[0].folder, "Philosophy");
    assert_eq!(bms[0].url, "https://example.edu/merleau-ponty");
    assert_eq!(bms[0].date_added_secs, 1_731_500_000);
    assert_eq!(bms[1].folder, "");
    assert_eq!(bms[1].url, "https://press.example.org/typography");

    let favs = read_chromium_favicons_wal_safe(&fav_path).expect("read Favicons");
    assert_eq!(favs.len(), 1);
    assert_eq!(favs[0].0, "plato.stanford.edu");
    assert!(!favs[0].1.is_empty());

    // Combined profile reader feeds CitationStore + CitationSearchIndex cleanly.
    let (all_bms, all_hist, all_favs) = read_chromium_profile_wal_safe(&profile, true);
    let mut store = CitationStore::open_in_memory().expect("in-memory store");
    store
        .upsert_firefox_bookmarks(&all_bms)
        .expect("upsert chromium bookmarks");
    store
        .upsert_history_entries(&all_hist)
        .expect("upsert chromium history");
    store
        .upsert_domain_favicons(&all_favs)
        .expect("upsert chromium favicons");

    let index = CitationSearchIndex::build(store.list_all_with_usage().expect("list all"));
    assert_eq!(index.bookmarks_count(), 2);
    assert_eq!(index.history_count(), 1, "hidden history entry must be filtered out");
    assert!(store.load_all_favicons().expect("favicons").contains_key("plato.stanford.edu"));

    hist_conn.execute_batch("ROLLBACK;").expect("release lock");
}

#[test]
fn unified_local_browser_watcher_syncs_both_firefox_and_chromium_profiles_in_one_thread() {
    let tmp = tempdir().expect("tempdir");
    let ff_dir = tmp.path().join("ff-profile");
    let cr_dir = tmp.path().join("cr-profile");
    create_minimal_firefox_places(&ff_dir, "https://firefox.example.org/paper", "Firefox Paper");

    fs::create_dir_all(&cr_dir).expect("mkdir cr-profile");
    let hist_conn = Connection::open(cr_dir.join("History")).expect("open cr History");
    hist_conn
        .execute_batch(
            "
            CREATE TABLE urls (
                id INTEGER PRIMARY KEY,
                url LONGVARCHAR NOT NULL,
                title LONGVARCHAR,
                visit_count INTEGER DEFAULT 1 NOT NULL,
                typed_count INTEGER DEFAULT 0 NOT NULL,
                last_visit_time INTEGER NOT NULL,
                hidden INTEGER DEFAULT 0 NOT NULL
            );
            ",
        )
        .expect("init cr History");
    hist_conn
        .execute(
            "INSERT INTO urls(url, title, visit_count, typed_count, last_visit_time, hidden)
             VALUES (?1, ?2, 2, 1, ?3, 0)",
            rusqlite::params![
                "https://chrome.example.org/essay",
                "Chrome Essay",
                unix_secs_to_chrome_us(1_732_500_000),
            ],
        )
        .expect("insert cr history");

    let (tx, rx) = mpsc::channel();
    let _watcher = LocalBrowserWatcher::spawn_full(
        vec![
            LocalBrowserProfile::Firefox(ff_dir),
            LocalBrowserProfile::Chromium(cr_dir),
        ],
        move |bms, hist, _favs| {
            let _ = tx.send((bms, hist));
        },
    );

    let (bms, hist) = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("initial merged snapshot from LocalBrowserWatcher");
    assert!(bms.iter().any(|b| b.url == "https://firefox.example.org/paper"));
    assert!(hist.iter().any(|h| h.url == "https://chrome.example.org/essay"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_chromium_time_to_unix_secs_is_monotonic_and_clamped_non_negative(
        a in -10_000_000_000_000_000i64..20_000_000_000_000_000i64,
        b in -10_000_000_000_000_000i64..20_000_000_000_000_000i64,
    ) {
        let ua = chromium_time_to_unix_secs(a);
        let ub = chromium_time_to_unix_secs(b);
        prop_assert!(ua >= 0);
        prop_assert!(ub >= 0);
        if a <= b {
            prop_assert!(ua <= ub);
        } else {
            prop_assert!(ua >= ub);
        }
        let unix_epoch_in_chrome_us = CHROME_EPOCH_OFFSET_SECS * 1_000_000;
        if a <= unix_epoch_in_chrome_us {
            prop_assert_eq!(ua, 0);
        }
    }

    #[test]
    fn pbt_chromium_bookmarks_json_parser_never_panics_and_preserves_http_urls_only(
        entries in prop::collection::vec(
            (
                prop_oneof![
                    Just("https://example.org/a"),
                    Just("http://example.net/b"),
                    Just("chrome://extensions"),
                    Just("javascript:void(0)"),
                    Just("file:///tmp/x"),
                ],
                "[A-Za-z0-9 ]{0,20}",
                "[A-Za-z]{1,10}",
                0i64..2_000_000_000i64,
            ),
            0..12
        )
    ) {
        let children: Vec<serde_json::Value> = entries
            .iter()
            .map(|(url, title, folder, unix_secs)| {
                serde_json::json!({
                    "type": "folder",
                    "name": folder,
                    "children": [{
                        "type": "url",
                        "name": title,
                        "url": url,
                        "date_added": unix_secs_to_chrome_us(*unix_secs).to_string(),
                    }]
                })
            })
            .collect();
        let doc = serde_json::json!({
            "version": 1,
            "roots": {
                "bookmark_bar": {
                    "type": "folder",
                    "name": "Bookmarks bar",
                    "children": children,
                }
            }
        });
        let raw = serde_json::to_string(&doc).expect("serialize");
        let parsed = parse_chromium_bookmarks_json(&raw).expect("parse bookmarks json");
        let mut seen = HashSet::new();
        for bm in &parsed {
            prop_assert!(bm.url.starts_with("http://") || bm.url.starts_with("https://"));
            prop_assert!(seen.insert(bm.url.clone()), "duplicate url returned");
            prop_assert!(bm.date_added_secs >= 0);
            prop_assert!(!bm.title.is_empty());
        }
    }
}
