use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationKind, CitationSearchIndex, CitationStore,
    CitationStyle, MetadataUpdate, RawFirefoxBookmark, SourceKind,
    discover_firefox_profiles_in_home, export_bibtex, export_csl_json, export_hayagriva_yaml,
    export_html, export_markdown, extract_doi_from_url, format_document_citations,
    parse_crossref_json, parse_csl_json, parse_html_metadata, read_firefox_bookmarks_wal_safe,
};
use folio_core::{DocumentBuffer, extract_document_citations, reconcile_bibliography};
use rusqlite::Connection;
use std::collections::HashMap;
use std::time::Instant;
use tempfile::TempDir;

#[test]
fn reads_firefox_places_sqlite_safely_even_while_wal_writer_holds_open_connection() {
    let dir = TempDir::new().unwrap();
    let places_path = dir.path().join("places.sqlite");

    // Simulate a live Firefox places.sqlite in WAL mode with nested folders and tags.
    let firefox_conn = Connection::open(&places_path).unwrap();
    firefox_conn
        .execute_batch(
            "
            PRAGMA journal_mode = WAL;
            CREATE TABLE moz_places (
                id INTEGER PRIMARY KEY,
                url TEXT NOT NULL,
                title TEXT
            );
            CREATE TABLE moz_bookmarks (
                id INTEGER PRIMARY KEY,
                type INTEGER NOT NULL,
                fk INTEGER,
                parent INTEGER NOT NULL,
                title TEXT,
                dateAdded INTEGER
            );
            INSERT INTO moz_bookmarks (id, type, fk, parent, title, dateAdded) VALUES
                (1, 2, NULL, 0, '', 0),
                (2, 2, NULL, 1, 'Bookmarks Menu', 0),
                (4, 2, NULL, 1, 'tags', 0),
                (10, 2, NULL, 2, 'Essays', 1700000000000000),
                (20, 2, NULL, 4, 'typography', 1700000000000000);
            INSERT INTO moz_places (id, url, title) VALUES
                (100, 'https://ia.net/topics/in-search-of-the-perfect-writing-font', 'In Search of the Perfect Writing Font'),
                (101, 'https://blog.zortax.de/posts/a-critique-of-gpui', 'A Critique of GPUI');
            INSERT INTO moz_bookmarks (id, type, fk, parent, title, dateAdded) VALUES
                (1000, 1, 100, 10, 'iA Writer Fonts', 1700000000000000),
                (1001, 1, 101, 2, 'A Critique of GPUI', 1710000000000000),
                (1002, 1, 100, 20, NULL, 1700000000000000);
            ",
        )
        .unwrap();

    // Keep `firefox_conn` open (and with WAL data uncommitted to main db file) while reading.
    let bookmarks = read_firefox_bookmarks_wal_safe(&places_path).expect("WAL-safe read");
    drop(firefox_conn);

    assert_eq!(bookmarks.len(), 2);
    let ia = bookmarks
        .iter()
        .find(|b| b.url.contains("ia.net"))
        .expect("ia.net bookmark");
    assert_eq!(ia.title, "iA Writer Fonts");
    assert!(ia.folder.contains("Essays"));
    assert!(ia.tags.contains(&"typography".to_string()));
}

#[test]
fn citation_store_preserves_enriched_metadata_on_resync_and_tracks_document_usage_tags() {
    let mut store = CitationStore::open_in_memory().unwrap();
    let initial = vec![
        RawFirefoxBookmark {
            title: "Butterick's Practical Typography".into(),
            url: "https://practicaltypography.com/".into(),
            folder: "Craft".into(),
            tags: vec!["type".into()],
            date_added_secs: 1_700_000_000,
        },
        RawFirefoxBookmark {
            title: "A Critique of GPUI".into(),
            url: "https://blog.zortax.de/posts/a-critique-of-gpui".into(),
            folder: "Systems".into(),
            tags: vec![],
            date_added_secs: 1_710_000_000,
        },
    ];

    let stats = store.upsert_firefox_bookmarks(&initial).unwrap();
    assert_eq!(stats.inserted, 2);

    let all = store.list_all_with_usage().unwrap();
    let butt_key = all
        .iter()
        .find(|b| b.url.contains("practicaltypography"))
        .unwrap()
        .cite_key
        .clone();

    // Enrich metadata on first cite.
    assert!(
        store
            .update_metadata(
                &butt_key,
                &MetadataUpdate {
                    authors: Some(vec!["Butterick, Matthew".into()]),
                    date: Some("2024".into()),
                    publisher: Some("MB Type".into()),
                    enriched: Some(true),
                    ..Default::default()
                },
            )
            .unwrap()
    );

    // Re-syncing Firefox bookmarks must NOT wipe out the enriched author/date metadata.
    store.upsert_firefox_bookmarks(&initial).unwrap();
    let after = store.get_by_key(&butt_key).unwrap().unwrap();
    assert_eq!(after.authors, vec!["Butterick, Matthew"]);
    assert_eq!(after.date.as_deref(), Some("2024"));
    assert!(after.enriched);

    // Record usage in two documents and verify document-usage tags on the bookmark.
    store
        .record_document_citations("essay-one.md", &[butt_key.clone(), butt_key.clone()])
        .unwrap();
    store
        .record_document_citations("novel-draft.md", std::slice::from_ref(&butt_key))
        .unwrap();

    let tagged = store.get_by_key(&butt_key).unwrap().unwrap();
    assert_eq!(tagged.used_in_docs, vec!["essay-one.md", "novel-draft.md"]);

    let doc_cites = store.list_for_document("essay-one.md").unwrap();
    assert_eq!(doc_cites.len(), 1);
    assert_eq!(doc_cites[0].0.cite_key, butt_key);
    assert_eq!(doc_cites[0].1, 2);

    // Removing the citation from essay-one.md updates the bookmark's usage tags cleanly.
    store
        .record_document_citations("essay-one.md", &[])
        .unwrap();
    let updated_tags = store.get_by_key(&butt_key).unwrap().unwrap();
    assert_eq!(updated_tags.used_in_docs, vec!["novel-draft.md"]);
}

