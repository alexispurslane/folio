//! Tier 1 + Layer 2 Simulator tests for E3 (`fol-nbxs`):
//! unfocused `[[Entity]]` dotted-underline rendering across all 3 themes,
//! click-to-inspect via `doc_widget` unfocused-link hit-testing, and inline `[[`
//! autocomplete with 4-category creation and zero metadata mutation for bare/Character tags.

use folio_core::{
    BlockData, DocPos, DocumentBuffer, DocumentMetadata, EditOrigin, EditorSession, EntityCategory,
    EntityEntry, detect_active_entity_trigger,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    AlignmentMode, FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::app::{
    AUTOCOMPLETE_POPUP_ID, AutocompleteTrigger, FolioApp, FolioBootConfig, Message,
};
use folio_ui::doc_widget::DocumentSignal;
use folio_ui::render_list::{
    DocumentFrameParams, FocusDimmingMode, FocusFilter, FrameRenderResources, PaneSurface,
    SpellFrameParams, UiBlockCache, VisibleLinkKind, VisibleLinkRect, build_document_frame,
};
use folio_ui::theme::PaperTheme;
use iced::{Settings as IcedSettings, Size};
use iced_test::Simulator;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Once, OnceLock};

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

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::from_entries([
            ("meet", 1),
            ("captain", 1),
            ("mara", 1),
            ("harbor", 1),
            ("diner", 1),
            ("today", 1),
        ]))
    }))
}

fn boot_test_app() -> (FolioApp, tempfile::TempDir) {
    ensure_cpu_simulator_backend();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, "").expect("write draft.md");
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
    app.flush_background_workers_sync();
    (app, dir)
}

#[test]
fn detect_active_entity_trigger_matches_open_tag_and_skips_code_escapes_and_pipe() {
    let t = detect_active_entity_trigger("Meet [[Cap", 10).expect("active trigger");
    assert_eq!(t.replace_range, 5..10);
    assert_eq!(t.query, "Cap");

    // Consumes auto-closed trailing `]]`.
    let t2 = detect_active_entity_trigger("Meet [[Cap]]", 10).expect("auto-closed trigger");
    assert_eq!(t2.replace_range, 5..12);
    assert_eq!(t2.query, "Cap");

    // Skips escaped `\[[`, inline code span, pipe display editing, and closed tags.
    assert!(detect_active_entity_trigger(r"Escaped \[[Cap", 14).is_none());
    assert!(detect_active_entity_trigger("Code `[[Cap", 11).is_none());
    assert!(detect_active_entity_trigger("Pipe [[Captain|Cap", 18).is_none());
    assert!(detect_active_entity_trigger("Closed [[Captain]] ", 19).is_none());
}

#[test]
fn unfocused_entity_tag_renders_dotted_underline_subtle_tint_and_visible_entity_hit_rect_across_all_themes()
{
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Meet [[Captain Mara|Mara]] at dawn."),
        BlockData::text("Captain Mara walks alone."),
    ]);
    let typo = TypographyConfig {
        alignment: AlignmentMode::RaggedRight,
        ..TypographyConfig::default()
    };

    for theme in PaperTheme::all() {
        let palette = theme.palette();
        let (entity_ink, entity_underline) = palette.entity_tag_colors(false);
        assert_ne!(
            entity_ink, palette.ink,
            "entity tint must differ from body ink on {theme:?}"
        );
        assert_ne!(
            entity_ink, palette.accent,
            "entity tint must be subtler than link accent on {theme:?}"
        );

        let mut layout = ParagraphLayoutEngine::new(shared_fonts());
        let mut atlas = GlyphAtlas::new(512, 512);
        let cache = UiBlockCache::new();
        let mut session = EditorSession::default();
        session.cursor = DocPos::new(1, 0);
        let params = DocumentFrameParams {
            viewport_width: 800.0,
            viewport_height: 600.0,
            scroll_y: 0.0,
            scale_factor: 1.0,
            theme,
            surface: PaneSurface::Paper,
            typo: typo.clone(),
            raster_mode: RasterMode::Grayscale,
            focus_dimming: FocusDimmingMode::Off,
            focus_filter: FocusFilter::None,
            typewriter_scroll: false,
            show_page_breaks: false,
            ime_preedit: None,
            show_caret: false,
            drop_indicator_y: None,
            dragging_block: None,
            selected_blocks: BTreeSet::new(),
            image_dimensions: HashMap::new(),
            labels_epoch: 0,
            spell: SpellFrameParams::default(),
            search_highlights: None,
            metadata_card_height_px: 0.0,
        };
        let res = FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        };
        let frame = build_document_frame(&mut doc, &session, res, &params, |_| None);

        let entity_rects: Vec<_> = frame
            .link_rects
            .iter()
            .filter(|r| r.kind == VisibleLinkKind::Entity)
            .collect();
        assert_eq!(entity_rects.len(), 1, "expected 1 entity hit rect on {theme:?}");
        assert_eq!(entity_rects[0].block_idx, 0);
        assert_eq!(entity_rects[0].target, "Captain Mara");

        let dot_quads = frame
            .quads
            .iter()
            .filter(|q| q.kind == 0 && q.fg_color == entity_underline)
            .count();
        assert!(
            dot_quads >= 3,
            "expected dotted underline segments (>= 3) on {theme:?}, got {dot_quads}"
        );

        let tinted_glyphs = frame
            .quads
            .iter()
            .filter(|q| (q.kind == 1 || q.kind == 2) && q.fg_color == entity_ink)
            .count();
        assert!(
            tinted_glyphs >= 4,
            "expected tinted glyphs for 'Mara' on {theme:?}"
        );
    }
}

