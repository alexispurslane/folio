//! Deterministic unit, live async stream, and end-to-end `FolioApp` tests for the push-based
//! `WorkerEvent` pipeline (`Subscription::run_with`, zero `ConvergenceTick` polling timers).

use folio_cite::{BookmarkCitation, CitationKind, CitationSearchIndex, CitationStore, SourceKind};
use folio_core::{BlockType, DocPos, EditOrigin, HeightState, MeasuredHeightEntry, TreeWriteback};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, Rect};
use folio_ui::app::{
    CitationIndexPatch, FolioBootConfig, Message, RightDrawer, WorkerEvent, coalesce_worker_events,
    worker_event_stream, worker_events,
};
use folio_ui::platform::HostSaveOutcome;
use folio_ui::{
    DocumentWidgetEvent, FolioApp, FrameGeometryUpdate, VisibleBlockRect, VisibleImageRect,
};
use iced::futures::StreamExt;
use iced::{Settings as IcedSettings, Size};
use iced_test::Simulator;
use std::collections::HashSet;
use std::sync::{Arc, Once};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: invoked once before any `iced_test::Simulator` initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

fn sample_frame_geometry(tab_id: u64, viewport_width: f32) -> FrameGeometryUpdate {
    FrameGeometryUpdate {
        tab_id,
        viewport_width,
        viewport_height: 800.0,
        canvas_origin_x: 0.0,
        canvas_origin_y: 48.0,
        last_selection_rect: None,
        last_selection_handles: None,
        word_ghost_rect: None,
        visible_blocks: Arc::from([VisibleBlockRect {
            block_idx: 0,
            block_type: BlockType::Heading1,
            x: 80.0,
            y: 20.0,
            width: 640.0,
            height: 40.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
            grip_y: 20.0,
        }]),
        applied_parting: None,
        visible_images: Arc::from([]),
        visible_videos: Arc::from([]),
        visible_transclusions: Arc::from([]),
        visible_metadata: None,
        visible_citations: Arc::from([]),
        visible_links: Arc::from([]),
        comment_anchors_sig: 0,
        drawn_scroll_y: 0.0,
        typewriter_target_scroll_y: None,
    }
}

fn build_mini_spell_dict() -> Arc<SpellDictionary> {
    let words: Vec<(&str, u64)> = vec![
        ("about", 100),
        ("draft", 90),
        ("opening", 90),
        ("paragraph", 80),
        ("see", 95),
        ("typography", 95),
    ];
    Arc::new(SpellDictionary::from_entries(words))
}

