use folio_core::{DocPos, DocumentBuffer, EditorCommand, EditorSession};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::app::{BlockExportAction, BlockExportKind, FolioBootConfig, Message};
use folio_ui::{
    DocumentFrameParams, DocumentSignal, DropZone, FocusDimmingMode, FolioApp,
    FrameRenderResources, PaletteMessage, PaneSurface, PaperTheme, UiBlockCache, VisibleLinkRect,
    build_document_frame,
};
use iced::{Event, Point, Size, mouse};
use iced_test::{Simulator, selector};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn boot_with_file(
    dir: &TempDir,
    path: PathBuf,
    opened_external: Arc<Mutex<Vec<String>>>,
) -> FolioApp {
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_external_opener(Arc::new(move |target: &str| {
        if let Ok(mut list) = opened_external.lock() {
            list.push(target.to_owned());
        }
    }));
    app
}

#[test]
fn unfocused_markdown_and_autolinks_emit_visible_link_rects_and_omit_focused_link() {
    let mut doc = DocumentBuffer::from_markdown(
        "# Heading\n\nVisit [Guide](./guide.md), <https://folio.dev>, and file:///tmp/a.md here.\n",
    );
    let mut session = EditorSession::new();
    session.cursor = DocPos::new(0, 0);

    let mut layout = ParagraphLayoutEngine::new(shared_fonts());
    let mut atlas = GlyphAtlas::new(1024, 1024);
    let cache = UiBlockCache::new();
    let params = DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height: 700.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        focus_filter: folio_ui::FocusFilter::None,
        typewriter_scroll: false,
        show_page_breaks: false,
        ime_preedit: None,
        show_caret: true,
        drop_indicator: None,
        dragging_block: None,
        selected_blocks: BTreeSet::new(),
        image_dimensions: HashMap::new(),
        labels_epoch: 0,
        spell: folio_ui::SpellFrameParams::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    // Cold pass + warm cached pass must emit identical visible link rects for all 3 links.
    let cold = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let warm = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    assert_eq!(cold.link_rects, warm.link_rects);
    let targets: Vec<&str> = cold.link_rects.iter().map(|r| r.target.as_str()).collect();
    assert_eq!(
        targets,
        vec!["./guide.md", "https://folio.dev", "file:///tmp/a.md"]
    );
    for rect in &cold.link_rects {
        assert!(rect.width > 12.0 && rect.height >= 16.0);
    }

    // Moving cursor inside the first link omits it from `link_rects` while keeping the other two clickable.
    session.cursor = DocPos::new(1, "Visit [Gu".len());
    let focused = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &params,
        |_| None,
    );
    let focused_targets: Vec<&str> = focused
        .link_rects
        .iter()
        .map(|r| r.target.as_str())
        .collect();
    assert_eq!(
        focused_targets,
        vec!["https://folio.dev", "file:///tmp/a.md"]
    );
}