#[test]
fn fuzzy_search_matches_title_and_url_under_5ms_across_50000_bookmarks() {
    let mut entries = Vec::with_capacity(50_000);
    for i in 0..49_998 {
        entries.push(BookmarkCitation {
            id: i as i64,
            cite_key: format!("site-{i}"),
            title: format!("Reference Article Number {i} on General Topics"),
            url: format!("https://example{i}.org/articles/{i}"),
            folder: "Archive".into(),
            firefox_tags: vec![],
            authors: vec![],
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
            used_in_docs: vec![],
            is_bookmark: true,
            visit_count: 0,
            last_visit_secs: 0,
            frecency: 100,
            source: SourceKind::Bookmark,
        });
    }
    entries.push(BookmarkCitation {
        id: 50_001,
        cite_key: "bringhurst-elements".into(),
        title: "The Elements of Typographic Style".into(),
        url: "https://typographica.org/bringhurst-elements".into(),
        folder: "Typography".into(),
        firefox_tags: vec!["books".into()],
        authors: vec!["Bringhurst, Robert".into()],
        date: Some("2004".into()),
        publisher: Some("Hartley & Marks".into()),
        doi: None,
        entry_type: CitationKind::Book,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: true,
        used_in_docs: vec!["essay.md".into()],
        is_bookmark: true,
        visit_count: 10,
        last_visit_secs: 1_700_000_000,
        frecency: 500,
        source: SourceKind::Both,
    });
    entries.push(BookmarkCitation {
        id: 50_002,
        cite_key: "zortax-gpui".into(),
        title: "A Critique of GPUI".into(),
        url: "https://blog.zortax.de/posts/a-critique-of-gpui".into(),
        folder: "Rust".into(),
        firefox_tags: vec![],
        authors: vec![],
        date: Some("2026-11-08".into()),
        publisher: None,
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: true,
        used_in_docs: vec![],
        is_bookmark: true,
        visit_count: 3,
        last_visit_secs: 1_700_000_000,
        frecency: 300,
        source: SourceKind::Bookmark,
    });

    let index = CitationSearchIndex::build(entries);
    assert_eq!(index.len(), 50_000);

    // Warm the index pages once, then measure the median of 5 queries so parallel
    // checkPhase CPU contention or a single cold-cache miss does not cause a flake.
    let _ = index.search("typographic style", 10);

    let mut title_times = Vec::with_capacity(5);
    let mut title_hits = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        title_hits = index.search("typographic style", 10);
        title_times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    title_times.sort_by(f64::total_cmp);
    let title_ms = title_times[title_times.len() / 2];
    assert!(!title_hits.is_empty());
    assert_eq!(title_hits[0].cite_key, "bringhurst-elements");

    let mut url_times = Vec::with_capacity(5);
    let mut url_hits = Vec::new();
    for _ in 0..5 {
        let t1 = Instant::now();
        url_hits = index.search("zortax.de", 10);
        url_times.push(t1.elapsed().as_secs_f64() * 1000.0);
    }
    url_times.sort_by(f64::total_cmp);
    let url_ms = url_times[url_times.len() / 2];
    assert!(!url_hits.is_empty());
    assert_eq!(url_hits[0].cite_key, "zortax-gpui");

    let budget_ms = if cfg!(debug_assertions) { 60.0 } else { 5.0 };
    assert!(
        title_ms < budget_ms && url_ms < budget_ms,
        "fuzzy search over 50k bookmarks median took title={title_ms:.2}ms url={url_ms:.2}ms (budget < {budget_ms:.1}ms)"
    );
}

