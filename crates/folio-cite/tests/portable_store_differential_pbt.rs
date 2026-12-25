//! Level 1 BDD scenarios and Level 2 Differential PBT Oracle proving `PortableCitationBackend`
//! matches SQLite `CitationStore::open_in_memory()` 100% identically across every mutation,
//! relational rule, ignore rule, favicon cache, document usage, daily writing stat, and query,
//! plus JSON & `WasmVfs` persistence round-trips.

use chrono::Utc;
use folio_cite::{
    BookmarkCitation, CitationKind, CitationStore, MetadataUpdate, PortableCitationBackend,
    RawFirefoxBookmark, RawHistoryEntry, build_manual_citation_record, parse_manual_citation_url,
};
use folio_core::WasmVfs;
use proptest::prelude::*;
use std::collections::HashSet;
use std::path::Path;

#[test]
fn bdd_portable_citation_backend_persists_and_reopens_cleanly_through_wasm_vfs() {
    // Given a PortableCitationBackend backed by a path in WasmVfs
    let vfs = WasmVfs::new();
    let db_path = Path::new("/folio/citations.json");
    let mut store =
        PortableCitationBackend::open_in_vfs(vfs.clone(), db_path).expect("open portable store");

    let stats = store
        .upsert_firefox_bookmarks(&[RawFirefoxBookmark {
            title: "The Elements of Typographic Style".into(),
            url: "https://typographica.org/bringhurst".into(),
            folder: "Typography".into(),
            tags: vec!["books".into()],
            date_added_secs: 1_700_000_000,
        }])
        .expect("upsert bookmark");
    assert_eq!(stats.inserted, 1);

    let key = store.list_all_with_usage().expect("list")[0]
        .cite_key
        .clone();
    store
        .update_metadata(
            &key,
            &MetadataUpdate {
                authors: Some(vec!["Bringhurst, Robert".into()]),
                date: Some("2004".into()),
                entry_type: Some(CitationKind::Book),
                enriched: Some(true),
                ..Default::default()
            },
        )
        .expect("update metadata");
    store
        .record_document_citations("essay.md", &[key.clone(), key.clone()])
        .expect("record usages");
    store.add_words_typed_today(125).expect("add words");
    store
        .upsert_domain_favicons(&[("typographica.org".into(), vec![0x89, b'P', b'N', b'G'])])
        .expect("upsert favicon");
    store.forget_url("https://spam.example/ad").expect("forget");

    // When reopening a brand-new PortableCitationBackend from the same WasmVfs path
    assert!(vfs.exists(db_path));
    let reopened =
        PortableCitationBackend::open_in_vfs(vfs, db_path).expect("reopen from WasmVfs");

    // Then every table (citations, usages, writing stats, ignored rules, favicons) round-trips
    let cites = reopened.list_all_with_usage().expect("list reopened");
    assert_eq!(cites.len(), 1);
    assert_eq!(cites[0].cite_key, key);
    assert_eq!(cites[0].authors, vec!["Bringhurst, Robert"]);
    assert_eq!(cites[0].entry_type, CitationKind::Book);
    assert_eq!(cites[0].used_in_docs, vec!["essay.md"]);
    assert_eq!(reopened.list_for_document("essay.md").expect("doc")[0].1, 2);
    assert_eq!(reopened.words_typed_today().expect("words"), 125);
    assert_eq!(
        reopened
            .load_all_favicons()
            .expect("favicons")
            .get("typographica.org"),
        Some(&vec![0x89, b'P', b'N', b'G'])
    );
    assert_eq!(
        reopened.list_ignored_rules().expect("ignored"),
        vec![("url".to_owned(), "https://spam.example/ad".to_owned())]
    );

    // JSON bytes round-trip matches identically as well
    let json_bytes = reopened.to_json_bytes().expect("to json");
    let from_json = PortableCitationBackend::from_json_bytes(&json_bytes).expect("from json");
    assert_eq!(
        from_json.list_all_with_usage().expect("list"),
        reopened.list_all_with_usage().expect("list")
    );
    assert_eq!(
        from_json.load_all_favicons().expect("favs"),
        reopened.load_all_favicons().expect("favs")
    );
    assert_eq!(
        from_json.list_ignored_rules().expect("rules"),
        reopened.list_ignored_rules().expect("rules")
    );
    assert_eq!(
        from_json.words_typed_today().expect("words"),
        reopened.words_typed_today().expect("words")
    );
}

