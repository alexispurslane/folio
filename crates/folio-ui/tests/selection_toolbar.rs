use folio_core::{BlockData, DocPos, InlineFormatKind};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{
    FontLibrary, GlyphAtlas, ParagraphLayoutEngine, RasterMode, TypographyConfig,
};
use folio_ui::app::{
    FolioBootConfig, MULTI_BLOCK_SELECTION_PILL_ID, Message,
    SELECTION_BOLD_BUTTON_ID, SELECTION_COPY_BUTTON_ID, SELECTION_CUT_BUTTON_ID,
    SELECTION_ITALIC_BUTTON_ID, SELECTION_LINK_BUTTON_ID, SELECTION_LINK_INPUT_ID,
    SELECTION_PASTE_BUTTON_ID, SELECTION_STRIKE_BUTTON_ID, SELECTION_TOOLBAR_ID,
    SELECTION_UNDERLINE_BUTTON_ID, SelectionFormatAction,
};
use folio_ui::kit::BLOCK_BUBBLE_PASTE_BELOW_ID;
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
        let toolbar_bounds = sim
            .find(selector::id(SELECTION_TOOLBAR_ID))
            .expect("selection toolbar")
            .bounds();
        assert!(sim.find("B").is_ok());
        assert!(sim.find(selector::id(SELECTION_ITALIC_BUTTON_ID)).is_ok());
        assert!(sim.find("U").is_ok());
        assert!(sim.find("S").is_ok());
        let link_btn_bounds = sim
            .find(selector::id(SELECTION_LINK_BUTTON_ID))
            .expect("link icon button")
            .bounds();
        assert!(sim.find("Link").is_err());
        assert!(
            (toolbar_bounds.x + toolbar_bounds.width) - (link_btn_bounds.x + link_btn_bounds.width)
                <= 10.0,
            "selection toolbar must hug its icon buttons tightly with no trailing empty space (toolbar={toolbar_bounds:?}, link_btn={link_btn_bounds:?})"
        );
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
    assert!(app.shortcut_context().has_dismissable_overlay());
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let toolbar = sim
            .find(selector::id(SELECTION_TOOLBAR_ID))
            .expect("expanded selection toolbar")
            .bounds();
        let link_btn = sim
            .find(selector::id(SELECTION_LINK_BUTTON_ID))
            .expect("link icon button")
            .bounds();
        let url_input = sim
            .find(selector::id(SELECTION_LINK_INPUT_ID))
            .expect("inline url input")
            .bounds();
        let apply_btn = sim.find("Apply").expect("Apply button").bounds();
        assert!(
            toolbar.width <= 380.0,
            "expanded link editor bubble must stay capped to compact popover width on desktop (toolbar={toolbar:?})"
        );
        assert!(
            url_input.x >= link_btn.x + link_btn.width,
            "URL input must appear to the right of the link icon button (link_btn={link_btn:?}, url_input={url_input:?})"
        );
        assert!(
            (url_input.center_y() - link_btn.center_y()).abs() <= 4.0
                && (apply_btn.center_y() - link_btn.center_y()).abs() <= 4.0,
            "URL input and Apply button must sit inline on the same row as the link icon (link_btn={link_btn:?}, url_input={url_input:?}, apply={apply_btn:?})"
        );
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

    // 6. Toolbar link icon stays active; expanding it shows "Unlink" inline and removes the link.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_LINK_BUTTON_ID)).is_ok());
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
    assert!(!app.shortcut_context().has_dismissable_overlay());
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
        focus_filter: folio_ui::FocusFilter::None,
        show_page_breaks: false,
        selected_blocks: Default::default(),
        dragging_block: None,
        drop_indicator: None,
        ime_preedit: None,
        image_dimensions: Default::default(),
        labels_epoch: 0,
        spell: Default::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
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

fn collect_stateful_node_ptrs(
    tree: &iced::advanced::widget::Tree,
    path: &mut Vec<usize>,
    out: &mut Vec<(Vec<usize>, usize)>,
) {
    if let iced::advanced::widget::tree::State::Some(ref b) = tree.state {
        let ptr = std::ptr::from_ref(b.as_ref()).cast::<()>() as usize;
        out.push((path.clone(), ptr));
    }
    for (idx, child) in tree.children.iter().enumerate() {
        path.push(idx);
        collect_stateful_node_ptrs(child, path, out);
        path.pop();
    }
}