#[test]
fn hayagriva_formats_mla_chicago_inline_bibliography_and_footnote_modes_and_exporters() {
    let mut lib = HashMap::new();
    let entry = BookmarkCitation {
        id: 1,
        cite_key: "bringhurst2004".into(),
        title: "The Elements of Typographic Style".into(),
        url: "https://example.org/elements".into(),
        folder: "Typography".into(),
        firefox_tags: vec![],
        authors: vec!["Bringhurst, Robert".into()],
        date: Some("2004".into()),
        publisher: Some("Hartley & Marks".into()),
        doi: None,
        entry_type: CitationKind::Book,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: true,
        used_in_docs: vec!["essay.md".into()],
        is_bookmark: true,
        visit_count: 5,
        last_visit_secs: 1_700_000_000,
        frecency: 400,
        source: SourceKind::Bookmark,
    };
    lib.insert(entry.cite_key.clone(), entry.clone());

    let mut doc = DocumentBuffer::from_markdown(
        "# Typography\n\nLetters are things [@bringhurst2004, p. 17].",
    );
    let occs = extract_document_citations(&doc);
    assert_eq!(occs.len(), 1);

    // 1. MLA Inline + Works Cited.
    let mla = format_document_citations(
        &occs,
        &lib,
        CitationStyle::Mla,
        BibliographyPlacement::Bibliography,
    );
    assert_eq!(mla.inline_labels.len(), 1);
    assert!(
        mla.inline_labels[0].contains("Bringhurst"),
        "MLA inline = {}",
        mla.inline_labels[0]
    );
    assert!(mla.managed_markdown.contains("## Works Cited"));
    assert!(mla.managed_markdown.contains("Bringhurst"));

    // 2. Chicago Author-Date + Bibliography.
    let chi = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoAuthorDate,
        BibliographyPlacement::Bibliography,
    );
    assert!(
        chi.inline_labels[0].contains("Bringhurst") && chi.inline_labels[0].contains("2004"),
        "Chicago inline = {}",
        chi.inline_labels[0]
    );
    assert!(chi.managed_markdown.contains("## Bibliography"));

    // 3. Footnote mode -> superscript inline marker + Footnotes block written cleanly into doc.
    let notes = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoNotes,
        BibliographyPlacement::Footnote,
    );
    assert_eq!(notes.inline_labels[0], "¹");
    assert_eq!(notes.inline_markdown_labels[0], "[^1]");
    assert_eq!(notes.heading_title, "Notes");
    assert!(reconcile_bibliography(
        &mut doc,
        &notes.heading_title,
        &notes.bibliography_specs(),
    ));
    doc.check_invariants();

    // 4. Exporters: Rendered Markdown (MLA + Footnotes), BibTeX, CSL-JSON, Hayagriva YAML, HTML.
    let md_mla = export_markdown(&doc, &mla);
    assert!(
        !md_mla.contains("[@bringhurst2004"),
        "rendered Markdown export must replace Pandoc keys: {md_mla}"
    );
    assert!(
        md_mla.contains("Bringhurst") && md_mla.contains("## Works Cited"),
        "MLA Markdown export must include inline citation and Works Cited: {md_mla}"
    );

    let md_notes = export_markdown(&doc, &notes);
    assert!(!md_notes.contains("[@bringhurst2004"));
    assert!(
        md_notes.contains("[^1]") && md_notes.contains("[^1]: "),
        "Footnote Markdown export must emit native Markdown footnote references and definitions: {md_notes}"
    );

    let bib = export_bibtex(std::slice::from_ref(&entry));
    assert!(bib.contains("@book{bringhurst2004,") && bib.contains("Bringhurst, Robert"));

    let csl_json = export_csl_json(std::slice::from_ref(&entry));
    let parsed_json: serde_json::Value = serde_json::from_str(&csl_json).unwrap();
    assert_eq!(parsed_json[0]["id"], "bringhurst2004");

    let yaml = export_hayagriva_yaml(std::slice::from_ref(&entry));
    assert!(yaml.contains("bringhurst2004:") && yaml.contains("The Elements of Typographic Style"));

    let html = export_html(&doc, &mla, "Typography");
    assert!(html.contains("<!DOCTYPE html>") && html.contains("Bringhurst"));
}