fn boot_test_app(markdown: &str) -> (FolioApp, TempDir) {
    let dir = TempDir::new().expect("tempdir");
    let md_path = dir.path().join("worker_events.md");
    std::fs::write(&md_path, markdown).expect("write md");

    let db_path = dir.path().join("citations.db");
    let mut store = CitationStore::open(&db_path).expect("open sqlite");
    store
        .upsert_manual_citation(&BookmarkCitation {
            id: 0,
            cite_key: "knuth84".into(),
            url: "https://tug.org/texbook".into(),
            title: "The TeXbook".into(),
            folder: String::new(),
            firefox_tags: vec![],
            authors: vec!["Donald Knuth".into()],
            date: Some("1984".into()),
            accessed_at: "2026-12-10".into(),
            entry_type: CitationKind::Book,
            container_title: None,
            publisher: Some("Addison-Wesley".into()),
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

    let (app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: build_mini_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![md_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (app, dir)
}

#[test]
fn coalesce_worker_events_deduplicates_all_variants() {
    let geom_t1_old = sample_frame_geometry(1, 900.0);
    let geom_t1_new = sample_frame_geometry(1, 1024.0);
    let geom_t2 = sample_frame_geometry(2, 640.0);
    let burst = vec![
        WorkerEvent::WritebackReady,
        WorkerEvent::SpellUpdated {
            doc_id: 1,
            revision: 3,
        },
        WorkerEvent::EntityIndexUpdated {
            doc_id: 1,
            revision: 2,
        },
        WorkerEvent::SearchUpdated { revision: 10 },
        WorkerEvent::CitationsUpdated {
            doc_id: 1,
            labels_changed: false,
        },
        WorkerEvent::FaviconReady {
            domain: "a.example".into(),
            bytes: vec![1, 2],
        },
        WorkerEvent::FrameGeometryReady(Box::new(geom_t1_old)),
        WorkerEvent::PaneViewportSized {
            tab_id: 1,
            width: 900.0,
            height: 700.0,
        },
        WorkerEvent::WritebackReady,
        WorkerEvent::SpellUpdated {
            doc_id: 1,
            revision: 9,
        },
        WorkerEvent::SpellUpdated {
            doc_id: 2,
            revision: 4,
        },
        WorkerEvent::EntityIndexUpdated {
            doc_id: 1,
            revision: 7,
        },
        WorkerEvent::EntityIndexUpdated {
            doc_id: 2,
            revision: 3,
        },
        WorkerEvent::SearchUpdated { revision: 14 },
        WorkerEvent::CitationsUpdated {
            doc_id: 1,
            labels_changed: true,
        },
        WorkerEvent::CitationsUpdated {
            doc_id: 1,
            labels_changed: false,
        },
        WorkerEvent::CitationsUpdated {
            doc_id: 2,
            labels_changed: false,
        },
        WorkerEvent::FaviconReady {
            domain: "b.example".into(),
            bytes: vec![9],
        },
        WorkerEvent::FaviconReady {
            domain: "a.example".into(),
            bytes: vec![3, 4, 5],
        },
        WorkerEvent::FrameGeometryReady(Box::new(geom_t1_new.clone())),
        WorkerEvent::FrameGeometryReady(Box::new(geom_t2.clone())),
        WorkerEvent::PaneViewportSized {
            tab_id: 1,
            width: 1024.0,
            height: 800.0,
        },
        WorkerEvent::PaneViewportSized {
            tab_id: 2,
            width: 640.0,
            height: 800.0,
        },
    ];

    let coalesced = coalesce_worker_events(burst);
    assert_eq!(
        coalesced,
        vec![
            WorkerEvent::WritebackReady,
            WorkerEvent::SpellUpdated {
                doc_id: 1,
                revision: 9,
            },
            WorkerEvent::EntityIndexUpdated {
                doc_id: 1,
                revision: 7,
            },
            WorkerEvent::SearchUpdated { revision: 14 },
            WorkerEvent::CitationsUpdated {
                doc_id: 1,
                labels_changed: true,
            },
            WorkerEvent::FaviconReady {
                domain: "a.example".into(),
                bytes: vec![3, 4, 5],
            },
            WorkerEvent::FrameGeometryReady(Box::new(geom_t1_new)),
            WorkerEvent::PaneViewportSized {
                tab_id: 1,
                width: 1024.0,
                height: 800.0,
            },
            WorkerEvent::SpellUpdated {
                doc_id: 2,
                revision: 4,
            },
            WorkerEvent::EntityIndexUpdated {
                doc_id: 2,
                revision: 3,
            },
            WorkerEvent::CitationsUpdated {
                doc_id: 2,
                labels_changed: false,
            },
            WorkerEvent::FaviconReady {
                domain: "b.example".into(),
                bytes: vec![9],
            },
            WorkerEvent::FrameGeometryReady(Box::new(geom_t2)),
            WorkerEvent::PaneViewportSized {
                tab_id: 2,
                width: 640.0,
                height: 800.0,
            },
        ]
    );
    assert_coalesces_suspend_and_preserves_host_saves();
}

fn assert_coalesces_suspend_and_preserves_host_saves() {
    let coalesced = coalesce_worker_events(vec![
        WorkerEvent::PlatformLifecycleSuspended,
        WorkerEvent::PlatformHostSaveCompleted {
            doc_id: 1,
            doc_version: 2,
            outcome: HostSaveOutcome::Cancelled,
        },
        WorkerEvent::PlatformLifecycleSuspended,
        WorkerEvent::PlatformHostSaveCompleted {
            doc_id: 1,
            doc_version: 3,
            outcome: HostSaveOutcome::Failed("io".into()),
        },
        WorkerEvent::PlatformHostSaveCompleted {
            doc_id: 2,
            doc_version: 1,
            outcome: HostSaveOutcome::FallbackToSaveAs,
        },
    ]);
    assert_eq!(
        coalesced,
        vec![
            WorkerEvent::PlatformLifecycleSuspended,
            WorkerEvent::PlatformHostSaveCompleted {
                doc_id: 1,
                doc_version: 2,
                outcome: HostSaveOutcome::Cancelled,
            },
            WorkerEvent::PlatformHostSaveCompleted {
                doc_id: 1,
                doc_version: 3,
                outcome: HostSaveOutcome::Failed("io".into()),
            },
            WorkerEvent::PlatformHostSaveCompleted {
                doc_id: 2,
                doc_version: 1,
                outcome: HostSaveOutcome::FallbackToSaveAs,
            },
        ]
    );
}

#[test]
fn worker_event_stream_wakes_immediately_and_coalesces_bursts() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("tokio runtime");

    let (tx, handle) = worker_events::channel();
    let cloned_handle = handle.clone();
    let mut stream = Box::pin(worker_event_stream(&handle));

    // A second stream built from the same handle after the receiver was taken terminates cleanly.
    let mut empty_stream = Box::pin(worker_event_stream(&cloned_handle));
    rt.block_on(async {
        assert!(empty_stream.next().await.is_none());
    });

    // Enqueue a burst before polling so the stream coalesces all duplicates in one wake.
    let producer = thread::spawn(move || {
        tx.send(WorkerEvent::WritebackReady).expect("send 1");
        tx.send(WorkerEvent::WritebackReady).expect("send 2");
        tx.send(WorkerEvent::SearchUpdated { revision: 2 })
            .expect("send 3");
        tx.send(WorkerEvent::SearchUpdated { revision: 5 })
            .expect("send 4");
        tx.send(WorkerEvent::CitationsUpdated {
            doc_id: 7,
            labels_changed: false,
        })
        .expect("send 5");
        tx.send(WorkerEvent::CitationsUpdated {
            doc_id: 7,
            labels_changed: true,
        })
        .expect("send 6");
        tx.send(WorkerEvent::FaviconReady {
            domain: "rust-lang.org".into(),
            bytes: vec![42],
        })
        .expect("send 7");
        tx.send(WorkerEvent::PaneViewportSized {
            tab_id: 1,
            width: 800.0,
            height: 600.0,
        })
        .expect("send 8");
        tx.send(WorkerEvent::PaneViewportSized {
            tab_id: 1,
            width: 1200.0,
            height: 900.0,
        })
        .expect("send 9");
    });
    producer.join().expect("producer join");

    let started = Instant::now();
    let received: Vec<WorkerEvent> = rt.block_on(async {
        let mut out = Vec::new();
        while let Some(msg) = stream.next().await {
            match msg {
                Message::Worker(ev) => out.push(ev),
                other => panic!("unexpected non-worker message: {other:?}"),
            }
        }
        out
    });
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_millis(50),
        "event stream must wake immediately without polling timers, took {elapsed:?}"
    );
    assert_eq!(
        received,
        vec![
            WorkerEvent::WritebackReady,
            WorkerEvent::SearchUpdated { revision: 5 },
            WorkerEvent::CitationsUpdated {
                doc_id: 7,
                labels_changed: true,
            },
            WorkerEvent::FaviconReady {
                domain: "rust-lang.org".into(),
                bytes: vec![42],
            },
            WorkerEvent::PaneViewportSized {
                tab_id: 1,
                width: 1200.0,
                height: 900.0,
            },
        ]
    );
}

#[test]
fn all_six_worker_sources_push_events_and_update_folio_app_without_polling_timers() {
    let (mut app, _dir) = boot_test_app("# Draft\n\nOpening paragraph about typography.\n");
    assert!(
        !app.has_worker_polling_timers(),
        "FolioApp must not use worker polling timers"
    );
    app.flush_background_workers_sync();

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();

    // 1. WritebackReady via DocumentIndexHub::writeback_sender()
    let snap = shared_doc.snapshot();
    let gen1 = snap.block(1).generation;
    let entries = vec![MeasuredHeightEntry {
        block_idx: 1,
        generation: gen1,
        height_px: 123.0,
    }];
    let wb = TreeWriteback::heights(doc_id.0, &snap, None, entries);
    app.services
        .index_hub
        .writeback_sender()
        .send(wb)
        .expect("send writeback");
    assert!(
        app.drain_worker_events_sync() >= 1,
        "WritebackSender::send must push WorkerEvent::WritebackReady"
    );
    assert_eq!(
        shared_doc.read(|buf| buf.block(1).height_state),
        HeightState::Measured(123.0)
    );

    // 2. SearchUpdated via SearchWorker::set_on_published
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    let _ = app.update(Message::SearchQueryChanged("typography".into()));
    app.flush_background_workers_sync();
    assert_eq!(app.search.matches.len(), 1);

    // 3. SpellUpdated + 4. CitationsUpdated via SharedDocument::edit broadcast
    shared_doc.edit(EditOrigin::User, |buf| {
        let p = DocPos::new(1, buf.block(1).data.editable_len());
        let _ = buf.replace_range(p..p, " See [@knuth84] about xyzzytypo.", p);
    });
    app.flush_background_workers_sync();

    let spell_issues = app.services.spell_cache.doc_issues();
    assert!(
        spell_issues.iter().any(|i| i.word == "xyzzytypo"),
        "SpellWorker must publish and notify SpellUpdated"
    );
    let cite_out = app.services.citation_cache.doc_output(doc_id.0);
    assert_eq!(
        cite_out.occurrences.len(),
        1,
        "CitationWorker must publish and notify CitationsUpdated"
    );

    // 5. FaviconReady via worker_event_sender()
    assert!(!app.has_favicon_handle("example.org"));
    app.worker_event_sender()
        .send(WorkerEvent::FaviconReady {
            domain: "example.org".into(),
            bytes: vec![0x89, b'P', b'N', b'G'],
        })
        .expect("send favicon");
    assert_eq!(app.drain_worker_events_sync(), 1);
    assert!(app.has_favicon_handle("example.org"));

    // 6. FrameGeometryReady & PaneViewportSized via SharedRenderServices::notify_widget_event()
    let tab_id = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab")
        .tab_id;
    let mut geom = sample_frame_geometry(tab_id.0, 980.0);
    geom.visible_images = Arc::from([VisibleImageRect {
        block_idx: 1,
        path: "figure.png".into(),
        x: 80.0,
        y: 100.0,
        width: 320.0,
        height: 180.0,
    }]);
    geom.drawn_scroll_y = 215.5;
    geom.typewriter_target_scroll_y = Some(215.5);

    app.services
        .notify_widget_event(DocumentWidgetEvent::FrameGeometryReady(Box::new(
            geom.clone(),
        )));
    assert_eq!(
        app.drain_worker_events_sync(),
        1,
        "notify_widget_event(FrameGeometryReady) must push WorkerEvent::FrameGeometryReady"
    );
    let tab = app.tab_models.get(&tab_id).expect("owned tab model");
    assert_eq!(tab.visible_blocks.as_ref(), geom.visible_blocks.as_ref());
    assert_eq!(tab.visible_images.as_ref(), geom.visible_images.as_ref());
    assert_eq!(tab.images_layout_epoch, 1);
    assert_eq!(app.last_images_epoch(), 1);
    assert!((tab.scroll_y - 215.5).abs() < 0.001);

    app.services
        .notify_widget_event(DocumentWidgetEvent::PaneViewportSized {
            tab_id: tab_id.0,
            width: 742.0,
            height: 612.0,
        });
    assert_eq!(app.drain_worker_events_sync(), 1);
    let tab = app.tab_models.get(&tab_id).expect("owned tab model");
    assert!((tab.last_viewport_width - 742.0).abs() < 0.001);
    assert!((tab.last_viewport_height - 612.0).abs() < 0.001);
    assert_eq!(app.drain_worker_events_sync(), 0);
}

#[test]
fn apply_frame_geometry_never_rewinds_shared_caret_rect() {
    let (mut app, _dir) = boot_test_app("# Caret\n\nParagraph.\n");
    let tab_id = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab")
        .tab_id;
    let tab = app.tab_models.get_mut(&tab_id).expect("tab model");
    let newer_caret = Rect {
        x: 96.0,
        y: 240.0,
        width: 2.0,
        height: 24.0,
    };
    *tab.shared_caret_rect
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = newer_caret;

    // Applying an older FrameGeometryUpdate must NOT rewind the live shared_caret_rect.
    let stale_geom = sample_frame_geometry(tab_id.0, 900.0);
    let _ = tab.apply_frame_geometry(stale_geom);
    assert_eq!(
        tab.current_caret_rect(),
        newer_caret,
        "apply_frame_geometry must never rewind shared_caret_rect"
    );
}

#[test]
fn document_widget_draw_reaches_strict_fixed_point_without_redundant_events() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app(
        "# Fixed Point\n\nFirst paragraph with enough words to measure cleanly.\n\nSecond paragraph.\n",
    );
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();
    let _ = app.drain_worker_events_sync();
    let tab_id = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab")
        .tab_id;

    // Pass 1: initial layout + draw populates FrameGeometryReady (and measured height writebacks).
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    assert!(
        app.drain_worker_events_sync() >= 1,
        "initial draw must emit FrameGeometryReady / PaneViewportSized"
    );
    app.flush_background_workers_sync();
    assert!(
        !app.tab_models[&tab_id].visible_blocks.is_empty(),
        "applying FrameGeometryReady must populate visible_blocks on owned LiveTabModel"
    );

    // Pass 2: settle after height writebacks took effect on the document buffer.
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let _ = app.drain_worker_events_sync();
    app.flush_background_workers_sync();

    // Pass 3 (fixed point): drawing again with unchanged state emits ZERO worker events!
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    assert_eq!(
        app.drain_worker_events_sync(),
        0,
        "DocumentWidget::draw() must emit zero FrameGeometryReady events at fixed point"
    );
}

#[test]
fn regression_unequal_width_split_panes_reach_zero_event_fixed_point() {
    ensure_cpu_simulator_backend();
    let long_para = "Typography layout width determines wrapping across unequal split panes, \
        so two panes with different widths viewing one shared document measure different block \
        heights and must never overwrite each other in an infinite writeback ping-pong loop.";
    let (mut app, _dir) = boot_test_app(&format!("# Split Parity\n\n{long_para}\n\n{long_para}\n"));
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();
    let _ = app.drain_worker_events_sync();

    // Split right twice -> 3 panes sharing the same doc with unequal widths (640px, 320px, 320px).
    for _ in 0..2 {
        let pane_id = app.workspace.focused_pane.0;
        let _ = app.update(Message::Document(
            folio_ui::doc_widget::DocumentSignal::AppCommand {
                pane_id,
                command: folio_core::EditorCommand::SplitPaneRight,
            },
        ));
    }
    assert_eq!(app.workspace.pane_ids().len(), 3);
    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();

    // Two settle passes allow initial geometry and height authority measurements to commit.
    for _ in 0..2 {
        {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let _ = sim.snapshot(&iced::Theme::Light);
        }
        let _ = app.drain_worker_events_sync();
        app.flush_background_workers_sync();
        let _ = app.drain_worker_events_sync();
    }

    // Subsequent identical draw passes must emit ZERO WritebackReady or FrameGeometryReady events.
    for pass in 1..=3 {
        {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let _ = sim.snapshot(&iced::Theme::Light);
        }
        let events = app.drain_worker_events_sync();
        assert_eq!(
            events, 0,
            "unequal split panes emitted {events} worker events on idle pass {pass} (height writeback ping-pong)"
        );
    }

    // Editing inside the narrow focused pane must converge HeightConvergenceWorker at that narrow
    // pane's clamped column width so draw and worker agree on heights without oscillating.
    app.insert_text_in_active_pane(" extra words");
    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let _ = app.drain_worker_events_sync();
    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    assert_eq!(
        app.drain_worker_events_sync(),
        0,
        "editing in a narrow split pane must reach a zero-event fixed point with HeightConvergenceWorker"
    );
}

#[test]
fn writeback_burst_exceeding_drain_budget_rearms_writeback_ready_without_stranding() {
    let (mut app, _dir) = boot_test_app("# Draft\n\nParagraph.\n");
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();
    let _ = app.drain_worker_events_sync();

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();
    let snap = shared_doc.snapshot();
    let gen1 = snap.block(1).generation;
    let tx = app.services.index_hub.writeback_sender();

    // Send 25 writebacks (> WRITEBACK_DRAIN_BUDGET = 16) in one burst so all 25 notifications
    // coalesce into a single WorkerEvent::WritebackReady.
    for i in 1..=25u32 {
        let entries = vec![MeasuredHeightEntry {
            block_idx: 1,
            generation: gen1,
            height_px: 100.0 + i as f32,
        }];
        let wb = TreeWriteback::heights(doc_id.0, &snap, None, entries);
        tx.send(wb).expect("send writeback");
    }

    // First coalesced drain caps at budget (16) and must re-arm WritebackReady for the rest.
    assert_eq!(app.drain_worker_events_sync(), 1);
    assert!(app.services.index_hub.has_pending_writebacks());

    // Second drain consumes the re-armed WritebackReady and applies the final writeback (125.0).
    assert_eq!(app.drain_worker_events_sync(), 1);
    assert!(!app.services.index_hub.has_pending_writebacks());
    assert_eq!(
        shared_doc.read(|buf| buf.block(1).height_state),
        HeightState::Measured(125.0)
    );
    assert_eq!(app.drain_worker_events_sync(), 0);
}

fn make_citation(cite_key: &str, url: &str, title: &str, author: &str, year: &str) -> BookmarkCitation {
    BookmarkCitation {
        id: 0,
        cite_key: cite_key.into(),
        url: url.into(),
        title: title.into(),
        folder: String::new(),
        firefox_tags: vec![],
        authors: vec![author.into()],
        date: Some(year.into()),
        accessed_at: "2026-12-10".into(),
        entry_type: CitationKind::Book,
        container_title: None,
        publisher: Some("Addison-Wesley".into()),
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
    }
}

fn key_set(keys: &[&str]) -> HashSet<String> {
    keys.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn coalesce_worker_events_deduplicates_screenplay_page_breaks_per_doc() {
    let map_old = Arc::new(folio_typo::ScreenplayPageBreakMap {
        paper: folio_typo::PaperSize::UsLetter,
        total_body_pages: 1,
        ..Default::default()
    });
    let map_new = Arc::new(folio_typo::ScreenplayPageBreakMap {
        paper: folio_typo::PaperSize::UsLetter,
        total_body_pages: 3,
        ..Default::default()
    });
    let map_other = Arc::new(folio_typo::ScreenplayPageBreakMap {
        paper: folio_typo::PaperSize::A4,
        total_body_pages: 2,
        ..Default::default()
    });
    let coalesced = coalesce_worker_events(vec![
        WorkerEvent::ScreenplayPageBreaksUpdated {
            doc_id: 1,
            doc_version: 2,
            paper_size: folio_typo::PaperSize::UsLetter,
            map: Arc::clone(&map_old),
        },
        WorkerEvent::ScreenplayPageBreaksUpdated {
            doc_id: 2,
            doc_version: 1,
            paper_size: folio_typo::PaperSize::A4,
            map: Arc::clone(&map_other),
        },
        WorkerEvent::ScreenplayPageBreaksUpdated {
            doc_id: 1,
            doc_version: 5,
            paper_size: folio_typo::PaperSize::UsLetter,
            map: Arc::clone(&map_new),
        },
    ]);
    assert_eq!(
        coalesced,
        vec![
            WorkerEvent::ScreenplayPageBreaksUpdated {
                doc_id: 1,
                doc_version: 5,
                paper_size: folio_typo::PaperSize::UsLetter,
                map: map_new,
            },
            WorkerEvent::ScreenplayPageBreaksUpdated {
                doc_id: 2,
                doc_version: 1,
                paper_size: folio_typo::PaperSize::A4,
                map: map_other,
            },
        ]
    );
}

#[test]
fn coalesce_worker_events_handles_citation_index_replace_and_doc_usages() {
    let idx1 = Arc::new(CitationSearchIndex::build(vec![make_citation(
        "a",
        "https://example.org/a",
        "Alpha",
        "Alice",
        "2020",
    )]));
    let idx2 = Arc::new(CitationSearchIndex::build(vec![make_citation(
        "b",
        "https://example.org/b",
        "Beta",
        "Bob",
        "2021",
    )]));
    let idx3 = Arc::new(CitationSearchIndex::build(vec![make_citation(
        "c",
        "https://example.org/c",
        "Gamma",
        "Carol",
        "2022",
    )]));

    // 1. Replace supersedes earlier DocUsages and earlier Replace; DocUsages after Replace stays
    // ordered after Replace and merges consecutive DocUsages keeping latest keys per doc_tag.
    let burst = vec![
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::DocUsages(vec![(
            "doc-old".into(),
            key_set(&["stale"]),
        )])),
        WorkerEvent::WritebackReady,
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::Replace(Arc::clone(&idx1))),
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::Replace(Arc::clone(&idx2))),
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::DocUsages(vec![
            ("doc-1".into(), key_set(&["k1"])),
            ("doc-2".into(), key_set(&["k2"])),
        ])),
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::DocUsages(vec![
            ("doc-1".into(), key_set(&["k1", "k3"])),
            ("doc-3".into(), key_set(&["k4"])),
        ])),
    ];
    let coalesced = coalesce_worker_events(burst);
    assert_eq!(
        coalesced,
        vec![
            WorkerEvent::WritebackReady,
            WorkerEvent::CitationIndexUpdated(CitationIndexPatch::Replace(Arc::clone(&idx2))),
            WorkerEvent::CitationIndexUpdated(CitationIndexPatch::DocUsages(vec![
                ("doc-1".into(), key_set(&["k1", "k3"])),
                ("doc-2".into(), key_set(&["k2"])),
                ("doc-3".into(), key_set(&["k4"])),
            ])),
        ]
    );

    // 2. A later Replace supersedes both an earlier Replace and any DocUsages in between.
    let burst2 = vec![
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::Replace(Arc::clone(&idx1))),
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::DocUsages(vec![(
            "doc-1".into(),
            key_set(&["k1"]),
        )])),
        WorkerEvent::CitationIndexUpdated(CitationIndexPatch::Replace(Arc::clone(&idx3))),
    ];
    assert_eq!(
        coalesce_worker_events(burst2),
        vec![WorkerEvent::CitationIndexUpdated(
            CitationIndexPatch::Replace(Arc::clone(&idx3))
        )]
    );
}