#[derive(Debug, Clone)]
enum StoreOp {
    SyncBookmarks(Vec<RawFirefoxBookmark>),
    SyncHistory(Vec<RawHistoryEntry>),
    UpsertManual {
        url: String,
        title: String,
        explicit_key: Option<String>,
        frecency: i64,
    },
    UpdateMetadata {
        target_idx: usize,
        patch: MetadataUpdateSpec,
    },
    ForgetUrl(String),
    ForgetDomain(String),
    UnignoreFirst,
    RecordDocUsages {
        doc_path: String,
        key_indices: Vec<usize>,
    },
    AddWordsTyped(u64),
    UpsertFavicons(Vec<(String, Vec<u8>)>),
}

#[derive(Debug, Clone)]
struct MetadataUpdateSpec {
    title: Option<String>,
    authors: Option<Vec<String>>,
    date: Option<String>,
    publisher: Option<String>,
    doi: Option<String>,
    entry_type: Option<CitationKind>,
    container_title: Option<String>,
    volume: Option<String>,
    issue: Option<String>,
    pages: Option<String>,
    accessed_at: Option<String>,
    enriched: Option<bool>,
}

impl MetadataUpdateSpec {
    fn to_update(&self) -> MetadataUpdate {
        MetadataUpdate {
            title: self.title.clone(),
            authors: self.authors.clone(),
            date: self.date.clone(),
            publisher: self.publisher.clone(),
            doi: self.doi.clone(),
            entry_type: self.entry_type,
            container_title: self.container_title.clone(),
            volume: self.volume.clone(),
            issue: self.issue.clone(),
            pages: self.pages.clone(),
            accessed_at: self.accessed_at.clone(),
            enriched: self.enriched,
        }
    }
}

fn arb_url() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("https://example.org/typography".to_owned()),
        Just("https://example.org/typography/".to_owned()),
        Just("https://sub.example.org/essay".to_owned()),
        Just("https://www.knuth.org/papers/line-breaking".to_owned()),
        Just("https://rust-lang.org/learn".to_owned()),
        Just("https://dl.acm.org/doi/10.1145/3591285".to_owned()),
        Just("https://google.com/search?q=noise".to_owned()),
        Just("http://127.0.0.1:8080/local".to_owned()),
    ]
}

fn arb_domain() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("example.org".to_owned()),
        Just("www.knuth.org".to_owned()),
        Just("sub.example.org".to_owned()),
        Just("rust-lang.org".to_owned()),
        Just("https://dl.acm.org/doi/10.1145/3591285".to_owned()),
    ]
}

fn arb_title() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("Breaking Paragraphs into Lines".to_owned()),
        Just("Elements of Typographic Style".to_owned()),
        Just("Digital Microtypography".to_owned()),
        Just("Rust Systems Guide".to_owned()),
        Just("Untitled".to_owned()),
        Just("  Trimmed Title  ".to_owned()),
    ]
}

fn arb_age_secs() -> impl Strategy<Value = i64> {
    // Midpoints of compute_frecency recency buckets (away from day boundaries) so second ticks
    // between SQLite and PortableCitationBackend calls never cross a bucket edge.
    prop_oneof![
        Just(0i64),
        Just(2 * 86_400 + 3600),
        Just(10 * 86_400 + 3600),
        Just(22 * 86_400 + 3600),
        Just(60 * 86_400 + 3600),
        Just(200 * 86_400 + 3600),
    ]
}

fn arb_bookmark() -> impl Strategy<Value = RawFirefoxBookmark> {
    let now = Utc::now().timestamp();
    (
        arb_title(),
        arb_url(),
        prop_oneof![Just("Craft".to_owned()), Just("Papers".to_owned()), Just(String::new())],
        prop::collection::vec(prop_oneof![Just("type".to_owned()), Just("rust".to_owned())], 0..3),
        arb_age_secs(),
    )
        .prop_map(move |(title, url, folder, tags, age)| RawFirefoxBookmark {
            title,
            url,
            folder,
            tags,
            date_added_secs: if age == 0 { 0 } else { (now - age).max(1) },
        })
}