#[test]
fn export_markdown_preserves_inline_formatting_and_distinct_locators_for_same_key() {
    let mut lib = HashMap::new();
    lib.insert(
        "bringhurst2004".into(),
        BookmarkCitation {
            id: 1,
            cite_key: "bringhurst2004".into(),
            url: "https://example.org/elements".into(),
            title: "The Elements of Typographic Style".into(),
            authors: vec!["Bringhurst, Robert".into()],
            date: Some("2004".into()),
            publisher: Some("Hartley & Marks".into()),
            doi: None,
            entry_type: CitationKind::Book,
            container_title: None,
            volume: None,
            issue: None,
            pages: None,
            folder: String::new(),
            firefox_tags: Vec::new(),
            accessed_at: "2026-04-12".into(),
            enriched: true,
            used_in_docs: Vec::new(),
            is_bookmark: true,
            visit_count: 1,
            last_visit_secs: 0,
            frecency: 100,
            source: SourceKind::Bookmark,
        },
    );

    let doc = DocumentBuffer::from_markdown(
        "# Notes\n\nRead **carefully** [@bringhurst2004, p. 12] and check `code` plus $x^2$ [@bringhurst2004, p. 45].",
    );
    let occs = extract_document_citations(&doc);
    assert_eq!(occs.len(), 2);

    let chi = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoAuthorDate,
        BibliographyPlacement::Bibliography,
    );
    let md = export_markdown(&doc, &chi);
    assert!(!md.contains("[@bringhurst2004"));
    assert!(md.contains("**carefully**"), "bold preserved: {md}");
    assert!(md.contains("`code`"), "inline code preserved: {md}");
    assert!(md.contains("$x^2$"), "inline math preserved: {md}");
    assert!(
        md.contains("12") && md.contains("45"),
        "distinct page locators preserved: {md}"
    );
    assert!(
        md.contains("## Bibliography"),
        "bibliography heading present: {md}"
    );
}

#[test]
fn parses_html_highwire_opengraph_and_dublin_core_metadata_offline() {
    let html = r#"
    <!DOCTYPE html>
    <html>
    <head>
      <title>Fallback Title</title>
      <meta name="citation_title" content="Digital Microtypography in Practice">
      <meta name="citation_author" content="Knuth, Donald E.">
      <meta name="citation_author" content="Plass, Michael F.">
      <meta name="citation_publication_date" content="1981-11-01">
      <meta name="citation_journal_title" content="Software: Practice and Experience">
      <meta name="citation_doi" content="10.1002/spe.4380111102">
    </head>
    <body></body>
    </html>
    "#;

    let meta = parse_html_metadata("https://example.org/knuth", html);
    assert_eq!(
        meta.title.as_deref(),
        Some("Digital Microtypography in Practice")
    );
    assert_eq!(
        meta.authors.as_deref(),
        Some(
            &[
                "Knuth, Donald E.".to_string(),
                "Plass, Michael F.".to_string()
            ][..]
        )
    );
    assert_eq!(meta.date.as_deref(), Some("1981-11-01"));
    assert_eq!(
        meta.publisher.as_deref(),
        Some("Software: Practice and Experience")
    );
    assert_eq!(meta.doi.as_deref(), Some("10.1002/spe.4380111102"));
    assert_eq!(meta.enriched, Some(true));
}

#[test]
fn discovers_both_firefox_and_zen_browser_profiles() {
    let fake_home = TempDir::new().unwrap();
    let ff_profile = fake_home
        .path()
        .join(".mozilla")
        .join("firefox")
        .join("abcd.default-release");
    let zen_profile = fake_home
        .path()
        .join(".zen")
        .join("a4omi0hr.Default (release)");
    let zen_config_profile = fake_home
        .path()
        .join(".config")
        .join("zen")
        .join("efgh.default");
    for p in [&ff_profile, &zen_profile, &zen_config_profile] {
        std::fs::create_dir_all(p).unwrap();
        std::fs::write(p.join("places.sqlite"), b"").unwrap();
    }

    let found = discover_firefox_profiles_in_home(fake_home.path());
    assert!(
        found.contains(&ff_profile),
        "missing Firefox profile: {found:?}"
    );
    assert!(
        found.contains(&zen_profile),
        "missing ~/.zen profile: {found:?}"
    );
    assert!(
        found.contains(&zen_config_profile),
        "missing ~/.config/zen profile: {found:?}"
    );
}

#[test]
fn citation_store_persists_daily_words_typed_counter() {
    let mut store = CitationStore::open_in_memory().unwrap();
    assert_eq!(store.words_typed_today().unwrap(), 0);
    assert_eq!(store.add_words_typed_today(15).unwrap(), 15);
    assert_eq!(store.add_words_typed_today(27).unwrap(), 42);
    assert_eq!(store.words_typed_today().unwrap(), 42);
}