#[test]
fn clicking_unfocused_links_routes_urls_to_browser_and_local_files_to_deduplicated_tabs() {
    let dir = TempDir::new().expect("tempdir");
    let index_path = dir.path().join("index.md");
    let ch2_path = dir.path().join("ch2.md");
    let abs_path = dir.path().join("abs.md");
    let pdf_path = dir.path().join("paper.pdf");
    let subdir = dir.path().join("notes_dir");
    fs::create_dir_all(&subdir).expect("mkdir");
    fs::write(&ch2_path, "# Chapter Two\n\nOpened in Folio.\n").expect("write ch2");
    fs::write(&abs_path, "# Absolute Doc\n\nOpened via file URI.\n").expect("write abs");
    fs::write(&pdf_path, b"%PDF-1.7\n\x00binary").expect("write pdf");
    let file_uri = format!("file://{}", abs_path.display());
    fs::write(
        &index_path,
        format!(
            "# Index\n\nVisit [Docs](https://folio.dev/docs), [Ch2](./ch2.md), [Abs]({file_uri}), [PDF](./paper.pdf), [Dir](./notes_dir), and [Missing](./missing.md).\n"
        ),
    )
    .expect("write index");

    let opened_external = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut app = boot_with_file(&dir, index_path.clone(), Arc::clone(&opened_external));
    let pane_id = app.inspect_ui_state().focused_pane;

    // 1. External URL opens in system browser without adding a tab.
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "https://folio.dev/docs".into(),
    }));
    assert_eq!(
        opened_external.lock().unwrap().as_slice(),
        &["https://folio.dev/docs"]
    );
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 1);

    // 2. Relative Markdown file opens as a new tab in the focused pane.
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./ch2.md".into(),
    }));
    let snap = app.inspect_ui_state();
    assert_eq!(snap.panes[0].tabs.len(), 2);
    assert_eq!(snap.active_doc_title.as_deref(), Some("ch2.md"));

    // 3. Switch back to index.md and click ./ch2.md again -> focuses existing tab (no duplicate).
    let _ = app.update(Message::SelectTab(pane_id, 0));
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("index.md")
    );
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./ch2.md".into(),
    }));
    let snap2 = app.inspect_ui_state();
    assert_eq!(snap2.panes[0].tabs.len(), 2);
    assert_eq!(snap2.active_doc_title.as_deref(), Some("ch2.md"));

    // 4. Switch back to index.md and open file:///... URI as a new Folio tab.
    let _ = app.update(Message::SelectTab(pane_id, 0));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: file_uri,
    }));
    let snap3 = app.inspect_ui_state();
    assert_eq!(snap3.panes[0].tabs.len(), 3);
    assert_eq!(snap3.active_doc_title.as_deref(), Some("abs.md"));

    // 5. Clicking the raw absolute path reuses the already-open abs.md tab.
    let _ = app.update(Message::SelectTab(pane_id, 0));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: abs_path.to_string_lossy().into_owned(),
    }));
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 3);
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("abs.md")
    );

    // 6. Binary PDF and directory hand off to system external opener instead of creating Folio tabs.
    let _ = app.update(Message::SelectTab(pane_id, 0));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./paper.pdf".into(),
    }));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./notes_dir".into(),
    }));
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 3);
    {
        let ext = opened_external.lock().unwrap();
        assert_eq!(ext.len(), 3);
        assert_eq!(ext[1], pdf_path.to_string_lossy());
        assert_eq!(ext[2], subdir.to_string_lossy());
    }

    // 7. Missing file clears hovered link preview and shows an informative status toast immediately.
    let _ = app.update(Message::Document(DocumentSignal::LinkHoverChanged {
        pane_id: pane_id.0,
        target: Some("./missing.md".into()),
    }));
    assert_eq!(app.hovered_link(), Some((pane_id, "./missing.md")));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./missing.md".into(),
    }));
    assert_eq!(app.hovered_link(), None);
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 3);
    assert!(
        app.inspect_ui_state()
            .status_toast
            .contains("File not found"),
        "expected missing file toast, got {:?}",
        app.inspect_ui_state().status_toast
    );

    // 8. Relative link inside an unsaved tab prompts user to save first.
    let _ = app.update(Message::NewTabInPane(pane_id));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./ch2.md".into(),
    }));
    assert!(
        app.inspect_ui_state()
            .status_toast
            .contains("Save this document first"),
        "expected unsaved relative-link toast, got {:?}",
        app.inspect_ui_state().status_toast
    );
}