fn arb_history() -> impl Strategy<Value = RawHistoryEntry> {
    let now = Utc::now().timestamp();
    (
        arb_url(),
        arb_title(),
        0u32..12,
        arb_age_secs(),
        0i64..600,
        any::<bool>(),
        prop_oneof![Just(vec![1u8]), Just(vec![5u8]), Just(vec![1u8, 6u8]), Just(vec![])],
    )
        .prop_map(
            move |(url, title, visit_count, age, frecency, hidden, visit_types)| RawHistoryEntry {
                url,
                title,
                visit_count,
                last_visit_secs: if age == 0 { 0 } else { (now - age).max(1) },
                frecency,
                hidden,
                visit_types,
            },
        )
}

fn arb_metadata_spec() -> impl Strategy<Value = MetadataUpdateSpec> {
    (
        prop::option::of(prop_oneof![Just("Updated Title".to_owned()), Just("   ".to_owned())]),
        prop::option::of(prop::collection::vec(
            prop_oneof![Just("Knuth, Donald".to_owned()), Just("Plass, Michael".to_owned())],
            0..3,
        )),
        prop::option::of(prop_oneof![Just("1981".to_owned()), Just("".to_owned())]),
        prop::option::of(prop_oneof![Just("ACM".to_owned()), Just(" ".to_owned())]),
        prop::option::of(prop_oneof![Just("10.1145/3591285".to_owned()), Just("".to_owned())]),
        prop::option::of(prop_oneof![
            Just(CitationKind::Webpage),
            Just(CitationKind::JournalArticle),
            Just(CitationKind::Book),
            Just(CitationKind::ConferencePaper),
        ]),
        prop::option::of(prop_oneof![Just("SPE".to_owned()), Just("".to_owned())]),
        prop::option::of(prop_oneof![Just("11".to_owned()), Just("".to_owned())]),
        prop::option::of(prop_oneof![Just("4".to_owned()), Just("".to_owned())]),
        prop::option::of(prop_oneof![Just("1119-1184".to_owned()), Just("".to_owned())]),
        prop::option::of(prop_oneof![Just("2026-12-25".to_owned()), Just(" ".to_owned())]),
        prop::option::of(any::<bool>()),
    )
        .prop_map(
            |(
                title,
                authors,
                date,
                publisher,
                doi,
                entry_type,
                container_title,
                volume,
                issue,
                pages,
                accessed_at,
                enriched,
            )| MetadataUpdateSpec {
                title,
                authors,
                date,
                publisher,
                doi,
                entry_type,
                container_title,
                volume,
                issue,
                pages,
                accessed_at,
                enriched,
            },
        )
}

fn arb_store_op() -> impl Strategy<Value = StoreOp> {
    prop_oneof![
        3 => prop::collection::vec(arb_bookmark(), 0..4).prop_map(StoreOp::SyncBookmarks),
        3 => prop::collection::vec(arb_history(), 0..4).prop_map(StoreOp::SyncHistory),
        2 => (
            prop_oneof![
                Just("https://example.org/typography".to_owned()),
                Just("https://example.org/typography/".to_owned()),
                Just("https://rust-lang.org/learn".to_owned()),
                Just("https://dl.acm.org/doi/10.1145/3591285".to_owned()),
            ],
            arb_title(),
            prop::option::of(prop_oneof![Just("custom-key".to_owned()), Just("".to_owned())]),
            0i64..800,
        )
            .prop_map(|(url, title, explicit_key, frecency)| StoreOp::UpsertManual {
                url,
                title,
                explicit_key,
                frecency,
            }),
        2 => (0usize..8, arb_metadata_spec())
            .prop_map(|(target_idx, patch)| StoreOp::UpdateMetadata { target_idx, patch }),
        1 => arb_url().prop_map(StoreOp::ForgetUrl),
        1 => arb_domain().prop_map(StoreOp::ForgetDomain),
        1 => Just(StoreOp::UnignoreFirst),
        2 => (
            prop_oneof![Just("doc-a.md".to_owned()), Just("doc-b.md".to_owned()), Just("doc-c.md".to_owned())],
            prop::collection::vec(0usize..8, 0..5),
        )
            .prop_map(|(doc_path, key_indices)| StoreOp::RecordDocUsages {
                doc_path,
                key_indices,
            }),
        1 => (0u64..500).prop_map(StoreOp::AddWordsTyped),
        2 => prop::collection::vec(
            (arb_domain(), prop::collection::vec(any::<u8>(), 0..12)),
            0..3,
        )
            .prop_map(StoreOp::UpsertFavicons),
    ]
}