#[test]
fn selection_toolbar_link_input_preserves_widget_tree_state_across_shift_and_hover_changes() {
    use folio_core::BlockType;
    use folio_ui::{DocumentSignal, VisibleBlockRect};
    use iced::advanced::widget::Tree;

    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let pane = app.workspace.focused_pane;
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

    // Hover a block so hover chrome (+ insert bar and drag gripper) is active before opening Link.
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(VisibleBlockRect {
            block_idx: 0,
            block_type: BlockType::Text,
            x: 120.0,
            y: 80.0,
            width: 560.0,
            height: 28.0,
            grip_y: 84.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
        })),
        pointer_window_y: 0.0,
    }));
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::OpenLinkEditor,
    ));

    let mut tree = {
        let view1 = app.view();
        Tree::new(&view1)
    };
    let mut before_ptrs = Vec::new();
    collect_stateful_node_ptrs(&tree, &mut Vec::new(), &mut before_ptrs);

    // Pressing Shift to type ':' in "https://" emits ShiftHeldChanged(true).
    // That must NOT shift the selection toolbar's position in Iced's widget tree and wipe focus!
    let _ = app.update(Message::ShiftHeldChanged(true));
    {
        let view2 = app.view();
        tree.diff(&view2);
    }
    let mut after_shift_ptrs = Vec::new();
    collect_stateful_node_ptrs(&tree, &mut Vec::new(), &mut after_shift_ptrs);

    // Every stateful widget present in the toolbar before pressing Shift must retain its exact
    // Tree path and State allocation across ShiftHeldChanged(true).
    let preserved = before_ptrs
        .iter()
        .filter(|entry| after_shift_ptrs.contains(entry))
        .count();
    assert_eq!(
        preserved,
        before_ptrs.len(),
        "pressing Shift while typing in the selection link input shifted widget tree slots and wiped stateful widgets ({preserved}/{} preserved)",
        before_ptrs.len()
    );
}

#[test]
fn regression_selection_rect_ignores_lines_outside_viewport_bounds() {
    use folio_core::{DocumentBuffer, EditorSession};

    let fonts = shared_fonts();
    let mut layout = ParagraphLayoutEngine::new(fonts);
    let mut atlas = GlyphAtlas::new(512, 512);
    let cache = UiBlockCache::default();

    let blocks: Vec<BlockData> = (0..25)
        .map(|i| BlockData::text(format!("Paragraph {i} contains luminous prose for testing.")))
        .collect();
    let mut doc = DocumentBuffer::from_blocks(blocks);

    let make_params = |scroll_y: f64, viewport_height: f32| DocumentFrameParams {
        viewport_width: 900.0,
        viewport_height,
        scroll_y,
        scale_factor: 1.0,
        theme: PaperTheme::PaperLight,
        surface: PaneSurface::Paper,
        typo: TypographyConfig::default(),
        raster_mode: RasterMode::Grayscale,
        focus_dimming: FocusDimmingMode::Off,
        show_caret: false,
        typewriter_scroll: false,
        focus_filter: folio_ui::FocusFilter::None,
        show_page_breaks: false,
        selected_blocks: Default::default(),
        dragging_block: None,
        drop_indicator: None,
        ime_preedit: None,
        image_dimensions: Default::default(),
        labels_epoch: 0,
        spell: Default::default(),
        search_highlights: None,
        metadata_card_height_px: 0.0,
        screenplay_page_breaks: None,
        motion: Default::default(),
        transclusion: Default::default(),
    };

    // 1. Measure block 0 and select inside it at scroll_y = 0 -> visible.
    let mut session = EditorSession::new();
    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(0, 9);
    let visible_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &make_params(0.0, 220.0),
        |_| None,
    );
    assert!(
        visible_frame.selection_viewport_rect.is_some(),
        "selection inside visible block 0 must record selection_viewport_rect"
    );

    // 2. Find a block rendered inside the +180 px overscan below viewport_height = 220.0.
    let overscan_block = visible_frame
        .block_rects
        .iter()
        .find(|br| br.y >= 220.0)
        .expect("expected at least one block in bottom +180px overscan");
    session.mark = Some(DocPos::new(overscan_block.block_idx, 0));
    session.cursor = DocPos::new(overscan_block.block_idx, 9);
    let overscan_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &make_params(0.0, 220.0),
        |_| None,
    );
    assert_eq!(
        overscan_frame.selection_viewport_rect, None,
        "selection rendered only inside bottom +180px overscan must NOT record selection_viewport_rect"
    );

    // 3. Scroll far past block 0 so block 0 is offscreen above the viewport.
    session.mark = Some(DocPos::new(0, 0));
    session.cursor = DocPos::new(0, 9);
    let offscreen_top_frame = build_document_frame(
        &mut doc,
        &session,
        FrameRenderResources {
            layout_engine: &mut layout,
            math_engine: None,
            atlas: &mut atlas,
            block_cache: &cache,
        },
        &make_params(900.0, 220.0),
        |_| None,
    );
    assert_eq!(
        offscreen_top_frame.selection_viewport_rect, None,
        "selection scrolled above viewport must record selection_viewport_rect = None"
    );
}