#[test]
fn store_writer_and_citation_index_patch_update_search_index_through_worker_event() {
    let (mut app, _dir) = boot_test_app("# Draft\n\nOpening paragraph about typography.\n");
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();
    let _ = app.drain_worker_events_sync();

    // Open the right-side Library drawer so bookmarks_page_hits is active.
    let _ = app.update(Message::ToggleRightPanel);
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::AllBookmarks));
    assert_eq!(app.bookmarks_page_hits().len(), 1);
    assert_eq!(app.bookmarks_page_hits()[0].cite_key, "knuth84");
    assert_eq!(app.bookmarks_page_hits()[0].used_in_docs.len(), 0);

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();

    // Cite [@knuth84] and let CitationWorker enqueue StoreWriteOp::RecordDocUsages.
    shared_doc.edit(EditOrigin::User, |buf| {
        let p = DocPos::new(1, buf.block(1).data.editable_len());
        let _ = buf.replace_range(p..p, " See [@knuth84] and [@lamport78].", p);
    });
    // Wait for CitationWorker to finish without draining worker events yet.
    let deadline = Instant::now() + Duration::from_secs(5);
    while app.services.citation_worker.has_pending_work() && Instant::now() < deadline {
        thread::yield_now();
    }
    // Flush store_writer: this MUST enqueue WorkerEvent::CitationIndexUpdated(DocUsages) before
    // returning, and MUST NOT mutate search_index directly from the background thread.
    app.flush_store_writer_sync();
    assert!(
        app.citations_ui
            .search_index
            .load()
            .get_by_key("knuth84")
            .expect("knuth84 present")
            .used_in_docs
            .is_empty(),
        "background store_writer must not mutate search_index directly"
    );

    // Draining worker events applies CitationIndexPatch::DocUsages in FolioApp::update and
    // refreshes bookmarks_page_hits immediately.
    assert!(
        app.drain_worker_events_sync() >= 1,
        "flush_store_writer_sync must guarantee WorkerEvent::CitationIndexUpdated is queued"
    );
    assert!(
        !app.citations_ui
            .search_index
            .load()
            .get_by_key("knuth84")
            .expect("knuth84 present")
            .used_in_docs
            .is_empty(),
        "Message::Worker(CitationIndexUpdated(DocUsages)) must update search_index"
    );
    assert_eq!(
        app.bookmarks_page_hits()
            .iter()
            .find(|h| h.cite_key == "knuth84")
            .expect("knuth84 in library page")
            .used_in_docs
            .len(),
        1
    );

    // Before Replace arrives, [@lamport78] is unresolved (placeholder entry has no Lamport metadata).
    app.flush_background_workers_sync();
    let cite_out_before = app.services.citation_cache.doc_output(doc_id.0);
    assert!(
        !cite_out_before
            .formatted
            .entries
            .iter()
            .any(|e| e.cite_key == "lamport78" && e.formatted_text.contains("Lamport")),
        "lamport78 should be unresolved before Firefox sync Replace arrives"
    );

    // Send CitationIndexPatch::Replace with a newly imported bookmark for lamport78.
    let fresh = Arc::new(CitationSearchIndex::build(vec![
        make_citation(
            "knuth84",
            "https://tug.org/texbook",
            "The TeXbook",
            "Donald Knuth",
            "1984",
        ),
        make_citation(
            "lamport78",
            "https://lamport.azurewebsites.net/pubs/time-clocks.pdf",
            "Time, Clocks, and the Ordering of Events",
            "Leslie Lamport",
            "1978",
        ),
    ]));
    app.worker_event_sender()
        .send(WorkerEvent::CitationIndexUpdated(
            CitationIndexPatch::Replace(fresh),
        ))
        .expect("send Replace");
    assert_eq!(app.drain_worker_events_sync(), 1);
    assert!(
        app.citations_ui
            .search_index
            .load()
            .get_by_key("lamport78")
            .is_some(),
        "Replace patch must update search_index"
    );
    assert!(
        app.bookmarks_page_hits()
            .iter()
            .any(|h| h.cite_key == "lamport78"),
        "Replace patch must refresh open Library drawer bookmarks_page_hits immediately"
    );

    // Replace also notifies CitationWorker so unresolved [@lamport78] resolves automatically.
    app.flush_background_workers_sync();
    let cite_out_after = app.services.citation_cache.doc_output(doc_id.0);
    assert!(
        cite_out_after
            .formatted
            .entries
            .iter()
            .any(|e| e.cite_key == "lamport78" && e.formatted_text.contains("Lamport")),
        "lamport78 must resolve immediately after CitationIndexPatch::Replace"
    );
}