fn assert_stores_equivalent(sqlite: &CitationStore, portable: &PortableCitationBackend) {
    let sql_all = sqlite.list_all_with_usage().expect("sqlite list_all");
    let port_all = portable.list_all_with_usage().expect("portable list_all");
    assert_eq!(sql_all, port_all, "list_all_with_usage diverged");

    assert_eq!(
        sqlite.archive_counts().expect("sqlite counts"),
        portable.archive_counts().expect("portable counts"),
        "archive_counts diverged"
    );
    assert_eq!(
        sqlite.list_ignored_rules().expect("sqlite ignored"),
        portable.list_ignored_rules().expect("portable ignored"),
        "list_ignored_rules diverged"
    );
    assert_eq!(
        sqlite.words_typed_today().expect("sqlite words"),
        portable.words_typed_today().expect("portable words"),
        "words_typed_today diverged"
    );
    assert_eq!(
        sqlite.load_all_favicons().expect("sqlite favicons"),
        portable.load_all_favicons().expect("portable favicons"),
        "load_all_favicons diverged"
    );

    let keys: Vec<String> = sql_all.iter().map(|c| c.cite_key.clone()).collect();
    for key in &keys {
        assert_eq!(
            sqlite.get_by_key(key).expect("sqlite get_by_key"),
            portable.get_by_key(key).expect("portable get_by_key"),
            "get_by_key({key}) diverged"
        );
    }
    assert_eq!(
        sqlite.get_by_keys(&keys).expect("sqlite get_by_keys"),
        portable.get_by_keys(&keys).expect("portable get_by_keys"),
        "get_by_keys diverged"
    );

    for doc in ["doc-a.md", "doc-b.md", "doc-c.md"] {
        assert_eq!(
            sqlite.list_for_document(doc).expect("sqlite list_for_doc"),
            portable
                .list_for_document(doc)
                .expect("portable list_for_doc"),
            "list_for_document({doc}) diverged"
        );
    }

    let query_domains = vec![
        "example.org".to_owned(),
        "sub.example.org".to_owned(),
        "www.knuth.org".to_owned(),
        "missing.invalid".to_owned(),
    ];
    assert_eq!(
        sqlite
            .load_favicons_for_domains(&query_domains)
            .expect("sqlite favicons_for_domains"),
        portable
            .load_favicons_for_domains(&query_domains)
            .expect("portable favicons_for_domains"),
        "load_favicons_for_domains diverged"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_portable_citation_backend_matches_sqlite_citation_store_identically(
        ops in prop::collection::vec(arb_store_op(), 1..30),
    ) {
        let mut sqlite = CitationStore::open_in_memory().expect("sqlite open");
        let mut portable = PortableCitationBackend::open_in_memory().expect("portable open");
        let future_visit_ts = Utc::now().timestamp() + 3_600;

        for op in ops {
            match op {
                StoreOp::SyncBookmarks(raw) => {
                    let s_stats = sqlite.upsert_firefox_bookmarks(&raw).expect("sqlite bm");
                    let p_stats = portable.upsert_firefox_bookmarks(&raw).expect("portable bm");
                    prop_assert_eq!(s_stats, p_stats);
                }
                StoreOp::SyncHistory(raw) => {
                    let s_stats = sqlite.upsert_history_entries(&raw).expect("sqlite hist");
                    let p_stats = portable.upsert_history_entries(&raw).expect("portable hist");
                    prop_assert_eq!(s_stats, p_stats);
                }
                StoreOp::UpsertManual { url, title, explicit_key, frecency } => {
                    let link = parse_manual_citation_url(&url).expect("valid manual url");
                    let mut record: BookmarkCitation =
                        build_manual_citation_record(&link, &HashSet::new());
                    record.title = title;
                    record.frecency = frecency;
                    record.last_visit_secs = future_visit_ts;
                    if let Some(k) = explicit_key {
                        record.cite_key = k;
                    }
                    let s_rec = sqlite.upsert_manual_citation(&record).expect("sqlite manual");
                    let p_rec = portable.upsert_manual_citation(&record).expect("portable manual");
                    prop_assert_eq!(s_rec, p_rec);
                }
                StoreOp::UpdateMetadata { target_idx, patch } => {
                    let all = sqlite.list_all_with_usage().expect("list");
                    let key = if all.is_empty() {
                        "nonexistent-key".to_owned()
                    } else {
                        all[target_idx % all.len()].cite_key.clone()
                    };
                    let update = patch.to_update();
                    let s_ok = sqlite.update_metadata(&key, &update).expect("sqlite update");
                    let p_ok = portable.update_metadata(&key, &update).expect("portable update");
                    prop_assert_eq!(s_ok, p_ok);
                }
                StoreOp::ForgetUrl(url) => {
                    let s_rem = sqlite.forget_url(&url).expect("sqlite forget_url");
                    let p_rem = portable.forget_url(&url).expect("portable forget_url");
                    prop_assert_eq!(s_rem, p_rem);
                }
                StoreOp::ForgetDomain(dom) => {
                    let s_rem = sqlite.forget_domain(&dom).expect("sqlite forget_domain");
                    let p_rem = portable.forget_domain(&dom).expect("portable forget_domain");
                    prop_assert_eq!(s_rem, p_rem);
                }
                StoreOp::UnignoreFirst => {
                    let rules = sqlite.list_ignored_rules().expect("rules");
                    let (kind, pattern) = rules
                        .first()
                        .cloned()
                        .unwrap_or_else(|| ("url".to_owned(), "https://never.invalid".to_owned()));
                    let s_ok = sqlite.unignore_rule(&kind, &pattern).expect("sqlite unignore");
                    let p_ok = portable.unignore_rule(&kind, &pattern).expect("portable unignore");
                    prop_assert_eq!(s_ok, p_ok);
                }
                StoreOp::RecordDocUsages { doc_path, key_indices } => {
                    let all = sqlite.list_all_with_usage().expect("list");
                    let keys: Vec<String> = key_indices
                        .into_iter()
                        .map(|i| {
                            if all.is_empty() {
                                format!("ghost-key-{i}")
                            } else if i == 7 {
                                "orphan-key".to_owned()
                            } else {
                                all[i % all.len()].cite_key.clone()
                            }
                        })
                        .collect();
                    sqlite
                        .record_document_citations(&doc_path, &keys)
                        .expect("sqlite usages");
                    portable
                        .record_document_citations(&doc_path, &keys)
                        .expect("portable usages");
                }
                StoreOp::AddWordsTyped(delta) => {
                    let s_tot = sqlite.add_words_typed_today(delta).expect("sqlite words");
                    let p_tot = portable.add_words_typed_today(delta).expect("portable words");
                    prop_assert_eq!(s_tot, p_tot);
                }
                StoreOp::UpsertFavicons(items) => {
                    let s_cnt = sqlite.upsert_domain_favicons(&items).expect("sqlite fav");
                    let p_cnt = portable.upsert_domain_favicons(&items).expect("portable fav");
                    prop_assert_eq!(s_cnt, p_cnt);
                }
            }
            assert_stores_equivalent(&sqlite, &portable);
        }

        // Verify JSON serialization round-trip preserves 100% equivalence with SQLite
        let json = portable.to_json_bytes().expect("serialize portable");
        let reloaded = PortableCitationBackend::from_json_bytes(&json).expect("reload portable");
        assert_stores_equivalent(&sqlite, &reloaded);
    }
}
