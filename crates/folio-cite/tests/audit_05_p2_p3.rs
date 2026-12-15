//! RED/GREEN specifications for Audit 05 P2/P3 findings in `folio-cite`
//! (`INT-12` store perms, `CITE-09`..`CITE-15`).

use arc_swap::ArcSwap;
use folio_cite::{
    BibliographyPlacement, BookmarkCitation, CitationDocConfig, CitationKind, CitationSearchIndex,
    CitationStore, CitationStyle, CitationWorker, CitationWorkerHooks, LocalBrowserProfile,
    LocalBrowserWatcher, SharedCitationCache, discover_chromium_profiles_in_home,
    discover_firefox_profiles_in_home, export_bibtex, export_csl_json, export_hayagriva_yaml,
    export_html, export_markdown, format_document_citations, parse_crossref_json,
    parse_html_metadata,
};
use folio_core::{
    BlockData, BlockFlags, DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub,
    SharedDocument, extract_document_citations,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn sample_cite(key: &str, url: &str, title: &str) -> BookmarkCitation {
    BookmarkCitation {
        id: 1,
        cite_key: key.into(),
        title: title.into(),
        url: url.into(),
        folder: String::new(),
        firefox_tags: Vec::new(),
        authors: vec!["Alice Smith".into()],
        date: Some("2024-03-15".into()),
        publisher: Some("Acme Press".into()),
        doi: None,
        entry_type: CitationKind::Book,
        container_title: None,
        volume: None,
        issue: None,
        pages: None,
        accessed_at: "2026-12-08".into(),
        enriched: true,
        used_in_docs: Vec::new(),
        is_bookmark: true,
        visit_count: 1,
        last_visit_secs: 1_700_000_000,
        frecency: 100,
        source: folio_cite::SourceKind::Bookmark,
    }
}

#[test]
fn cite10_html_metadata_decodes_entities_once_skips_comments_scripts_and_preserves_math_lt() {
    let html = r#"
    <html>
      <head>
        <!-- <meta name="citation_title" content="Comment Fake Title"> -->
        <script>const fake = '<meta name="citation_title" content="Script Fake Title">';</script>
        <style>/* <meta name="citation_title" content="Style Fake Title"> */</style>
        <metadata name="citation_title" content="Wrong Tag Name"></metadata>
        <meta name = "citation_title" content = "a > b &amp;lt; c &#8217; &#x2019; &mdash; &nbsp;end">
        <meta name="citation_author" content="Ada Lovelace">
        <meta name="citation_author" content="Ada Lovelace">
        <meta name="citation_author" content="Grace Hopper">
        <title>Fallback</title>
      </head>
    </html>
    "#;
    let meta = parse_html_metadata("https://example.org/paper", html);
    assert_eq!(
        meta.title.as_deref(),
        Some("a > b &lt; c \u{2019} \u{2019} \u{2014} \u{00A0}end"),
        "single-pass entity decoding must not double-decode &amp;lt; and must ignore comments/scripts/metadata tag"
    );
    assert_eq!(
        meta.authors.as_deref(),
        Some(&["Ada Lovelace".to_owned(), "Grace Hopper".to_owned()][..])
    );

    // Crossref inline markup stripping must not truncate at mathematical `<`.
    let cr_json = serde_json::json!({
        "message": {
            "title": ["Complexity of n < 2^k algorithms <i>fast</i> &amp;lt; exact"],
            "author": [
                {"family": "Knuth", "given": "Donald"}
            ]
        }
    });
    let cr = parse_crossref_json(&cr_json.to_string()).expect("parse crossref");
    assert_eq!(
        cr.title.as_deref(),
        Some("Complexity of n < 2^k algorithms fast &lt; exact"),
        "strip_inline_markup must preserve mathematical `<` and avoid double-decoding"
    );
}

#[test]
fn cite11_yaml_and_bibtex_escape_untrusted_metadata_and_prevent_injection() {
    let mut hostile = sample_cite(
        "bad key:with\nnewline",
        "https://example.org/a?x=1&y=2",
        "Line1\n  injected: evil \"quoted\" \\path",
    );
    hostile.authors = vec!["Barnes and Noble".into(), "O'Neil & Co #1 50%".into()];
    hostile.date = Some("March 15, 2024: updated\n  evil: true".into());
    hostile.accessed_at = "2026-12-08\n  pwned: 1".into();
    hostile.publisher = Some("Bad\\}Close %comment #hash &amp".into());

    let yaml = export_hayagriva_yaml(std::slice::from_ref(&hostile));
    let parsed_lib = hayagriva::io::from_yaml_str(&yaml)
        .unwrap_or_else(|e| panic!("Hayagriva YAML must parse cleanly ({e:?}):\n{yaml}"));
    assert_eq!(
        parsed_lib.len(),
        1,
        "newline in cite_key/title/date must not inject extra YAML entries:\n{yaml}"
    );
    assert!(
        !yaml.contains("\n  injected:")
            && !yaml.contains("\n  evil:")
            && !yaml.contains("\n  pwned:"),
        "untrusted newlines in metadata must be escaped inside quoted YAML strings:\n{yaml}"
    );

    let bib = export_bibtex(std::slice::from_ref(&hostile));
    assert!(
        !bib.contains("bad key:with\nnewline"),
        "BibTeX cite_key must be sanitized:\n{bib}"
    );
    assert!(
        bib.contains("\\textbackslash{}\\}"),
        "BibTeX must escape backslash before braces so \\}} cannot break out of field:\n{bib}"
    );
    assert!(
        bib.contains("\\%") && bib.contains("\\#") && bib.contains("\\&"),
        "BibTeX must escape %, #, &:\n{bib}"
    );
    assert!(
        bib.contains("{Barnes and Noble}"),
        "organizational author containing ' and ' must be braced in BibTeX:\n{bib}"
    );
    assert!(
        !bib.contains("urldate = {2026-12-08\n"),
        "urldate must escape/sanitize newlines:\n{bib}"
    );
}

#[test]
fn cite12_exporters_skip_omitted_blocks_group_html_lists_use_ul_for_bib_and_parse_iso_slash_dates()
{
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Visible Title"),
        BlockData::text("Secret omitted draft block."),
        BlockData::bullet_item("Bullet one"),
        BlockData::bullet_item("Bullet two"),
        BlockData::numbered_item("First step"),
        BlockData::numbered_item("Second step"),
    ]);
    doc.set_block_flag(1, BlockFlags::OMITTED, DocPos::ZERO);

    let mut lib = HashMap::new();
    let mut cite = sample_cite("smith2024", "https://example.org/x", "Study");
    cite.date = Some("2024-03-15T10:00:00Z".into());
    lib.insert("smith2024".into(), cite.clone());

    let mut cite_slash = sample_cite("jones2023", "https://example.org/y", "Slash Date");
    cite_slash.date = Some("2023/07/04".into());

    let csl_json = export_csl_json(&[cite.clone(), cite_slash]);
    let arr: serde_json::Value = serde_json::from_str(&csl_json).expect("valid csl json");
    assert_eq!(
        arr[0]["issued"]["date-parts"][0],
        serde_json::json!([2024, 3, 15]),
        "ISO timestamp must preserve year/month/day in CSL-JSON"
    );
    assert_eq!(
        arr[1]["issued"]["date-parts"][0],
        serde_json::json!([2023, 7, 4]),
        "slash date must parse into year/month/day in CSL-JSON"
    );

    let cited_doc = DocumentBuffer::from_blocks(vec![
        BlockData::heading(1, "Visible Title"),
        BlockData::text("Secret omitted draft block."),
        BlockData::text("Cited prose [@smith2024]."),
        BlockData::bullet_item("Bullet one"),
        BlockData::bullet_item("Bullet two"),
        BlockData::numbered_item("First step"),
        BlockData::numbered_item("Second step"),
    ]);
    let mut cited_doc = cited_doc;
    cited_doc.set_block_flag(1, BlockFlags::OMITTED, DocPos::ZERO);
    let occs = extract_document_citations(&cited_doc);
    let formatted_bib = format_document_citations(
        &occs,
        &lib,
        CitationStyle::Mla,
        BibliographyPlacement::Bibliography,
    );
    let formatted_notes = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoNotes,
        BibliographyPlacement::Footnote,
    );

    let md = export_markdown(&cited_doc, &formatted_bib);
    assert!(
        !md.contains("Secret omitted draft block"),
        "export_markdown must skip omitted blocks:\n{md}"
    );
    let md_no_cites = export_markdown(&doc, &Default::default());
    assert!(
        !md_no_cites.contains("Secret omitted draft block"),
        "export_markdown with no citations must also skip omitted blocks:\n{md_no_cites}"
    );

    let html_bib = export_html(&cited_doc, &formatted_bib, "Test");
    assert!(
        !html_bib.contains("Secret omitted draft block"),
        "export_html must skip omitted blocks:\n{html_bib}"
    );
    assert!(
        html_bib.contains("<ul>\n<li>Bullet one</li>\n<li>Bullet two</li>\n</ul>")
            || html_bib.contains("<ul><li>Bullet one</li><li>Bullet two</li></ul>"),
        "contiguous BulletItems must share one <ul>:\n{html_bib}"
    );
    assert!(
        html_bib.contains("<ol>\n<li>First step</li>\n<li>Second step</li>\n</ol>")
            || html_bib.contains("<ol><li>First step</li><li>Second step</li></ol>"),
        "contiguous NumberedItems must share one <ol>:\n{html_bib}"
    );
    assert!(
        html_bib.contains("<section class=\"bibliography\"><h2>Works Cited</h2><ul"),
        "alphabetical Bibliography must use <ul> rather than <ol>:\n{html_bib}"
    );

    let html_notes = export_html(&cited_doc, &formatted_notes, "Test Notes");
    assert!(
        html_notes.contains("<section class=\"bibliography\"><h2>Notes</h2><ol>"),
        "Footnote placement must use <ol>:\n{html_notes}"
    );
}