#[test]
fn extensionless_content_sniffing_and_cross_pane_tab_deduplication() {
    let dir = TempDir::new().expect("tempdir");
    let index_path = dir.path().join("index.md");
    let ch2_path = dir.path().join("ch2.md");
    let readme_path = dir.path().join("README");
    let blob_path = dir.path().join("blob");
    fs::write(&index_path, "# Index\n\nSee [Ch2](./ch2.md).\n").expect("write index");
    fs::write(&ch2_path, "# Chapter Two\n").expect("write ch2");
    fs::write(&readme_path, "# Plain Notes\n\nNo file extension.\n").expect("write README");
    fs::write(&blob_path, b"\x7fELF\x00\x01\x02binary").expect("write blob");

    let opened_external = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut app = boot_with_file(&dir, index_path, Arc::clone(&opened_external));
    let pane_id = app.inspect_ui_state().focused_pane;

    // 1. Extensionless UTF-8 text opens inside Folio.
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./README".into(),
    }));
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 2);
    assert_eq!(
        app.inspect_ui_state().active_doc_title.as_deref(),
        Some("README")
    );

    // 2. Extensionless binary with NUL bytes hands off to the external opener.
    let _ = app.update(Message::SelectTab(pane_id, 0));
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./blob".into(),
    }));
    assert_eq!(app.inspect_ui_state().panes[0].tabs.len(), 2);
    assert_eq!(
        opened_external.lock().unwrap().as_slice(),
        &[blob_path.to_string_lossy().into_owned()]
    );

    // 3. Cross-pane tab deduplication: if ch2.md is open in pane B, activating ./ch2.md
    //    from pane A focuses pane B instead of opening a duplicate tab in pane A.
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./ch2.md".into(),
    }));
    let _ = app.update(Message::TabDragStart(pane_id, 2, "ch2.md".into()));
    let _ = app.update(Message::TabDropOn(pane_id, DropZone::Right));
    let pane_b = app.inspect_ui_state().focused_pane;
    assert_ne!(pane_b, pane_id);

    let _ = app.update(Message::SelectTab(pane_id, 0));
    assert_eq!(app.inspect_ui_state().focused_pane, pane_id);
    let pane_a_tabs_before = app
        .inspect_ui_state()
        .panes
        .iter()
        .find(|p| p.pane_id == pane_id)
        .unwrap()
        .tabs
        .len();
    let _ = app.update(Message::Document(DocumentSignal::LinkActivated {
        pane_id: pane_id.0,
        target: "./ch2.md".into(),
    }));
    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.focused_pane, pane_b,
        "activating a link already open in pane B must focus pane B"
    );
    assert_eq!(
        snap.panes
            .iter()
            .find(|p| p.pane_id == pane_id)
            .unwrap()
            .tabs
            .len(),
        pane_a_tabs_before,
        "cross-pane deduplication must not open a duplicate tab in pane A"
    );
}