#[test]
fn clicking_unfocused_entity_tag_opens_right_inspector_and_selects_entity() {
    let (mut app, _dir) = boot_test_app();
    let pane_id = app.inspect_ui_state().focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_text(DocPos::ZERO, "Meet [[Captain Mara]] today.");
    });
    app.flush_background_workers_sync();

    app.set_visible_links_for_tests(vec![VisibleLinkRect {
        block_idx: 0,
        raw_range: 5..21,
        target: "Captain Mara".into(),
        kind: VisibleLinkKind::Entity,
        x: 120.0,
        y: 40.0,
        width: 90.0,
        height: 22.0,
    }]);

    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane_id.0,
        local_x: 150.0,
        local_y: 50.0,
        viewport_width: 800.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pane_id.0,
    }));

    assert!(
        app.settings.panels.right_panel_open,
        "clicking an unfocused [[Entity]] must open the right inspector"
    );
    assert_eq!(
        app.selected_inspector_entity(),
        Some("Captain Mara"),
        "clicking [[Captain Mara]] must select Captain Mara in the inspector"
    );
}

#[test]
fn inline_entity_autocomplete_offers_four_category_creation_and_respects_ef3_and_atomic_undo() {
    let (mut app, _dir) = boot_test_app();
    let pane_id = app.inspect_ui_state().focused_pane;
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let doc_handle = app.documents[&doc_id].doc.clone();

    let _ = app.update(Message::Document(DocumentSignal::Focused {
        pane_id: pane_id.0,
    }));

    doc_handle.edit(EditOrigin::User, |doc| {
        let _ = doc.insert_text(DocPos::ZERO, "Meet at [[Harbor Diner");
    });
    app.flush_background_workers_sync();
    let trigger = AutocompleteTrigger::Entity {
        block_idx: 0,
        raw_range: 8..22,
        query: "Harbor Diner".into(),
    };
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(trigger),
        caret_rect: folio_typo::Rect {
            x: 160.0,
            y: 40.0,
            width: 2.0,
            height: 20.0,
        },
    }));

    {
        let mut sim = Simulator::with_size(
            IcedSettings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(AUTOCOMPLETE_POPUP_ID)).is_ok());
        assert!(sim.find("Create as Character").is_ok());
        assert!(sim.find("Create as Location").is_ok());
        assert!(sim.find("Create as Concept").is_ok());
        assert!(sim.find("Create as Term").is_ok());
    }

    // Accept "Create as Location" (row 1): inserts [[Harbor Diner]] + auto-inserts collapsed
    // DocumentMetadata card at block 0 in ONE atomic undoable edit.
    let _ = app.update(Message::AcceptAutocompleteIndex(1));
    app.flush_background_workers_sync();

    doc_handle.read(|doc| {
        assert!(doc.has_metadata_block());
        assert_eq!(doc.metadata_block_index(), Some(0));
        assert_eq!(
            doc.document_metadata(),
            Some(&DocumentMetadata {
                entities: vec![EntityEntry {
                    canonical_name: "Harbor Diner".into(),
                    category: EntityCategory::Location,
                    aliases: Vec::new(),
                    case_sensitive: false,
                }],
                ..DocumentMetadata::default()
            })
        );
        assert_eq!(doc.block_text(1), "Meet at [[Harbor Diner]]");
    });

    // Single Undo reverts BOTH [[Harbor Diner]] AND removes auto-inserted metadata block!
    doc_handle.edit(EditOrigin::User, |doc| {
        let _ = doc.undo();
    });
    doc_handle.read(|doc| {
        assert!(
            !doc.has_metadata_block(),
            "single undo must remove auto-inserted metadata"
        );
        assert_eq!(doc.block_text(0), "Meet at [[Harbor Diner");
    });

    // EF3: Accept "Create as Character" (row 0, default): inserts [[Harbor Diner]]
    // WITHOUT creating DocumentMetadata!
    let trigger2 = AutocompleteTrigger::Entity {
        block_idx: 0,
        raw_range: 8..22,
        query: "Harbor Diner".into(),
    };
    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id: pane_id.0,
        trigger: Some(trigger2),
        caret_rect: folio_typo::Rect {
            x: 160.0,
            y: 40.0,
            width: 2.0,
            height: 20.0,
        },
    }));
    let _ = app.update(Message::AcceptAutocompleteIndex(0));
    app.flush_background_workers_sync();

    doc_handle.read(|doc| {
        assert!(
            !doc.has_metadata_block(),
            "EF3: choosing default Character must NOT create or mutate DocumentMetadata"
        );
        assert_eq!(doc.block_text(0), "Meet at [[Harbor Diner]]");
    });
}