#[test]
fn typing_single_character_without_wrap_updates_caret_rect_without_echo_events() {
    ensure_cpu_simulator_backend();
    let (mut app, _dir) = boot_test_app("# Draft\n\nOpening paragraph about typography.\n");
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();
    let _ = app.drain_worker_events_sync();

    let tab_id = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab")
        .tab_id;

    // Settle initial geometry & heights across two frames.
    for _ in 0..2 {
        {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let _ = sim.snapshot(&iced::Theme::Light);
        }
        let _ = app.drain_worker_events_sync();
        app.flush_background_workers_sync();
    }
    let _ = app.drain_worker_events_sync();

    // Place cursor at end of block 1 ("Opening paragraph about typography.") and anchor caret rect.
    let start_len = {
        let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
        app.documents[&doc_id]
            .doc
            .read(|buf| buf.block(1).data.editable_len())
    };
    {
        let tab = app.tab_models.get_mut(&tab_id).expect("tab");
        tab.session.cursor = DocPos::new(1, start_len);
    }
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let _ = app.drain_worker_events_sync();
    let caret_before = app.tab_models[&tab_id].current_caret_rect();

    // Insert a single valid dictionary word (" see") without wrapping block 1.
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();
    shared_doc.edit(EditOrigin::User, |buf| {
        let _ = buf.insert_text(DocPos::new(1, start_len), " see");
    });
    {
        let tab = app.tab_models.get_mut(&tab_id).expect("tab");
        tab.session.cursor = DocPos::new(1, start_len + 4);
    }

    // Background workers must NOT emit redundant CitationsUpdated or SpellUpdated on a clean prose edit.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.has_pending_background_workers() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let worker_events_after_edit = app.take_queued_worker_events_sync();
    assert!(
        !worker_events_after_edit.iter().any(|ev| matches!(
            ev,
            WorkerEvent::CitationsUpdated { .. }
                | WorkerEvent::SpellUpdated { .. }
                | WorkerEvent::EntityIndexUpdated { .. }
                | WorkerEvent::ScreenplayPageBreaksUpdated { .. }
        )),
        "clean prose edit without citation/spell/entity/screenplay changes must not push redundant worker events, got {worker_events_after_edit:?}"
    );

    // Drawing the updated frame updates current_caret_rect() in place and emits ZERO FrameGeometryReady / WritebackReady echo events.
    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let caret_after = app.tab_models[&tab_id].current_caret_rect();
    assert!(
        caret_after.x > caret_before.x + 4.0,
        "draw() must update current_caret_rect() in place: before={caret_before:?}, after={caret_after:?}"
    );
    let draw_events = app.take_queued_worker_events_sync();
    assert!(
        draw_events.is_empty(),
        "steady-state typing draw() must emit zero echo events, got {draw_events:?}"
    );
}