#[test]
fn cite13_and_cite15_csl_markdown_links_undated_nd_author_particles_suffixes_and_locators() {
    let mut lib = HashMap::new();

    // 1. Wikipedia URL with parentheses + undated webpage (must not fabricate access year as pub date).
    let mut wiki = sample_cite(
        "rustwiki",
        "https://en.wikipedia.org/wiki/Rust_(programming_language)",
        "Rust (programming language)",
    );
    wiki.entry_type = CitationKind::Webpage;
    wiki.date = None;
    wiki.authors = vec!["New York Times".into()];
    wiki.accessed_at = "2026-12-08".into();
    lib.insert("rustwiki".into(), wiki);

    // 2. Author with nobiliary particle ("Ludwig van Beethoven") and suffix ("Martin Luther King Jr.").
    let mut classic = sample_cite(
        "beethoven1824",
        "https://example.org/symphony",
        "Symphony No. 9",
    );
    classic.authors = vec![
        "Ludwig van Beethoven".into(),
        "Martin Luther King Jr.".into(),
    ];
    classic.date = Some("1824".into());
    lib.insert("beethoven1824".into(), classic);

    let doc = DocumentBuffer::from_markdown(
        "See [@rustwiki] and [@beethoven1824, ch. 3] and [@beethoven1824, sec. 2].",
    );
    let occs = extract_document_citations(&doc);

    let chi = format_document_citations(
        &occs,
        &lib,
        CitationStyle::ChicagoAuthorDate,
        BibliographyPlacement::Bibliography,
    );
    // Undated webpage must not fabricate 2026 as publication year in inline citation!
    assert!(
        !chi.inline_labels[0].contains("2026"),
        "undated webpage must not fabricate access year 2026 as publication date: {:?}",
        chi.inline_labels[0]
    );
    assert!(
        !chi.inline_labels[0].contains("Times, New"),
        "organization name 'New York Times' must not be flipped to 'Times, New': {:?}",
        chi.inline_labels[0]
    );
    // Wikipedia URL parentheses in Markdown link must be percent-encoded so CommonMark link stays valid.
    let wiki_entry = chi
        .entries
        .iter()
        .find(|e| e.cite_key == "rustwiki")
        .expect("wiki entry");
    assert!(
        !wiki_entry
            .formatted_markdown
            .contains("(https://en.wikipedia.org/wiki/Rust_(programming_language))"),
        "Markdown link URL must percent-encode '(' and ')' so CommonMark link doesn't break: {}",
        wiki_entry.formatted_markdown
    );
    assert!(
        wiki_entry
            .formatted_markdown
            .contains("Rust_%28programming_language%29"),
        "expected percent-encoded parens in URL: {}",
        wiki_entry.formatted_markdown
    );

    // Particle "van" must live in Person::prefix (not given_name) and suffix "Jr." in Person::suffix.
    let classic_haya = folio_cite::csl::bookmark_to_hayagriva_entry(&lib["beethoven1824"]);
    let authors = classic_haya.authors().expect("structured authors");
    assert_eq!(authors[0].name, "Beethoven");
    assert_eq!(authors[0].given_name.as_deref(), Some("Ludwig"));
    assert_eq!(authors[0].prefix.as_deref(), Some("van"));
    assert_eq!(authors[0].suffix.as_deref(), None);
    assert_eq!(authors[1].name, "King");
    assert_eq!(authors[1].given_name.as_deref(), Some("Martin Luther"));
    assert_eq!(authors[1].prefix.as_deref(), None);
    assert_eq!(authors[1].suffix.as_deref(), Some("Jr."));

    let classic_entry = chi
        .entries
        .iter()
        .find(|e| e.cite_key == "beethoven1824")
        .expect("classic entry");
    assert!(
        classic_entry.formatted_text.contains("King Jr.")
            || classic_entry.formatted_text.contains("King, Martin Luther, Jr."),
        "suffix 'Jr.' must remain properly formatted as suffix: {}",
        classic_entry.formatted_text
    );

    // CITE-15: Locator prefixes `ch. 3` and `sec. 2` must not be forced into page locators ("p. ch. 3").
    assert!(
        !chi.inline_labels[1].contains("p. ch.") && chi.inline_labels[1].contains("chap. 3"),
        "expected chapter locator for 'ch. 3', got {:?}",
        chi.inline_labels[1]
    );
    assert!(
        !chi.inline_labels[2].contains("p. sec.") && chi.inline_labels[2].contains("sec. 2"),
        "expected section locator for 'sec. 2', got {:?}",
        chi.inline_labels[2]
    );
}