#[test]
fn regression_selection_toolbar_hides_when_scrolled_offscreen_closes_link_editor_and_reappears() {
    use folio_ui::DocumentSignal;
    use iced::mouse::ScrollDelta;

    let mut md = String::from("Hello luminous world.\n\n");
    for i in 1..=35 {
        md.push_str(&format!(
            "Filler paragraph {i} with enough prose to create a tall scrollable document.\n\n"
        ));
    }
    let (_dir, mut app) = boot_app_with_text(&md);
    let pane = app.workspace.focused_pane;
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

    // 1. Draw initial frame and flush background height convergence so all blocks have stable
    //    heights and `visible_blocks` + `last_selection_rect` are populated before scrolling.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 500.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
    }
    app.flush_background_workers_sync();

    // Open the inline Link editor so we also verify scrolling offscreen closes it cleanly.
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::OpenLinkEditor,
    ));
    assert!(app.shortcut_context().has_dismissable_overlay());
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 500.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_LINK_INPUT_ID)).is_ok());
    }

    // 2. Wheel-scroll far down so block 0 scrolls completely offscreen above the viewport.
    let _ = app.update(Message::Document(DocumentSignal::WheelScrolled {
        pane_id: pane.0,
        delta: ScrollDelta::Pixels { x: 0.0, y: -900.0 },
        viewport_height: 500.0,
    }));
    assert!(
        !app.shortcut_context().has_dismissable_overlay(),
        "scrolling selected text offscreen must close an open SelectionLinkEditor"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 500.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_err(),
            "floating selection toolbar must hide immediately when scrolled offscreen"
        );
    }

    // 3. Apply the offscreen FrameGeometryReady (which has last_selection_rect = None and dummy caret rect y=20).
    //    The toolbar must STAY hidden and never fall back to the dummy y=20 caret rect.
    app.drain_worker_events_sync();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 500.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_err(),
            "floating selection toolbar must stay hidden after offscreen FrameGeometryReady"
        );
    }

    // 4. Scroll back to the top so the selected text re-enters the viewport -> toolbar reappears.
    //    Use the live scroll offset rather than assuming `-900` was unchanged by height anchoring.
    let current_scroll_y = app
        .active_tab_scroll_and_viewport()
        .map(|(y, _)| y)
        .unwrap_or(900.0);
    let _ = app.update(Message::Document(DocumentSignal::WheelScrolled {
        pane_id: pane.0,
        delta: ScrollDelta::Pixels {
            x: 0.0,
            y: (current_scroll_y as f32).max(900.0),
        },
        viewport_height: 500.0,
    }));
    let scroll_after_back = app.active_tab_scroll_and_viewport().map(|(y, _)| y);
    assert!(
        scroll_after_back.is_some_and(|y| y <= 0.01),
        "scrolling back up must return to top of document (after_back={scroll_after_back:?})"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 500.0),
            app.view(),
        );
        assert!(
            sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok(),
            "floating selection toolbar must reappear when selected text scrolls back into view"
        );
    }
}