#[test]
fn regression_conc11_closed_doc_writebacks_do_not_starve_open_doc_bibliography_or_heights() {
    use folio_core::{BibliographyEntrySpec, build_bibliography_writeback};

    let (mut app, _dir) = boot_test_app("# Draft\n\nBody citing [@knuth84].\n");
    app.flush_background_workers_sync();
    app.flush_store_writer_sync();
    let _ = app.drain_worker_events_sync();

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let shared_doc = app.documents[&doc_id].doc.clone();
    let snap = shared_doc.snapshot();
    let gen1 = snap.block(1).generation;
    let tx = app.services.index_hub.writeback_sender();

    // Flood 30 stale height writebacks for a closed/unknown doc ahead of the open doc's work.
    for _ in 0..30 {
        tx.send(TreeWriteback::heights(999_999, &snap, None, Vec::new()))
            .expect("send closed-doc height writeback");
    }
    tx.send(TreeWriteback::heights(
        doc_id.0,
        &snap,
        None,
        vec![MeasuredHeightEntry {
            block_idx: 1,
            generation: gen1,
            height_px: 123.0,
        }],
    ))
    .expect("send open-doc height writeback");
    let wb_bib = build_bibliography_writeback(
        doc_id.0,
        &snap,
        "Works Cited",
        &[BibliographyEntrySpec {
            cite_key: "knuth84".into(),
            formatted_markdown: "Knuth, Donald. 1984. The TeXbook.".into(),
        }],
    )
    .expect("bibliography writeback");
    tx.send(wb_bib).expect("send bibliography writeback");

    // One drain turn must skip closed-doc writebacks without spending budget and apply both
    // the open doc's bibliography and height writeback immediately.
    let _ = app.drain_worker_events_sync();
    assert_eq!(
        shared_doc.read(|buf| buf.block(1).height_state),
        HeightState::Measured(123.0),
        "closed-doc writebacks must not consume drain budget and starve open-doc heights"
    );
    assert_eq!(
        shared_doc.read(|buf| buf.bibliography_entry_count()),
        1,
        "DerivedBibliography must drain ahead of queued heights on the very first turn"
    );
}