#[test]
fn simulator_hover_click_and_drag_on_visible_link_rect_distinguish_navigation_from_selection() {
    let dir = TempDir::new().expect("tempdir");
    let index_path = dir.path().join("index.md");
    fs::write(
        &index_path,
        "# Index\n\nVisit [Docs](https://folio.dev/docs) or [Empty](   ) today.\n",
    )
    .expect("write index");
    let opened_external = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut app = boot_with_file(&dir, index_path, Arc::clone(&opened_external));
    let _ = app.update(Message::SetHideStatusBarInFocus(false));
    let pane_id = app.inspect_ui_state().focused_pane;

    // Seed a concrete visible link rect in the active tab as `DocumentWidget::draw` produces.
    let link_rect = VisibleLinkRect {
        block_idx: 1,
        raw_range: 6..36,
        target: "https://folio.dev/docs".into(),
        kind: folio_ui::VisibleLinkKind::Link,
        x: 240.0,
        y: 120.0,
        width: 80.0,
        height: 24.0,
    };
    app.set_visible_links_for_tests(vec![link_rect]);

    // Locate the canvas origin in window coordinates so simulator mouse points hit the link rect.
    let canvas_bounds = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.find(selector::id(format!("workspace-pane-canvas-{}", pane_id.0)))
            .expect("canvas")
            .visible_bounds()
            .expect("canvas bounds")
    };
    let link_center = Point::new(canvas_bounds.x + 280.0, canvas_bounds.y + 132.0);

    // 1. Hovering the link emits LinkHoverChanged and renders target preview in status HUD.
    let mut hover_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.point_at(link_center);
        sim.simulate([Event::Mouse(mouse::Event::CursorMoved {
            position: link_center,
        })]);
        hover_msgs.extend(sim.into_messages());
    }
    assert!(
        hover_msgs.iter().any(|m| matches!(
            m,
            Message::Document(DocumentSignal::LinkHoverChanged {
                target: Some(t),
                ..
            }) if t == "https://folio.dev/docs"
        )),
        "hovering link rect must emit LinkHoverChanged, got {hover_msgs:?}"
    );
    for m in hover_msgs {
        let _ = app.update(m);
    }
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("https://folio.dev/docs").is_ok());
    }

    // 2. Plain single click (press + release without drag) routes LeftPressed + LeftReleased and activates the link.
    let mut click_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.point_at(link_center);
        sim.simulate([
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        click_msgs.extend(sim.into_messages());
    }
    assert!(
        click_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::LeftPressed { .. })))
            && click_msgs
                .iter()
                .any(|m| matches!(m, Message::Document(DocumentSignal::LeftReleased { .. }))),
        "plain click on unfocused link must emit LeftPressed + LeftReleased, got {click_msgs:?}"
    );
    for m in click_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        opened_external.lock().unwrap().as_slice(),
        &["https://folio.dev/docs"]
    );

    // 3. Click-and-drag across the link (> 4 px) must select text and NOT activate the link.
    let drag_end = Point::new(link_center.x + 48.0, link_center.y);
    let mut drag_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.point_at(link_center);
        sim.simulate([Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))]);
        sim.point_at(drag_end);
        sim.simulate([
            Event::Mouse(mouse::Event::CursorMoved { position: drag_end }),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        drag_msgs.extend(sim.into_messages());
    }
    for m in drag_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        opened_external.lock().unwrap().as_slice(),
        &["https://folio.dev/docs"],
        "dragging across a link must cancel link activation and select instead"
    );
}

