use folio_core::{BlockData, DocPos, InlineFormatKind};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::app::{
    FolioBootConfig, Message, SELECTION_LINK_INPUT_ID, SELECTION_TOOLBAR_ID, SelectionFormatAction,
};
use folio_ui::{
    DocumentFrameParams, FocusDimmingMode, FolioApp, FrameRenderResources, PaneSurface,
    PaperTheme, UiBlockCache, build_document_frame,
};
use iced::Size;
use iced_test::{Simulator, selector};
use std::sync::{Arc, OnceLock};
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

fn boot_app_with_text(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, md).expect("write fixture");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (dir, app)
}

#[test]
fn selection_toolbar_appears_on_highlight_formats_text_and_expands_link_url_input() {
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");

    // 1. With no selection, the floating selection formatting toolbar stays hidden.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_err());
    }

    // 2. Highlight "luminous" (bytes 6..14) -> toolbar appears with B / I / U / S / Link.
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
        assert!(sim.find("B").is_ok());
        assert!(sim.find("I").is_ok());
        assert!(sim.find("U").is_ok());
        assert!(sim.find("S").is_ok());
        assert!(sim.find("Link").is_ok());
        assert!(sim.find(selector::id(SELECTION_LINK_INPUT_ID)).is_err());
    }

    // 3. Apply Bold, Italic, Underline, and Strikethrough while keeping "luminous" selected.
    for kind in [
        InlineFormatKind::Bold,
        InlineFormatKind::Italic,
        InlineFormatKind::Underline,
        InlineFormatKind::Strikethrough,
    ] {
        let _ = app.update(Message::SelectionFormat(SelectionFormatAction::Toggle(kind)));
    }
    let text_after_styles = app.inspect_ui_state().active_doc_blocks[0].1.clone();
    assert!(text_after_styles.contains("**"));
    assert!(text_after_styles.contains("<u>"));
    assert!(text_after_styles.contains("~~"));
    assert!(text_after_styles.contains("luminous"));

    // Toggle all four back off cleanly.
    for kind in [
        InlineFormatKind::Strikethrough,
        InlineFormatKind::Underline,
        InlineFormatKind::Italic,
        InlineFormatKind::Bold,
    ] {
        let _ = app.update(Message::SelectionFormat(SelectionFormatAction::Toggle(kind)));
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello luminous world."
    );
}

#[test]
fn selection_toolbar_link_button_expands_url_input_applies_unlinks_and_dismisses_on_escape() {
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

    // 4. Clicking Link expands the toolbar inline to reveal the auto-focused URL input.
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::OpenLinkEditor));
    assert!(!app.is_editor_focused());
    assert!(app.shortcut_context().has_dismissable_overlay);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_LINK_INPUT_ID)).is_ok());
        assert!(sim.find("Apply").is_ok());
    }

    // 5. Enter URL and submit -> wraps selection into `[luminous](https://folio.dev)` and returns focus.
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::LinkUrlChanged("https://folio.dev".into()),
    ));
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::ApplyLink));
    assert!(app.is_editor_focused());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello [luminous](https://folio.dev) world."
    );

    // 6. Toolbar now shows "Edit link"; expanding it shows "Unlink" and removes the link cleanly.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Edit link").is_ok());
    }
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::OpenLinkEditor));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Unlink").is_ok());
    }
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::RemoveLink));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello luminous world."
    );

    // 7. Opening link editor then pressing Escape (DismissOverlay) closes only the link input.
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::OpenLinkEditor));
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.shortcut_context().has_dismissable_overlay);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_LINK_INPUT_ID)).is_err());
    }
}

#[test]
fn underline_emits_underline_rule_and_frame_records_selection_viewport_rect() {
    use folio_core::{DocumentBuffer, EditorSession};

    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(512, 512);
    let cache = UiBlockCache::default();

    let mut doc = DocumentBuffer::from_blocks(vec![BlockData::text(
        "Plain and <u>underlined</u> words.",
    )]);
    let mut session = EditorSession::new();
    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(0, 5); // "Plain"

    let params = DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height: 600.0,
        scroll_y: 0.0,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        show_caret: false,
        typewriter_scroll: false,
        selected_blocks: Default::default(),
        dragging_block: None,
        drop_indicator_y: None,
        ime_preedit: None,
        image_dimensions: Default::default(),
        labels_epoch: 0,
        spell: Default::default(),
        search_highlights: None,
    };

    let frame = build_document_frame(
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

    let sel_rect = frame
        .selection_viewport_rect
        .expect("active selection must record its viewport bounding rect");
    assert!(sel_rect.width > 15.0 && sel_rect.height > 12.0);

    let ink = PaperTheme::PaperLight.palette().ink;
    let underline_quads = frame
        .quads
        .iter()
        .filter(|q| q.kind == 0 && q.fg_color == ink && (q.pos_size[3] - 1.0).abs() < 0.05)
        .count();
    assert!(
        underline_quads >= 5,
        "underlined word must emit crisp 1 px ink underline rects per glyph (got {underline_quads})"
    );
}

#[test]
fn selection_toolbar_link_input_submits_on_enter_without_leaking_to_editor() {
    use iced::keyboard::{self, Key, Modifiers, key::Named};

    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::OpenLinkEditor,
    ));
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::LinkUrlChanged("https://example.org".into()),
    ));

    // Pressing Enter while the link URL input is open (even with raw Enter / "\r" text
    // as emitted by Wayland virtual keyboards) must submit ApplyLink and close the editor.
    let mut enter_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        sim.simulate([iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Enter),
            modified_key: Key::Named(Named::Enter),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: Some("\r".into()),
            repeat: false,
        })]);
        enter_msgs.extend(sim.into_messages());
    }
    assert!(
        enter_msgs.iter().any(|m| matches!(
            m,
            Message::SelectionFormat(SelectionFormatAction::ApplyLink)
        )),
        "Enter while link editor is open must submit ApplyLink, got {enter_msgs:?}"
    );
    for m in enter_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello [luminous](https://example.org) world."
    );
}
