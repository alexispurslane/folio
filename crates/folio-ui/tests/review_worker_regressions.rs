//! Targeted release-hardening regression tests for B1 (unified scale-factor observation),
//! I1 (duplicate citation `CitationsUpdated` push without noisy clean-prose wakeups), and
//! M2 (Unicode picker quantized scrolling).

use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};
use folio_core::{DocPos, EditOrigin};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioBootConfig, Message, WorkerEvent};
use folio_ui::{FolioApp, UnicodePickerAction};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn boot_test_app(markdown: &str) -> (FolioApp, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("regression.md");
    std::fs::write(&md_path, markdown).expect("write md");

    let db_path = dir.path().join("citations.db");
    let mut store = CitationStore::open(&db_path).expect("open sqlite");
    store
        .upsert_manual_citation(&BookmarkCitation {
            id: 0,
            cite_key: "smith2020".into(),
            url: "https://example.org/smith2020".into(),
            title: "Book One".into(),
            folder: String::new(),
            firefox_tags: vec![],
            authors: vec!["Alice Smith".into()],
            date: Some("2020".into()),
            accessed_at: "2026-12-10".into(),
            entry_type: CitationKind::Book,
            container_title: None,
            publisher: Some("Press".into()),
            volume: None,
            issue: None,
            pages: None,
            doi: None,
            enriched: true,
            used_in_docs: vec![],
            is_bookmark: true,
            source: SourceKind::Bookmark,
            visit_count: 1,
            last_visit_secs: 0,
            frecency: 0,
        })
        .expect("seed citation");
    drop(store);

    let dict = Arc::new(SpellDictionary::from_entries([
        ("again", 100),
        ("calm", 100),
        ("cited", 100),
        ("plain", 100),
        ("second", 100),
        ("block", 100),
    ]));

    let (app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![md_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (app, dir)
}

fn wait_workers_idle(app: &FolioApp) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.has_pending_background_workers() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        !app.has_pending_background_workers(),
        "background workers did not settle"
    );
}

#[test]
fn window_scale_factor_observed_updates_atomic_and_ignores_invalid_values() {
    let (mut app, _dir) = boot_test_app("Plain block.");
    let load_scale = |a: &FolioApp| f32::from_bits(a.services.observed_scale.load(Ordering::Relaxed));

    assert_eq!(load_scale(&app), 1.0);

    let _ = app.update(Message::WindowScaleFactorObserved(1.5));
    assert_eq!(load_scale(&app), 1.5);

    // Invalid (zero, negative, NaN, infinite) scale values must be ignored safely.
    for invalid in [0.0_f32, -1.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let _ = app.update(Message::WindowScaleFactorObserved(invalid));
        assert_eq!(
            load_scale(&app),
            1.5,
            "invalid scale {invalid:?} must not overwrite valid observed_scale"
        );
    }

    // Valid extreme positive scales clamp safely into [0.5, 4.0].
    let _ = app.update(Message::WindowScaleFactorObserved(0.1));
    assert_eq!(load_scale(&app), 0.5);

    let _ = app.update(Message::WindowScaleFactorObserved(8.0));
    assert_eq!(load_scale(&app), 4.0);
}

#[test]
fn duplicate_citation_emits_citations_updated_while_clean_prose_stays_silent() {
    let (mut app, _dir) = boot_test_app("Cited [@smith2020].\n\nPlain second block.");
    for _ in 0..3 {
        app.flush_background_workers_sync();
        let _ = app.drain_worker_events_sync();
    }
    wait_workers_idle(&app);
    let _ = app.take_queued_worker_events_sync();

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();

    // 1. Clean prose edit in block 1 must NOT emit CitationsUpdated.
    shared_doc.edit(EditOrigin::User, |buf| {
        let _ = buf.insert_text(DocPos::new(1, 5), " calm");
    });
    wait_workers_idle(&app);
    let clean_events = app.take_queued_worker_events_sync();
    assert!(
        !clean_events
            .iter()
            .any(|ev| matches!(ev, WorkerEvent::CitationsUpdated { .. })),
        "clean prose edit must not emit CitationsUpdated, got {clean_events:?}"
    );

    // 2. Adding a duplicate [@smith2020] (same inline label, updated occurrence count) MUST emit CitationsUpdated.
    shared_doc.edit(EditOrigin::User, |buf| {
        let len = buf.block_text_len(1);
        let _ = buf.insert_text(DocPos::new(1, len), " Again [@smith2020].");
    });
    wait_workers_idle(&app);
    let dup_events = app.take_queued_worker_events_sync();
    assert!(
        dup_events.iter().any(|ev| matches!(
            ev,
            WorkerEvent::CitationsUpdated {
                doc_id: id,
                labels_changed: false
            } if *id == doc_id.0
        )),
        "duplicate citation edit must emit WorkerEvent::CitationsUpdated, got {dup_events:?}"
    );
    assert_eq!(
        app.services.citation_cache.doc_output(doc_id.0).occurrences.len(),
        2
    );
}

#[test]
fn unicode_picker_scroll_y_and_keyboard_step_remain_consistent() {
    let (mut app, _dir) = boot_test_app("Plain block.");
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Open));
    assert!(app.active_unicode_picker_snapshot().is_some());

    // Sub-row scroll changes and row-crossing scroll changes both leave the picker healthy.
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::ScrollY(12)));
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::ScrollY(108)));
    let _ = app.update(Message::UnicodePicker(UnicodePickerAction::Step {
        dx: 0,
        dy: 1,
    }));
    let (_query, selected, _count) = app
        .active_unicode_picker_snapshot()
        .expect("picker must stay open");
    assert!(selected > 0);
}