#[test]
fn extracts_dois_from_doi_org_acm_springer_arxiv_and_parses_crossref_and_csl_json() {
    assert_eq!(
        extract_doi_from_url("https://doi.org/10.1145/3591285").as_deref(),
        Some("10.1145/3591285")
    );
    assert_eq!(
        extract_doi_from_url("https://dl.acm.org/doi/10.1145/3591285").as_deref(),
        Some("10.1145/3591285")
    );
    assert_eq!(
        extract_doi_from_url("https://dl.acm.org/doi/pdf/10.1145/3591285?download=true").as_deref(),
        Some("10.1145/3591285")
    );
    assert_eq!(
        extract_doi_from_url("https://dl.acm.org/doi/abs/10.1145/3613904.3642123").as_deref(),
        Some("10.1145/3613904.3642123")
    );
    assert_eq!(
        extract_doi_from_url("https://link.springer.com/article/10.1007/s00236-020-00375-5")
            .as_deref(),
        Some("10.1007/s00236-020-00375-5")
    );
    assert_eq!(
        extract_doi_from_url("https://arxiv.org/abs/2301.12345v2").as_deref(),
        Some("10.48550/arXiv.2301.12345")
    );
    assert_eq!(extract_doi_from_url("https://example.org/blog/post"), None);

    let crossref = r#"{
        "status": "ok",
        "message": {
            "DOI": "10.1145/3591285",
            "type": "proceedings-article",
            "title": ["<i>Direct</i> Manipulation Typography"],
            "author": [
                {"given": "Donald E.", "family": "Knuth"},
                {"given": "Michael F.", "family": "Plass"}
            ],
            "container-title": ["Proceedings of the ACM Symposium on Document Engineering"],
            "publisher": "Association for Computing Machinery",
            "volume": "42",
            "issue": "3",
            "page": "112-128",
            "published-print": {"date-parts": [[2023, 6, 15]]}
        }
    }"#;
    let parsed = parse_crossref_json(crossref).expect("parse crossref");
    assert_eq!(
        parsed.title.as_deref(),
        Some("Direct Manipulation Typography")
    );
    assert_eq!(
        parsed.authors.as_deref(),
        Some(
            &[
                "Knuth, Donald E.".to_string(),
                "Plass, Michael F.".to_string()
            ][..]
        )
    );
    assert_eq!(parsed.entry_type, Some(CitationKind::ConferencePaper));
    assert_eq!(
        parsed.container_title.as_deref(),
        Some("Proceedings of the ACM Symposium on Document Engineering")
    );
    assert_eq!(
        parsed.publisher.as_deref(),
        Some("Association for Computing Machinery")
    );
    assert_eq!(parsed.volume.as_deref(), Some("42"));
    assert_eq!(parsed.issue.as_deref(), Some("3"));
    assert_eq!(parsed.pages.as_deref(), Some("112-128"));
    assert_eq!(parsed.date.as_deref(), Some("2023-06-15"));
    assert_eq!(parsed.doi.as_deref(), Some("10.1145/3591285"));

    // CSL-JSON from doi.org content negotiation (e.g. DataCite / arXiv) parses cleanly too.
    let csl = r#"{
        "DOI": "10.48550/arXiv.2301.12345",
        "type": "article-journal",
        "title": "Fast Persistent Trees",
        "author": [{"given": "Ada", "family": "Lovelace"}],
        "container-title": "arXiv",
        "publisher": "arXiv",
        "issued": {"date-parts": [[2023, 1]]}
    }"#;
    let csl_meta = parse_csl_json(csl).expect("parse csl");
    assert_eq!(csl_meta.entry_type, Some(CitationKind::JournalArticle));
    assert_eq!(
        csl_meta.authors.as_deref(),
        Some(&["Lovelace, Ada".to_string()][..])
    );
    assert_eq!(csl_meta.date.as_deref(), Some("2023-01"));

    // Verify Hayagriva formats the enriched ACM paper with proceedings, pages, publisher,
    // and proper surname-only inline citations in Chicago Author-Date and MLA.
    assert_enriched_acm_csl_formatting(&parsed);
}