#[test]
fn regression_r02_derived_layout_writeback_syncs_visible_media_and_metadata_without_scroll() {
    ensure_cpu_simulator_backend();
    let dir = TempDir::new().expect("tempdir");

    // Create a valid tiny 100x80 PNG next to the markdown file so image_cache loads it.
    let img_path = dir.path().join("figure.png");
    let img = image::RgbaImage::from_pixel(100, 80, image::Rgba([180, 180, 180, 255]));
    img.save(&img_path).expect("write figure.png");

    let md_path = dir.path().join("r02_media.md");
    std::fs::write(
        &md_path,
        "---\ntitle: Chapter One\n---\n\nIntro paragraph above image.\n\n![Figure](figure.png)\n",
    )
    .expect("write markdown");

    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: FontLibrary::load_default(),
        spell_dict: build_mini_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![md_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let _ = app.drain_worker_events_sync();

    // Render two headless frames so image probing + FrameGeometryReady populate tab.visible_images
    // and tab.visible_metadata at pre-convergence coordinates with last_drawn_scroll_y == scroll_y.
    for _ in 0..2 {
        {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1280.0, 800.0),
                app.view(),
            );
            let _ = sim.snapshot(&iced::Theme::Light);
        }
        app.flush_background_workers_sync();
        let _ = app.drain_worker_events_sync();
    }

    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let tab_id = app.workspace.active_tab_of(app.workspace.focused_pane).unwrap().tab_id;
    let shared_doc = app.documents[&doc_id].doc.clone();
    let (before_imgs, _, before_meta) = app.resolved_overlays_for_active_tab();
    assert_eq!(before_imgs.len(), 1, "image must be loaded and visible");
    assert!(before_meta.is_some(), "metadata card must be visible");
    assert!(
        !app.tab_models[&tab_id].visible_images.is_empty(),
        "pre-convergence FrameGeometryReady must have cached visible_images"
    );
    let old_img_y = before_imgs[0].y;

    // Grow block 1 (between anchor block 0 and image block 2) by +180 px via DerivedLayout writeback.
    // Anchor block 0 stays at Y=0, so tab.scroll_y changes by 0.0 px (< 0.5 px).
    let snap = shared_doc.snapshot();
    let old_b1_h = snap.block(1).height();
    let delta_h = 180.0_f32;
    let wb = TreeWriteback::heights(
        doc_id.0,
        &snap,
        None,
        vec![MeasuredHeightEntry {
            block_idx: 1,
            generation: snap.block(1).generation,
            height_px: old_b1_h + delta_h,
        }],
    );
    app.services
        .index_hub
        .writeback_sender()
        .send(wb)
        .expect("send DerivedLayout writeback");
    let _ = app.drain_worker_events_sync();

    // Immediately before any new DocumentWidget::draw runs, cached pre-convergence overlay rects
    // must be cleared and view()'s overlay resolver must reflect the +180 px post-convergence shift.
    assert!(
        app.tab_models[&tab_id].visible_images.is_empty()
            && app.tab_models[&tab_id].visible_videos.is_empty()
            && app.tab_models[&tab_id].visible_metadata.is_none(),
        "DerivedLayout writeback must clear cached visible_images, visible_videos, and visible_metadata"
    );
    let (after_imgs, _, after_meta) = app.resolved_overlays_for_active_tab();
    assert_eq!(after_imgs.len(), 1);
    assert!(after_meta.is_some());
    let shift = after_imgs[0].y - old_img_y;
    assert!(
        (shift - delta_h).abs() < 2.0,
        "DerivedLayout writeback must immediately shift visible image overlay by +{delta_h}px without waiting for next draw (old={old_img_y}, new={}, shift={shift})",
        after_imgs[0].y
    );
}