#[test]
fn int12_and_cite14_store_perms_pragmas_forget_orphans_and_search_index_ranking() {
    let dir = tempdir().expect("tempdir");
    let data_dir = dir.path().join("folio-data");
    fs::create_dir_all(&data_dir).expect("mkdir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&data_dir, fs::Permissions::from_mode(0o755)).expect("chmod 0755");
    }

    let db_path = data_dir.join("citations.db");
    let mut store = CitationStore::open(&db_path).expect("open store");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = fs::metadata(&data_dir).expect("dir stat").permissions().mode() & 0o777;
        let db_mode = fs::metadata(&db_path).expect("db stat").permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "CitationStore::open must tighten existing dir to 0700");
        assert_eq!(db_mode, 0o600, "CitationStore::open must set citations.db mode to 0600");
    }

    // Seed two citations, usages, and subdomain favicons.
    let e1 = sample_cite("knuth1984", "https://sub.example.com/tex/", "The TeXbook");
    let e2 = sample_cite("lamport1994", "https://example.com/latex", "LaTeX Guide");
    store.upsert_manual_citation(&e1).expect("insert e1");
    store.upsert_manual_citation(&e2).expect("insert e2");
    store
        .record_document_citations("/tmp/doc.md", &["knuth1984".into(), "lamport1994".into()])
        .expect("record usages");
    store
        .upsert_domain_favicons(&[
            ("example.com".into(), vec![1, 2, 3]),
            ("sub.example.com".into(), vec![4, 5, 6]),
            ("other.org".into(), vec![7, 8, 9]),
        ])
        .expect("insert favicons");

    // forget_url without trailing slash must remove trailing-slash URL AND its document_usages row!
    let removed_u = store
        .forget_url("https://sub.example.com/tex")
        .expect("forget url");
    assert_eq!(
        removed_u, 1,
        "forget_url must match trailing-slash URL variant"
    );

    // forget_domain must remove remaining citations, document_usages, AND subdomain favicons.
    let removed_d = store.forget_domain("example.com").expect("forget domain");
    assert_eq!(removed_d, 1);

    let favs = store.load_all_favicons().expect("load favicons");
    assert!(
        !favs.contains_key("example.com") && !favs.contains_key("sub.example.com"),
        "forget_domain must delete root and subdomain favicons, left: {:?}",
        favs.keys().collect::<Vec<_>>()
    );
    assert!(favs.contains_key("other.org"), "unrelated domain favicon must stay");

    // Verify document_usages has no orphaned rows for forgotten keys using a second sqlite handle.
    let verify_conn = rusqlite::Connection::open(&db_path).expect("open verify");
    let orphan_usages: i64 = verify_conn
        .query_row("SELECT COUNT(*) FROM document_usages", [], |r| r.get(0))
        .expect("count usages");
    assert_eq!(
        orphan_usages, 0,
        "forget_url / forget_domain must delete orphaned document_usages rows"
    );
    let idx_count: i64 = verify_conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name IN ('idx_citations_ranking', 'idx_citations_source')",
            [],
            |r| r.get(0),
        )
        .expect("count indexes");
    assert_eq!(idx_count, 2, "ranking and source indexes must exist");

    // CitationSearchIndex: cite_key searchable + empty_query matches fresh build after overlay mutations.
    let mut base_a = sample_cite("alpha_rare_key", "https://a.org/1", "Ordinary Title");
    base_a.id = 1;
    base_a.frecency = 50;
    let mut base_b = sample_cite("beta_key", "https://b.org/2", "Second Entry");
    base_b.id = 2;
    base_b.frecency = 10;
    let idx0 = CitationSearchIndex::build(vec![base_a.clone(), base_b.clone()]);
    let key_hits = idx0.search("alpha_rare_key", 5);
    assert!(
        key_hits.iter().any(|h| h.cite_key == "alpha_rare_key"),
        "typing exact cite_key must match in CitationSearchIndex::search"
    );

    // Promote beta_key by citing it, and add a new high-frecency bookmark gamma_key:
    // empty-query ranking must move cited beta_key to top and rank gamma_key ahead of alpha_rare_key!
    let mut gamma = sample_cite("gamma_key", "https://g.org/3", "Top New Bookmark");
    gamma.id = 3;
    gamma.frecency = 999;
    let idx1 = idx0
        .with_added_entry(gamma.clone())
        .with_updated_doc_usages("/doc.md", &HashSet::from(["beta_key".to_owned()]));
    let empty_hits = idx1.search("", 10);
    let keys_order: Vec<&str> = empty_hits.iter().map(|h| h.cite_key.as_str()).collect();
    assert_eq!(
        keys_order,
        vec!["beta_key", "gamma_key", "alpha_rare_key"],
        "empty-query order after overlay mutations must match canonical ranking (cited > frecency)"
    );
}