fn assert_enriched_acm_csl_formatting(parsed: &MetadataUpdate) {
    let mut store = CitationStore::open_in_memory().unwrap();
    store
        .upsert_firefox_bookmarks(&[RawFirefoxBookmark {
            title: "ACM Placeholder".into(),
            url: "https://dl.acm.org/doi/10.1145/3591285".into(),
            folder: "Papers".into(),
            tags: vec![],
            date_added_secs: 1_700_000_000,
        }])
        .unwrap();
    let key = store.list_all_with_usage().unwrap()[0].cite_key.clone();
    assert!(store.update_metadata(&key, parsed).unwrap());
    let stored = store.get_by_key(&key).unwrap().unwrap();
    assert_eq!(stored.entry_type, CitationKind::ConferencePaper);
    assert_eq!(
        stored.container_title.as_deref(),
        Some("Proceedings of the ACM Symposium on Document Engineering")
    );

    let mut lib = HashMap::new();
    lib.insert(key.clone(), stored.clone());
    let doc = DocumentBuffer::from_markdown(&format!("See [@{key}, p. 115]."));
    let occs = extract_document_citations(&doc);
    let chi = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoAuthorDate,
        BibliographyPlacement::Bibliography,
    );
    assert!(
        chi.inline_labels[0].contains("Knuth")
            && chi.inline_labels[0].contains("Plass")
            && chi.inline_labels[0].contains("2023")
            && !chi.inline_labels[0].contains("Donald"),
        "expected surname-only Chicago Author-Date inline, got {:?}",
        chi.inline_labels
    );
    let bib_line = &chi.entries[0].formatted_text;
    assert!(
        bib_line.contains("Proceedings of the ACM Symposium on Document Engineering")
            && bib_line.contains("Association for Computing Machinery")
            && bib_line.contains("10.1145/3591285"),
        "expected full scholarly conference bibliography details, got: {bib_line}"
    );

    // MLA includes the page range on conference proceedings as well.
    let mla = format_document_citations(
        &occs,
        &lib,
        CitationStyle::Mla,
        BibliographyPlacement::Bibliography,
    );
    assert!(
        mla.entries[0].formatted_text.contains("112")
            && mla.entries[0]
                .formatted_text
                .contains("Association for Computing Machinery"),
        "expected MLA conference entry with pages + publisher, got: {}",
        mla.entries[0].formatted_text
    );

    // Journal article includes volume, issue, and page range in Chicago Author-Date.
    let mut journal = stored;
    journal.entry_type = CitationKind::JournalArticle;
    lib.insert(key.clone(), journal);
    let chi_journal = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoAuthorDate,
        BibliographyPlacement::Bibliography,
    );
    assert!(
        chi_journal.entries[0]
            .formatted_text
            .contains("42 (3): 112"),
        "expected journal vol (issue): pages, got: {}",
        chi_journal.entries[0].formatted_text
    );
}

#[test]
fn accessed_date_flows_into_inline_chicago_author_date_when_publication_date_is_missing() {
    let mut lib = HashMap::new();
    let web = BookmarkCitation {
        id: 1,
        cite_key: "undated-blog".into(),
        title: "Practical Notes on Kerning".into(),
        url: "https://example.org/kerning-notes".into(),
        folder: String::new(),
        firefox_tags: vec![],
        authors: vec!["Robert Bringhurst".into()],
        date: None,
        publisher: Some("Type Foundry".into()),
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: false,
        used_in_docs: vec![],
        is_bookmark: true,
        visit_count: 1,
        last_visit_secs: 0,
        frecency: 100,
        source: SourceKind::Bookmark,
    };
    lib.insert("undated-blog".into(), web.clone());

    let doc = DocumentBuffer::from_markdown("See [@undated-blog].");
    let occs = extract_document_citations(&doc);
    let chi = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoAuthorDate,
        BibliographyPlacement::Bibliography,
    );
    assert!(
        chi.inline_labels[0].contains("Bringhurst")
            && !chi.inline_labels[0].contains("2026")
            && !chi.inline_labels[0].contains("Robert"),
        "undated webpage must emit surname without fabricating access year 2026 as pub year, got {:?}",
        chi.inline_labels
    );

    // Also verify lock-free `CitationSearchIndex` O(1) key lookup & in-memory patch.
    let idx = CitationSearchIndex::build(vec![web]);
    assert_eq!(
        idx.get_by_key("undated-blog").map(|c| c.title.as_str()),
        Some("Practical Notes on Kerning")
    );
    let patched = idx
        .with_patched_key(
            "undated-blog",
            &MetadataUpdate {
                date: Some("2021".into()),
                ..Default::default()
            },
        )
        .expect("patched snapshot");
    assert_eq!(
        patched
            .get_by_key("undated-blog")
            .and_then(|c| c.date.as_deref()),
        Some("2021")
    );
}