#[test]
fn frame_geometry_ready_hiding_selection_closes_open_selection_link_editor() {
    use folio_ui::app::WorkerEvent;
    use folio_ui::doc_widget::FrameGeometryUpdate;
    use folio_ui::render_list::VisibleBlockRect;

    let mut md = String::from("Hello luminous world.\n\n");
    for i in 1..=25 {
        md.push_str(&format!("Paragraph {i} filler prose.\n\n"));
    }
    let (_dir, mut app) = boot_app_with_text(&md);
    let pane = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pane).unwrap().tab_id;
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

    // Render initial frame so selection toolbar + link editor open cleanly.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 500.0),
            app.view(),
        );
        assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
    }
    app.drain_worker_events_sync();

    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::OpenLinkEditor,
    ));
    assert!(app.shortcut_context().has_dismissable_overlay());

    // Deliver a FrameGeometryReady where block 0 is offscreen and last_selection_rect is None.
    let _ = app.update(Message::Worker(WorkerEvent::FrameGeometryReady(Box::new(
        FrameGeometryUpdate {
            tab_id: tab_id.0,
            viewport_width: 1100.0,
            viewport_height: 500.0,
            canvas_origin_x: 0.0,
            canvas_origin_y: 38.0,
            last_selection_rect: None,
            last_selection_handles: None,
            word_ghost_rect: None,
            visible_blocks: Arc::from([VisibleBlockRect {
                block_idx: 12,
                block_type: folio_core::BlockType::Text,
                x: 48.0,
                y: 40.0,
                width: 600.0,
                height: 28.0,
                content_indent_x: 0.0,
                content_top_pad_y: 0.0,
                grip_y: 44.0,
            }]),
            applied_parting: None,
            visible_images: Arc::from([]),
            visible_videos: Arc::from([]),
            visible_transclusions: Arc::from([]),
            visible_metadata: None,
            visible_citations: Arc::from([]),
            visible_links: Arc::from([]),
            comment_anchors_sig: 0,
            drawn_scroll_y: 900.0,
            typewriter_target_scroll_y: None,
        },
    ))));

    assert!(
        !app.shortcut_context().has_dismissable_overlay(),
        "FrameGeometryReady hiding an offscreen selection must close SelectionLinkEditor"
    );
}

fn link_input_is_rendered(app: &FolioApp) -> bool {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1100.0, 760.0),
        app.view(),
    );
    sim.find(selector::id(SELECTION_LINK_INPUT_ID)).is_ok()
}

fn ctrl_shift_k() -> folio_core::KeyStroke {
    folio_core::KeyStroke::new(
        folio_core::Key::Char('K'),
        folio_core::Modifiers::CTRL | folio_core::Modifiers::SHIFT,
    )
}

#[test]
fn ctrl_shift_k_opens_the_link_editor_on_the_selection_in_both_keymaps() {
    for mode in [folio_core::KeymapMode::Cua, folio_core::KeymapMode::Emacs] {
        // Given a prose selection over "luminous"
        let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
        let _ = app.update(Message::SetKeymap(mode));
        app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

        // When the user presses Ctrl+Shift+K
        app.dispatch_editor_key_stroke(ctrl_shift_k());

        // Then the inline link editor opens, the text is untouched, and applying links it
        assert!(link_input_is_rendered(&app), "link editor must open in {mode:?}");
        assert_eq!(
            app.inspect_ui_state().active_doc_blocks[0].1,
            "Hello luminous world.",
            "Ctrl+Shift+K must not kill the line in {mode:?}"
        );
        let _ = app.update(Message::SelectionFormat(
            SelectionFormatAction::LinkUrlChanged("https://folio.dev".into()),
        ));
        let _ = app.update(Message::SelectionFormat(SelectionFormatAction::ApplyLink));
        assert_eq!(
            app.inspect_ui_state().active_doc_blocks[0].1,
            "Hello [luminous](https://folio.dev) world."
        );
    }
}

#[test]
fn ctrl_shift_k_without_a_selection_links_the_word_at_the_caret() {
    // Given a caret inside "luminous" and no selection
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    app.set_active_cursor_and_mark(DocPos::new(0, 9), None);

    // When the user presses Ctrl+Shift+K and applies a URL
    app.dispatch_editor_key_stroke(ctrl_shift_k());
    assert!(link_input_is_rendered(&app), "link editor must open on the caret word");
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::LinkUrlChanged("https://folio.dev".into()),
    ));
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::ApplyLink));

    // Then the word under the caret becomes the link text
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello [luminous](https://folio.dev) world."
    );
}

#[test]
fn ctrl_shift_k_with_the_caret_in_whitespace_does_nothing() {
    // Given a caret between two spaces with no word under it
    let (_dir, mut app) = boot_app_with_text("Hello  world.");
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);

    // When the user presses Ctrl+Shift+K
    app.dispatch_editor_key_stroke(ctrl_shift_k());

    // Then no link editor opens and the text is unchanged
    assert!(!link_input_is_rendered(&app));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "Hello  world.");
}

#[test]
fn regression_ctrl_shift_k_links_the_caret_word_even_when_its_block_is_scrolled_out_of_view() {
    // Given a long document whose last paragraph is far below the viewport, with the caret
    // placed inside a word there without scrolling (found by the Layer 1 model checker)
    let mut md = String::new();
    for i in 0..80 {
        md.push_str(&format!("Filler paragraph number {i} with several words.\n\n"));
    }
    md.push_str("Final luminous paragraph.");
    let (_dir, mut app) = boot_app_with_text(&md);
    let last = app.inspect_ui_state().active_doc_blocks.len() - 1;
    app.set_active_cursor_and_mark(DocPos::new(last, 8), None);

    // When the user presses Ctrl+Shift+K and applies a URL
    app.dispatch_editor_key_stroke(ctrl_shift_k());
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::LinkUrlChanged("https://folio.dev".into()),
    ));
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::ApplyLink));

    // Then the caret word is linked
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[last].1,
        "Final [luminous](https://folio.dev) paragraph."
    );
}