#[test]
fn scrolling_prose_updates_hit_geometry_in_place_without_frame_geometry_echo() {
    ensure_cpu_simulator_backend();
    let long_md = (0..35)
        .map(|i| format!("Paragraph {i} with steady prose for zero-echo scroll testing."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (mut app, _dir) = boot_test_app(&long_md);
    let vp = Size::new(411.0, 740.0);
    let _ = app.update(Message::WindowResized(vp));
    app.flush_background_workers_sync();

    // Converge initial boot frame to strict fixed point.
    for _ in 0..3 {
        {
            let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
            let _ = sim.snapshot(&iced::Theme::Light);
        }
        app.flush_background_workers_sync();
        let _ = app.drain_worker_events_sync();
    }
    assert!(app.take_queued_worker_events_sync().is_empty());

    // Scroll down by 90 px while block 0 stays visible (predicted by apply_scroll_delta),
    // then draw once: must emit ZERO FrameGeometryReady echo events while updating hit-test
    // geometry in place.
    let pid = app.workspace.focused_pane;
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::WheelScrolled {
        pane_id: pid.0,
        delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -90.0 },
        viewport_height: vp.height,
    }));
    let _ = app.take_queued_worker_events_sync();

    {
        let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let echo_events = app.take_queued_worker_events_sync();
    assert!(
        !echo_events
            .iter()
            .any(|ev| matches!(ev, WorkerEvent::FrameGeometryReady(_))),
        "steady prose scrolling must NOT emit FrameGeometryReady echo redraws, got {echo_events:?}"
    );

    // Scroll far enough down that block 0 leaves the viewport: that single transition DOES emit
    // FrameGeometryReady so Bubble A hides cleanly, and subsequent deep prose scrolls stay zero-echo!
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::WheelScrolled {
        pane_id: pid.0,
        delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -500.0 },
        viewport_height: vp.height,
    }));
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let offscreen_events = app.take_queued_worker_events_sync();
    assert!(
        offscreen_events
            .iter()
            .any(|ev| matches!(ev, WorkerEvent::FrameGeometryReady(_))),
        "scrolling the active anchor block out of the viewport must emit FrameGeometryReady, got {offscreen_events:?}"
    );
    for ev in offscreen_events {
        let _ = app.update(Message::Worker(ev));
    }
    let _ = app.drain_worker_events_sync();
    let _ = app.take_queued_worker_events_sync();

    // Now scroll further in deep prose while active block 0 is already offscreen -> ZERO echo!
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::WheelScrolled {
        pane_id: pid.0,
        delta: iced::mouse::ScrollDelta::Pixels { x: 0.0, y: -140.0 },
        viewport_height: vp.height,
    }));
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    let deep_echo = app.take_queued_worker_events_sync();
    assert!(
        !deep_echo
            .iter()
            .any(|ev| matches!(ev, WorkerEvent::FrameGeometryReady(_))),
        "scrolling through offscreen-caret prose must emit ZERO FrameGeometryReady echo events, got {deep_echo:?}"
    );

    // Tapping a newly scrolled-in block must hit-test against the synchronously updated geometry
    // (landing on a scrolled-in block > 8, NOT block 0).
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: 100.0,
        local_y: 220.0,
        viewport_width: vp.width,
        tap_streak: 1,
    }));
    let (cur, _) = app.active_tab_cursor_and_mark().expect("tab cursor");
    assert!(
        cur.block >= 6,
        "tap after zero-echo scroll must hit-test freshly drawn block geometry, got block {}",
        cur.block
    );
}