#[test]
fn parses_manual_citation_urls_bare_domains_and_dois_while_rejecting_plain_queries() {
    let full = folio_cite::parse_manual_citation_url(
        "https://blog.example.org/posts/digital-microtypography-notes",
    )
    .expect("full https URL");
    assert_eq!(
        full.url,
        "https://blog.example.org/posts/digital-microtypography-notes"
    );
    assert_eq!(full.domain, "blog.example.org");
    assert_eq!(full.doi, None);
    assert_eq!(full.fallback_title, "Digital microtypography notes");

    let arxiv = folio_cite::parse_manual_citation_url("arxiv.org/abs/2305.10403v2")
        .expect("bare domain with path");
    assert_eq!(arxiv.url, "https://arxiv.org/abs/2305.10403v2");
    assert_eq!(arxiv.domain, "arxiv.org");
    assert_eq!(arxiv.doi.as_deref(), Some("10.48550/arXiv.2305.10403"));

    let www = folio_cite::parse_manual_citation_url("www.nature.com/articles/s41586-024-00001-1")
        .expect("www URL");
    assert_eq!(
        www.url,
        "https://www.nature.com/articles/s41586-024-00001-1"
    );
    assert_eq!(www.domain, "nature.com");

    let bare_domain = folio_cite::parse_manual_citation_url("nature.com").expect("known TLD");
    assert_eq!(bare_domain.url, "https://nature.com");
    assert_eq!(bare_domain.fallback_title, "nature.com");

    let bare_doi = folio_cite::parse_manual_citation_url("10.1145/3591285").expect("bare DOI");
    assert_eq!(bare_doi.url, "https://doi.org/10.1145/3591285");
    assert_eq!(bare_doi.doi.as_deref(), Some("10.1145/3591285"));

    let prefixed_doi =
        folio_cite::parse_manual_citation_url("doi:10.1145/3591285").expect("doi: prefix");
    assert_eq!(prefixed_doi.url, "https://doi.org/10.1145/3591285");
    assert_eq!(prefixed_doi.doi.as_deref(), Some("10.1145/3591285"));

    // Reject plain search queries, incomplete schemes, non-TLD abbreviations, and unsafe schemes.
    assert!(folio_cite::parse_manual_citation_url("").is_none());
    assert!(folio_cite::parse_manual_citation_url("bringhurst").is_none());
    assert!(folio_cite::parse_manual_citation_url("smith 2020").is_none());
    assert!(folio_cite::parse_manual_citation_url("https://").is_none());
    assert!(folio_cite::parse_manual_citation_url("dr.smith").is_none());
    assert!(folio_cite::parse_manual_citation_url("javascript:alert(1)").is_none());
    assert!(folio_cite::parse_manual_citation_url("file:///etc/passwd").is_none());
}

#[test]
fn citation_store_and_search_index_upsert_manual_url_deduplicate_and_unignore() {
    let mut store = CitationStore::open_in_memory().unwrap();
    let link = folio_cite::parse_manual_citation_url("https://example.org/essays/page-rhythm")
        .expect("valid URL");

    let existing_keys = std::collections::HashSet::new();
    let rec = folio_cite::build_manual_citation_record(&link, &existing_keys);
    assert_eq!(rec.url, "https://example.org/essays/page-rhythm");
    assert!(rec.is_bookmark);
    assert_eq!(rec.folder, "Manual");
    assert!(!rec.cite_key.is_empty());

    // Insert into in-memory lock-free search index with O(1) URL lookup (trailing-slash tolerant).
    let idx = CitationSearchIndex::build(vec![]).with_added_entry(rec.clone());
    assert_eq!(
        idx.get_by_key(&rec.cite_key).map(|c| c.url.as_str()),
        Some("https://example.org/essays/page-rhythm")
    );
    assert_eq!(
        idx.get_by_url("https://example.org/essays/page-rhythm/")
            .map(|c| c.cite_key.as_str()),
        Some(rec.cite_key.as_str())
    );
    assert!(!idx.search("page rhythm", 5).is_empty());

    // Persist to SQLite, then re-upserting the same URL must return the existing row without duplicating.
    let saved1 = store.upsert_manual_citation(&rec).unwrap();
    assert_eq!(saved1.cite_key, rec.cite_key);
    let saved2 = store.upsert_manual_citation(&rec).unwrap();
    assert_eq!(saved2.cite_key, saved1.cite_key);
    assert_eq!(store.list_all_with_usage().unwrap().len(), 1);

    // If a URL was previously forgotten, explicitly re-adding it manually clears its ignore rule.
    store.forget_url(&rec.url).unwrap();
    assert_eq!(store.list_all_with_usage().unwrap().len(), 0);
    let readded = store.upsert_manual_citation(&rec).unwrap();
    assert_eq!(readded.url, rec.url);
    assert_eq!(store.list_all_with_usage().unwrap().len(), 1);
}

#[test]
fn f17_load_favicons_for_domains_returns_only_requested_normalized_domains() {
    let mut store = CitationStore::open_in_memory().unwrap();
    store
        .upsert_domain_favicons(&[
            ("example.com".into(), vec![1, 2, 3, 4]),
            ("beta.org".into(), vec![5, 6, 7]),
            ("unused.net".into(), vec![8, 9]),
        ])
        .unwrap();

    let loaded = store
        .load_favicons_for_domains(&[
            "https://Example.COM/path".into(),
            "beta.org".into(),
            "missing.io".into(),
            "example.com".into(),
        ])
        .unwrap();
    assert_eq!(loaded.len(), 2);
    assert_eq!(loaded.get("example.com"), Some(&vec![1, 2, 3, 4]));
    assert_eq!(loaded.get("beta.org"), Some(&vec![5, 6, 7]));
    assert!(!loaded.contains_key("unused.net"));
    assert!(store.load_favicons_for_domains(&[]).unwrap().is_empty());
}