#[test]
fn regression_ctrl_shift_k_while_file_menu_is_open_does_not_mutate_selection() {
    // Given a prose paragraph with the caret inside a word and the File menu open
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let start_pos = DocPos::new(0, 8);
    app.set_active_cursor_and_mark(start_pos, None);
    let _ = app.update(Message::ToggleFileMenu);
    assert!(app.inspect_ui_state().overlays.file_menu_open);

    // When Ctrl+Shift+K is dispatched while the File menu blocks editor overlays
    app.dispatch_editor_key_stroke(ctrl_shift_k());

    // Then the cursor and selection stay unchanged and the link editor stays closed
    assert_eq!(app.active_tab_cursor_and_mark(), Some((start_pos, None)));
    assert!(app.inspect_ui_state().overlays.file_menu_open);
    assert!(!link_input_is_rendered(&app));
}

#[test]
fn cua_mode_formatting_shortcuts_toggle_bold_italic_underline_strikethrough_and_link() {
    use folio_core::{Key, KeyStroke, Modifiers};
    // Given a prose paragraph in pure CUA mode with "luminous" selected
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let _ = app.update(Message::SetKeymap(folio_core::KeymapMode::Cua));
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

    // When pressing Ctrl+B, Ctrl+I, Ctrl+U, Ctrl+Shift+X
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('b'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello **luminous** world."
    );
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('b'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello luminous world."
    );

    app.dispatch_editor_key_stroke(KeyStroke::ctrl('i'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello *luminous* world."
    );
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('i'));

    app.dispatch_editor_key_stroke(KeyStroke::ctrl('u'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello <u>luminous</u> world."
    );
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('u'));

    app.dispatch_editor_key_stroke(KeyStroke::new(
        Key::Char('X'),
        Modifiers::CTRL | Modifiers::SHIFT,
    ));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello ~~luminous~~ world."
    );
    app.dispatch_editor_key_stroke(KeyStroke::new(
        Key::Char('X'),
        Modifiers::CTRL | Modifiers::SHIFT,
    ));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello luminous world."
    );

    // And Ctrl+K opens the inline link editor in pure CUA mode
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('k'));
    assert!(link_input_is_rendered(&app), "Ctrl+K must open link editor in CUA");
}

#[test]
fn cua_mode_ctrl_b_with_no_selection_formats_caret_word_or_inserts_empty_delimiters() {
    use folio_core::KeyStroke;
    // Caret inside a word -> toggles bold on that word.
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let _ = app.update(Message::SetKeymap(folio_core::KeymapMode::Cua));
    app.set_active_cursor_and_mark(DocPos::new(0, 9), None);
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('b'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello **luminous** world."
    );

    // Caret on empty prose -> inserts `****` with caret in the middle; pressing again removes it.
    let (_dir2, mut empty_app) = boot_app_with_text("");
    let _ = empty_app.update(Message::SetKeymap(folio_core::KeymapMode::Cua));
    empty_app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    empty_app.dispatch_editor_key_stroke(KeyStroke::ctrl('b'));
    assert_eq!(empty_app.inspect_ui_state().active_doc_blocks[0].1, "****");
    assert_eq!(
        empty_app.active_tab_cursor_and_mark(),
        Some((DocPos::new(0, 2), None))
    );
    empty_app.dispatch_editor_key_stroke(KeyStroke::ctrl('b'));
    assert_eq!(empty_app.inspect_ui_state().active_doc_blocks[0].1, "");
    assert_eq!(
        empty_app.active_tab_cursor_and_mark(),
        Some((DocPos::new(0, 0), None))
    );
}

#[test]
fn emacs_mode_does_not_apply_cua_formatting_shortcuts() {
    use folio_core::KeyStroke;
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let _ = app.update(Message::SetKeymap(folio_core::KeymapMode::Emacs));
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));

    app.dispatch_editor_key_stroke(KeyStroke::ctrl('i'));
    app.dispatch_editor_key_stroke(KeyStroke::ctrl('u'));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello luminous world.",
        "Emacs mode must not bind Ctrl+I or Ctrl+U to inline formatting"
    );
}