#[test]
fn context_menu_offers_open_link_only_for_non_empty_targets() {
    let dir = TempDir::new().expect("tempdir");
    let index_path = dir.path().join("index.md");
    fs::write(
        &index_path,
        "# Index\n\nVisit [Docs](https://folio.dev/docs) or [Empty](   ) today.\n",
    )
    .expect("write index");
    let opened_external = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut app = boot_with_file(&dir, index_path, Arc::clone(&opened_external));
    let pane_id = app.inspect_ui_state().focused_pane;

    // 1. Right-clicking inside a link offers "Open link" and activates it on click.
    let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
        pane_id: pane_id.0,
        window_x: 280.0,
        window_y: 180.0,
        has_selection: false,
        click_pos: DocPos::new(1, 10),
    }));
    let mut ctx_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Open link").is_ok());
        let _ = sim.click("Open link");
        ctx_msgs.extend(sim.into_messages());
    }
    for m in ctx_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        opened_external.lock().unwrap().as_slice(),
        &["https://folio.dev/docs"]
    );

    // 2. Right-clicking a blank-target Markdown link `[Empty](   )` omits "Open link".
    let _ = app.update(Message::Document(DocumentSignal::ContextMenuRequested {
        pane_id: pane_id.0,
        window_x: 280.0,
        window_y: 180.0,
        has_selection: false,
        click_pos: DocPos::new(1, 44),
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(
            sim.find("Open link").is_err(),
            "blank-target link must not show Open link in context menu"
        );
    }
}

#[test]
fn link_hover_preview_is_suppressed_while_any_overlay_or_popup_is_open() {
    use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};

    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("hover.md");
    fs::write(&doc_path, "# Hover\n\nVisit [Docs](https://folio.dev/docs).\n").expect("write");
    let db_path = dir.path().join("citations.sqlite");
    {
        let mut store = CitationStore::open(&db_path).expect("open citation store");
        store
            .upsert_manual_citation(&BookmarkCitation {
                id: 1,
                cite_key: "kant1781".into(),
                title: "Critique of Pure Reason".into(),
                url: "https://example.org/kant".into(),
                folder: "Philosophy".into(),
                firefox_tags: Vec::new(),
                authors: vec!["Immanuel Kant".into()],
                date: Some("1781".into()),
                publisher: None,
                doi: None,
                entry_type: CitationKind::Book,
                container_title: None,
                volume: None,
                issue: None,
                pages: None,
                accessed_at: "2026-12-01".into(),
                enriched: true,
                is_bookmark: true,
                visit_count: 1,
                last_visit_secs: 1_700_000_000,
                frecency: 100,
                source: SourceKind::Bookmark,
                used_in_docs: Vec::new(),
            })
            .expect("seed citation");
    }
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let pane = app.inspect_ui_state().focused_pane;

    type OverlayCase = (&'static str, Box<dyn Fn(&mut FolioApp)>);
    let cases: Vec<OverlayCase> = vec![
        ("settings", Box::new(|a| {
            let _ = a.update(Message::ToggleSettings);
        })),
        ("file_menu", Box::new(|a| {
            let _ = a.update(Message::ToggleFileMenu);
        })),
        ("editing_citation", Box::new(|a| {
            let _ = a.update(Message::OpenCitationEditor("kant1781".into()));
        })),
        ("kill_ring_picker", Box::new(move |a| {
            let _ = a.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: pane.0,
                command: EditorCommand::BrowseKillRing,
            }));
        })),
        ("command_palette", Box::new(|a| {
            let _ = a.update(Message::Palette(PaletteMessage::Open));
        })),
        ("block_drag", Box::new(move |a| {
            let _ = a.update(Message::BlockGripperPress(pane, 0, 20.0, 20.0));
        })),
        ("insert_picker", Box::new(move |a| {
            let _ = a.update(Message::OpenInsertPicker(pane, 0, 20.0, 20.0));
        })),
        ("block_menu", Box::new(move |a| {
            let _ = a.update(Message::BlockGripperPress(pane, 0, 20.0, 20.0));
            let _ = a.update(Message::BlockDragRelease);
        })),
        ("block_export_menu", Box::new(move |a| {
            let _ = a.update(Message::BlockExport(BlockExportAction::Open {
                pane_id: pane,
                block_idx: 0,
                kind: BlockExportKind::Table,
                right_x: 400.0,
                top_y: 80.0,
            }));
        })),
        ("context_menu", Box::new(move |a| {
            let _ = a.update(Message::Document(DocumentSignal::ContextMenuRequested {
                pane_id: pane.0,
                window_x: 120.0,
                window_y: 120.0,
                has_selection: false,
                click_pos: DocPos::new(1, 10),
            }));
        })),
    ];

    for (name, open_overlay) in cases {
        let _ = app.update(Message::DismissOverlay);
        let _ = app.update(Message::Document(DocumentSignal::LinkHoverChanged {
            pane_id: pane.0,
            target: Some("https://folio.dev/clear".into()),
        }));
        assert_eq!(
            app.hovered_link(),
            Some((pane, "https://folio.dev/clear")),
            "baseline hover before {name} must succeed"
        );

        open_overlay(&mut app);
        let _ = app.update(Message::Document(DocumentSignal::LinkHoverChanged {
            pane_id: pane.0,
            target: Some("https://folio.dev/blocked".into()),
        }));
        assert_eq!(
            app.hovered_link(),
            None,
            "link hover preview must stay suppressed while {name} is open"
        );
        if name == "block_drag" {
            let _ = app.update(Message::BlockDragRelease);
        }
    }
}