#[test]
fn cite09_and_cite15_watcher_drop_joins_fast_canonical_profile_dedup_and_worker_drop_join() {
    // 1. Canonical profile deduplication across symlinks (Unix).
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let home = tempdir().expect("tempdir");
        let real_ff = home.path().join(".mozilla").join("firefox").join("abc.default");
        fs::create_dir_all(&real_ff).expect("mkdir ff");
        fs::write(real_ff.join("places.sqlite"), b"stub").expect("write places");
        let cfg_ff_root = home.path().join(".config").join("mozilla").join("firefox");
        fs::create_dir_all(&cfg_ff_root).expect("mkdir cfg ff");
        symlink(&real_ff, cfg_ff_root.join("abc.default")).expect("symlink ff");
        let ff_profiles = discover_firefox_profiles_in_home(home.path());
        assert_eq!(
            ff_profiles.len(),
            1,
            "symlinked Firefox profile must deduplicate to 1 canonical entry: {ff_profiles:?}"
        );

        let real_ch = home.path().join(".config").join("google-chrome").join("Default");
        fs::create_dir_all(&real_ch).expect("mkdir ch");
        fs::write(real_ch.join("Bookmarks"), b"{}").expect("write bookmarks");
        let flatpak_ch_root = home
            .path()
            .join(".var")
            .join("app")
            .join("com.google.Chrome")
            .join("config")
            .join("google-chrome");
        fs::create_dir_all(&flatpak_ch_root).expect("mkdir flatpak ch");
        symlink(&real_ch, flatpak_ch_root.join("Default")).expect("symlink ch");
        let ch_profiles = discover_chromium_profiles_in_home(home.path());
        assert_eq!(
            ch_profiles.len(),
            1,
            "symlinked Chromium profile must deduplicate to 1 canonical entry: {ch_profiles:?}"
        );
    }

    // 2. LocalBrowserWatcher::drop wakes immediately (well under 500 ms, never sleeping 2 s) and joins cleanly.
    let tmp = tempdir().expect("tempdir");
    let prof_dir = tmp.path().join("profile");
    fs::create_dir_all(&prof_dir).expect("mkdir profile");
    let dropped_flag = Arc::new(AtomicBool::new(false));
    let called_after_drop = Arc::new(AtomicUsize::new(0));
    let df = Arc::clone(&dropped_flag);
    let cad = Arc::clone(&called_after_drop);
    let watcher = LocalBrowserWatcher::spawn_full(
        vec![LocalBrowserProfile::Firefox(prof_dir)],
        move |_, _, _| {
            if df.load(Ordering::SeqCst) {
                cad.fetch_add(1, Ordering::SeqCst);
            }
        },
    );
    let start = Instant::now();
    drop(watcher);
    dropped_flag.store(true, Ordering::SeqCst);
    assert!(
        start.elapsed() < Duration::from_millis(500),
        "LocalBrowserWatcher::drop must wake promptly and join instead of sleeping 2s (took {:?})",
        start.elapsed()
    );
    assert_eq!(called_after_drop.load(Ordering::SeqCst), 0);

    // 3. CitationWorker::drop closes cmd_tx and joins its worker thread so in-flight callbacks finish before drop returns.
    let hub = DocumentIndexHub::new();
    let cache = Arc::new(SharedCitationCache::new());
    let mut lib = CitationSearchIndex::build(vec![sample_cite(
        "smith2024",
        "https://example.org/x",
        "Study",
    )]);
    let _ = &mut lib;
    let index = Arc::new(ArcSwap::from_pointee(lib));
    let worker_done = Arc::new(AtomicBool::new(false));
    let done_clone = Arc::clone(&worker_done);
    let worker = Arc::new(CitationWorker::spawn(
        Arc::clone(&cache),
        index,
        hub.writeback_sender(),
        CitationDocConfig::default(),
        CitationWorkerHooks::default(),
    ));
    worker.set_on_published(Arc::new(move |_, _| {
        std::thread::sleep(Duration::from_millis(60));
        done_clone.store(true, Ordering::SeqCst);
    }));
    let shared = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("See [@smith2024]."),
        hub.clone(),
    );
    let snap = shared.snapshot();
    worker.on_document_event(&folio_core::DocumentEvent {
        doc_id: 1,
        snapshot: snap,
        origin: folio_core::EditOrigin::User,
        viewport_blocks: 0..1,
        is_active: true,
        content_changes: Vec::new().into(),
    });
    drop(worker);
    assert!(
        worker_done.load(Ordering::SeqCst),
        "CitationWorker::drop must join its background thread before returning so in-flight callbacks finish"
    );
}