#[test]
fn regression_selection_toolbar_subtracts_safe_insets_from_canvas_origin_so_it_never_covers_selected_text() {
    let (_dir, mut app) = boot_app_with_text("# Welcome to Folio\n\nSecond paragraph.");
    let vp = Size::new(402.0, 874.0);
    let safe = folio_ui::SafeInsets {
        top: 62.0,
        bottom: 34.0,
        left: 0.0,
        right: 0.0,
        ime_bottom: 0.0,
    };
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.update(Message::PlatformSafeInsetsChanged(safe));
    app.set_active_cursor_and_mark(DocPos::new(0, 10), Some(DocPos::new(0, 8))); // "to"

    // Draw once through Simulator so DocumentWidget::draw records window-space canvas_origin_y
    // (which includes safe.top + titlebar_height) and last_selection_rect.
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    app.drain_worker_events_sync();

    let pid = app.workspace.focused_pane;
    let resp = app.responsive_metrics();
    let top_strip_h = app.phone_top_strip_height();
    let frame = app
        .render_pane_frame(
            pid,
            vp.width,
            vp.height - safe.top - safe.bottom - resp.titlebar_height() - top_strip_h,
        )
        .expect("frame");
    let local_sel_rect = frame.selection_viewport_rect.expect("selection rect");
    let sel_top_win = safe.top
        + top_strip_h
        + folio_ui::PANE_HEADER_SLOT_HEIGHT_PX
        + local_sel_rect.y;
    let sel_bot_win = sel_top_win + local_sel_rect.height;

    // 1. On Block 0 near the top edge, the 56 dp touch Bubble C does not fit between the slim
    //    top strip and Block 0, so it flips cleanly BELOW Block 0 without overlapping text or top chrome.
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let tb = sim
            .find(selector::id(SELECTION_TOOLBAR_ID))
            .expect("selection toolbar must render with active safe insets")
            .bounds();
        assert!(
            tb.y >= sel_bot_win + 4.0 && tb.y + tb.height <= vp.height - safe.bottom,
            "Block 0 touch Bubble C must flip cleanly below text ({sel_bot_win}) without covering it; got {tb:?}"
        );
    }

    // 2. On Block 1 lower down the canvas, Bubble C fits ABOVE Block 1 without double-counting
    //    `safe_insets.top` (never sliding down over the selected text).
    app.set_active_cursor_and_mark(DocPos::new(1, 6), Some(DocPos::new(1, 0))); // "Second"
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let _ = sim.snapshot(&iced::Theme::Light);
    }
    app.drain_worker_events_sync();
    let frame2 = app
        .render_pane_frame(
            pid,
            vp.width,
            vp.height - safe.top - safe.bottom - resp.titlebar_height() - top_strip_h,
        )
        .expect("frame 2");
    let sel2_top_win = safe.top
        + top_strip_h
        + folio_ui::PANE_HEADER_SLOT_HEIGHT_PX
        + frame2.selection_viewport_rect.expect("sel2 rect").y;
    let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
    let tb2 = sim
        .find(selector::id(SELECTION_TOOLBAR_ID))
        .expect("selection toolbar on Block 1")
        .bounds();
    assert!(
        tb2.y >= safe.top + top_strip_h && tb2.y + tb2.height <= sel2_top_win - 4.0,
        "Block 1 Bubble C must sit between slim top strip ({}) and Block 1 text ({sel2_top_win}) without double-counting safe.top; got {tb2:?}",
        safe.top + top_strip_h
    );
}