#[test]
fn f17_with_updated_doc_usages_batch_matches_sequential_updates() {
    use std::collections::HashSet;

    let make_entry = |id: i64, key: &str, url: &str| BookmarkCitation {
        id,
        cite_key: key.into(),
        title: format!("Title {key}"),
        url: url.into(),
        folder: "Notes".into(),
        firefox_tags: vec![],
        authors: vec![],
        date: None,
        publisher: None,
        doi: None,
        entry_type: CitationKind::Webpage,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-14".into(),
        enriched: false,
        used_in_docs: vec![],
        is_bookmark: true,
        visit_count: 1,
        last_visit_secs: 100,
        frecency: 100,
        source: SourceKind::Bookmark,
    };

    let base = CitationSearchIndex::build(vec![
        make_entry(1, "alpha", "https://alpha.example"),
        make_entry(2, "beta", "https://beta.example"),
        make_entry(3, "gamma", "https://gamma.example"),
    ]);

    let batches = vec![
        (
            "doc-a.md".to_owned(),
            HashSet::from(["alpha".to_owned(), "beta".to_owned(), "unknown".to_owned()]),
        ),
        (
            "doc-b.md".to_owned(),
            HashSet::from(["beta".to_owned(), "gamma".to_owned()]),
        ),
        ("doc-a.md".to_owned(), HashSet::from(["gamma".to_owned()])),
    ];

    let batched = base.with_updated_doc_usages_batch(&batches);
    let mut seq = base.clone();
    for (doc_tag, keys) in &batches {
        seq = seq.with_updated_doc_usages(doc_tag, keys);
    }

    for key in ["alpha", "beta", "gamma"] {
        assert_eq!(
            batched.get_by_key(key).map(|e| &e.used_in_docs),
            seq.get_by_key(key).map(|e| &e.used_in_docs),
            "mismatch for cite_key {key}"
        );
    }
    assert!(batched.get_by_key("alpha").unwrap().used_in_docs.is_empty());
    assert_eq!(batched.get_by_key("beta").unwrap().used_in_docs, vec!["doc-b.md"]);
    assert_eq!(
        batched.get_by_key("gamma").unwrap().used_in_docs,
        vec!["doc-a.md", "doc-b.md"]
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    #[test]
    fn prop_f17_with_updated_doc_usages_batch_matches_sequential_oracle(
        batches in proptest::collection::vec(
            (
                proptest::sample::select(vec!["d0.md", "d1.md", "d2.md"]),
                proptest::collection::hash_set(
                    proptest::sample::select(vec!["k0", "k1", "k2", "k3", "unknown"]),
                    0..=4,
                ),
            ),
            0..=6,
        ),
    ) {
        let entries: Vec<BookmarkCitation> = (0..4)
            .map(|i| BookmarkCitation {
                id: i as i64 + 1,
                cite_key: format!("k{i}"),
                title: format!("Title {i}"),
                url: format!("https://site{i}.example"),
                folder: "Archive".into(),
                firefox_tags: vec![],
                authors: vec![],
                date: None,
                publisher: None,
                doi: None,
                entry_type: CitationKind::Webpage,
                container_title: None,
                volume: None,
                issue: None,
                pages: None,
                accessed_at: "2026-12-14".into(),
                enriched: false,
                used_in_docs: vec![],
                is_bookmark: true,
                visit_count: 1,
                last_visit_secs: 100,
                frecency: 100,
                source: SourceKind::Bookmark,
            })
            .collect();
        let base = CitationSearchIndex::build(entries);
        let owned_batches: Vec<(String, std::collections::HashSet<String>)> = batches
            .into_iter()
            .map(|(doc, keys)| {
                (
                    doc.to_owned(),
                    keys.into_iter().map(str::to_owned).collect(),
                )
            })
            .collect();

        let batched = base.with_updated_doc_usages_batch(&owned_batches);
        let mut seq = base.clone();
        for (doc, keys) in &owned_batches {
            seq = seq.with_updated_doc_usages(doc, keys);
        }

        for i in 0..4 {
            let key = format!("k{i}");
            proptest::prop_assert_eq!(
                batched.get_by_key(&key).map(|e| &e.used_in_docs),
                seq.get_by_key(&key).map(|e| &e.used_in_docs)
            );
        }
    }
}