#[test]
fn desktop_mouse_drag_follows_same_all_blocks_full_promotion_rule_as_mobile() {
    use folio_ui::DocumentSignal;
    use iced::Point;

    let (_dir, mut app) =
        boot_app_with_text("Alpha one two\n\nBeta three four\n\nGamma five six");
    let pid = app.workspace.focused_pane;
    let (vp_w, vp_h) = (1100.0, 760.0);
    let _ = app.update(Message::WindowResized(Size::new(vp_w, vp_h)));
    let frame = app.render_pane_frame(pid, vp_w, vp_h).expect("frame");
    let b0 = frame.block_rects[0];
    let b1 = frame.block_rects[1];
    let b2 = frame.block_rects[2];

    // 1. Desktop mouse drag from mid-Block 0 through end of Block 1 or mid-Block 2 stays precise
    // cross-block inline text selection (never hijacks into whole-block selection).
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pid.0,
        local_x: b0.x + 48.0,
        local_y: b0.y + 10.0,
        viewport_width: vp_w,
    }));
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pid.0,
        local_x: b1.x + b1.width - 2.0,
        local_y: b1.y + 10.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
        window_pos: Point::new(b1.x + b1.width - 2.0, b1.y + 50.0),
    }));
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "desktop drag with partial Block 0 + full Block 1 must stay inline"
    );
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pid.0,
        local_x: b2.x + 28.0,
        local_y: b2.y + 10.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
        window_pos: Point::new(b2.x + 28.0, b2.y + 50.0),
    }));
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "desktop drag with partial Block 0 + full Block 1 + partial Block 2 must stay inline"
    );
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pid.0,
    }));
    let (cur, mark) = app.active_tab_cursor_and_mark().expect("tab");
    let mark = mark.expect("inline cross-block desktop selection must preserve mark");
    assert_eq!(mark.min(cur).block, 0);
    assert!(mark.min(cur).offset > 0);
    assert_eq!(mark.max(cur).block, 2);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(vp_w, vp_h), app.view());
        assert!(
            sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_err(),
            "wide desktop cross-block partial selection has no inline formatting, so formatting-only Bubble C stays hidden"
        );
    }

    // 2. Desktop mouse drag covering ALL text of Block 0 alone promotes to 1 selected block,
    //    un-promotes if dragged inward or into partial Block 1, and promotes to {0, 1} at the end
    //    of Block 1.
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pid.0,
        local_x: b0.x,
        local_y: b0.y + 10.0,
        viewport_width: vp_w,
    }));
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pid.0,
        local_x: b0.x + b0.width - 2.0,
        local_y: b0.y + 10.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
        window_pos: Point::new(b0.x + b0.width - 2.0, b0.y + 50.0),
    }));
    assert_eq!(
        app.active_selected_block_count(),
        1,
        "desktop drag covering all text of Block 0 alone must promote to 1 selected block"
    );
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pid.0,
        local_x: b1.x + 24.0,
        local_y: b1.y + 10.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
        window_pos: Point::new(b1.x + 24.0, b1.y + 50.0),
    }));
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "desktop drag with full Block 0 + partial Block 1 must stay inline"
    );
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pid.0,
        local_x: b1.x + b1.width - 2.0,
        local_y: b1.y + 10.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
        window_pos: Point::new(b1.x + b1.width - 2.0, b1.y + 50.0),
    }));
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "desktop drag covering all text of Block 0 and Block 1 must promote to 2 blocks"
    );
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pid.0,
    }));
    assert_eq!(app.active_selected_block_count(), 2);
    // Wide desktop mouse release promotes selected_blocks without showing Bubble B or auto-opening BlockMenu.
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(vp_w, vp_h), app.view());
        assert!(
            sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_err(),
            "wide desktop mouse release on whole blocks must NOT show floating Bubble B"
        );
        assert!(
            sim.find("2 blocks selected").is_err(),
            "desktop mouse release must NOT auto-open BlockMenu"
        );
    }

    // Shift+clicking the end of Block 2 extends the selection to 3 blocks, and clicking the desktop
    // left-margin gripper opens BlockMenu WITH Copy/Cut/Delete for all 3 blocks.
    let _ = app.update(Message::Document(DocumentSignal::ModifiersChanged {
        pane_id: pid.0,
        modifiers: iced::keyboard::Modifiers::SHIFT,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pid.0,
        local_x: b2.x + b2.width - 2.0,
        local_y: b2.y + 10.0,
        viewport_width: vp_w,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pid.0,
    }));
    assert_eq!(app.active_selected_block_count(), 3);
    assert_desktop_multi_block_gutter_menu_and_escape(&mut app, pid, b0, vp_w, vp_h);
}

fn assert_desktop_multi_block_gutter_menu_and_escape(
    app: &mut FolioApp,
    pid: folio_ui::PaneId,
    b0: folio_ui::VisibleBlockRect,
    vp_w: f32,
    vp_h: f32,
) {
    let _ = app.update(Message::BlockGripperPress(
        pid,
        0,
        (b0.x - 4.0).max(44.0),
        b0.grip_y,
    ));
    let _ = app.update(Message::BlockDragRelease);
    {
        let mut sim =
            Simulator::with_size(iced::Settings::default(), Size::new(vp_w, vp_h), app.view());
        assert!(
            sim.find("3 blocks selected").is_ok(),
            "clicking desktop left-margin gripper must open BlockMenu for all 3 blocks"
        );
        assert!(
            sim.find(selector::id(folio_ui::app::BLOCK_MENU_COPY_ID)).is_ok(),
            "desktop multi-block BlockMenu must expose Copy since Bubble B is hidden on desktop"
        );
        assert!(sim.find(selector::id(folio_ui::app::BLOCK_MENU_CUT_ID)).is_ok());
        assert!(sim.find(selector::id(folio_ui::app::BLOCK_MENU_DELETE_ID)).is_ok());
    }
    let _ = app.update(Message::DismissOverlay);
    assert_eq!(
        app.active_selected_block_count(),
        3,
        "Escape on desktop multi-block BlockMenu must preserve the 3 selected blocks"
    );
}

#[test]
fn selection_toolbar_keeps_homologous_clipboard_order_for_inline_and_block_paste() {
    let desktop = Size::new(1100.0, 760.0);
    let phone = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.\n\nSecond paragraph.");
    let pane = app.workspace.focused_pane;

    // 0. On wide desktop pointer, Bubble C is formatting-only ([ B I U S | Link ]) with ZERO
    //    clipboard buttons even when clipboard has Text or Blocks!
    let _ = app.update(Message::WindowResized(desktop));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::Copy));
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        let bold = sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).expect("Bold").bounds();
        let link = sim.find(selector::id(SELECTION_LINK_BUTTON_ID)).expect("Link").bounds();
        let bar = sim.find(selector::id(SELECTION_TOOLBAR_ID)).expect("toolbar").bounds();
        assert!(bold.x < link.x);
        for omitted in [
            SELECTION_COPY_BUTTON_ID,
            SELECTION_CUT_BUTTON_ID,
            SELECTION_PASTE_BUTTON_ID,
            BLOCK_BUBBLE_PASTE_BELOW_ID,
        ] {
            assert!(
                sim.find(selector::id(omitted)).is_err(),
                "wide desktop Bubble C must omit clipboard button {omitted:?}"
            );
        }
        assert!(
            (bar.x + bar.width) - (link.x + link.width) <= 10.0,
            "wide desktop formatting-only Bubble C must hug buttons tightly (bar={bar:?}, link={link:?})"
        );
    }

    // 1. On compact/touch viewports, copy inline text -> Bubble C puts inline Paste right after Cut
    //    and keeps all formatting icons (B < I < U < S < Link) inside a clamped horizontal scroller.
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let copy = sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).expect("Cut").bounds();
        let paste = sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).expect("Inline paste").bounds();
        let bold = sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).expect("Bold").bounds();
        let underline = sim.find(selector::id(SELECTION_UNDERLINE_BUTTON_ID)).expect("Underline").bounds();
        let strike = sim.find(selector::id(SELECTION_STRIKE_BUTTON_ID)).expect("Strike").bounds();
        let link = sim.find(selector::id(SELECTION_LINK_BUTTON_ID)).expect("Link").bounds();
        let bar = sim.find(selector::id(SELECTION_TOOLBAR_ID)).expect("toolbar").bounds();
        assert!(
            copy.x < cut.x
                && cut.x < paste.x
                && paste.x < bold.x
                && bold.x < underline.x
                && underline.x < strike.x
                && strike.x < link.x
        );
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err());
        assert!(
            bar.x >= 0.0 && bar.x + bar.width <= phone.width + 0.5,
            "horizontally scrollable Bubble C must stay inside phone viewport (bar={bar:?}, phone={phone:?})"
        );
    }

    // 2. Copy a whole block -> compact/touch Bubble C swaps the 3rd clipboard slot to badged Paste blocks below
    //    in the exact same slot (Copy < Cut < PasteBlocks < Bold < U < S < Link) and stays inside viewport!
    let _ = app.update(Message::BlockMenuCopy(pane, 1));
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let copy = sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).expect("Cut").bounds();
        let paste_blocks = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Paste blocks below on Bubble C")
            .bounds();
        let bold = sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).expect("Bold").bounds();
        let strike = sim.find(selector::id(SELECTION_STRIKE_BUTTON_ID)).expect("Strike").bounds();
        let link = sim.find(selector::id(SELECTION_LINK_BUTTON_ID)).expect("Link").bounds();
        let bar = sim.find(selector::id(SELECTION_TOOLBAR_ID)).expect("toolbar").bounds();
        assert!(
            copy.x < cut.x
                && cut.x < paste_blocks.x
                && paste_blocks.x < bold.x
                && bold.x < strike.x
                && strike.x < link.x
        );
        assert!(sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_err());
        assert!(sim.find("1").is_ok());
        assert!(
            bar.x >= 0.0 && bar.x + bar.width <= phone.width + 0.5,
            "Bubble C with badged Paste blocks below must stay inside phone viewport (bar={bar:?})"
        );
    }
}
