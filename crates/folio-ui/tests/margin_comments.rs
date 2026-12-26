//! Behavioral Tier 1 tests for per-block flags, right-margin stacked comment decks,
//! inline comment editing, narrow-gutter pill collapse, and Command Palette flag commands.

use folio_core::{BlockData, BlockFlags, BlockType, DocPos, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, TypographyConfig};
use folio_ui::app::{
    BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID, BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_CRITIQUE_ID,
    BLOCK_MENU_FLAG_TODO_ID, BLOCK_MENU_TOGGLE_CRITIQUE_ID, BLOCK_MENU_TOGGLE_TODO_ID,
    BlockFlagAction, FolioBootConfig, MARGIN_COMMENT_AUTHOR_ID, MARGIN_COMMENT_EDITOR_ID,
    MARGIN_COMMENT_INPUT_ID, MARGIN_GUTTER_MIN_WIDE_PX, MarginCommentPlacement, MarginViewportSlice,
    Message, collect_visible_comment_anchors, compute_margin_comment_placement,
    elevated_comment_card_style, margin_comment_key_binding, resting_comment_card_style,
};
use folio_ui::{
    FolioApp, PaletteCommandId, PaletteMessage, PaperTheme, VisibleBlockRect,
    rank_palette_commands,
};
use iced::{Background, Size};
use iced_test::Simulator;
use std::collections::BTreeMap;
use std::fs;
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

fn boot_with_markdown(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("draft.md");
    fs::write(&path, md).expect("write draft");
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
    app.set_palette_clock_secs(Some(1_700_000_000));
    (dir, app)
}

fn visible_rect(block_idx: usize, x: f32, y: f32, width: f32, height: f32) -> VisibleBlockRect {
    VisibleBlockRect {
        block_idx,
        block_type: BlockType::Text,
        x,
        y,
        width,
        height,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: y,
    }
}

#[test]
fn resting_and_elevated_comment_card_styles_match_spec_across_all_themes() {
    for theme in PaperTheme::all() {
        let p = theme.palette();

        let resting = resting_comment_card_style(p);
        assert!(
            resting.background.is_none(),
            "{theme:?} resting comment card must have transparent background"
        );
        assert!(
            (resting.border.width - 1.0).abs() < f32::EPSILON,
            "{theme:?} resting comment card must have a 1 px outline"
        );
        assert!(
            resting.shadow.blur_radius == 0.0 && resting.shadow.color.a == 0.0,
            "{theme:?} resting comment card must have no drop shadow"
        );

        let elevated = elevated_comment_card_style(p);
        assert!(
            matches!(elevated.background, Some(Background::Color(_))),
            "{theme:?} elevated comment card must have a solid paper fill"
        );
        assert!(
            elevated.border.width == 0.0 && elevated.border.radius.top_left > 0.0,
            "{theme:?} elevated comment card must drop the 1 px outline while preserving rounded corners"
        );
        assert!(
            elevated.shadow.blur_radius > 0.0
                && elevated.shadow.color.a > 0.0
                && elevated.shadow.offset.y > 0.0,
            "{theme:?} elevated comment card must cast a visible drop shadow"
        );
    }
}

#[test]
fn margin_comment_placement_switches_at_160px_boundary_and_stacks_monotonically() {
    // margin_right_x = 800 -> gutter_x = 818; avail_w = vp_w - 818 - 14 = vp_w - 832.
    // Exact wide boundary: vp_w = 832 + 160 = 992 -> WideCard with width 160.
    assert_eq!(
        compute_margin_comment_placement(800.0, 120.0, 832.0 + MARGIN_GUTTER_MIN_WIDE_PX, 8.0),
        MarginCommentPlacement::WideCard {
            x: 818.0,
            y: 120.0,
            width: 160.0,
        }
    );

    // Just below wide threshold -> NarrowPill anchored at right edge, popover right-aligned.
    assert_eq!(
        compute_margin_comment_placement(800.0, 120.0, 831.5 + MARGIN_GUTTER_MIN_WIDE_PX, 8.0),
        MarginCommentPlacement::NarrowPill {
            x: 951.5,
            y: 122.0,
            popover_x: 767.5,
        }
    );

    // Narrow 540 px pane with 48 px margins (margin_right_x = 492): compact pill stays strictly
    // in the right margin without overlapping prose or table headers.
    match compute_margin_comment_placement(492.0, 120.0, 540.0, 8.0) {
        MarginCommentPlacement::NarrowPill { x, .. } => {
            assert!(x > 492.0, "narrow margin pill x ({x}) must stay clear of prose edge 492");
        }
        other => panic!("expected NarrowPill at 540 px pane, got {other:?}"),
    }

    // Very wide viewport caps card width at 224 px.
    assert_eq!(
        compute_margin_comment_placement(800.0, 200.0, 1600.0, 8.0),
        MarginCommentPlacement::WideCard {
            x: 818.0,
            y: 200.0,
            width: 224.0,
        }
    );

    // min_y prevents vertical collision when consecutive commented blocks are short.
    assert_eq!(
        compute_margin_comment_placement(800.0, 60.0, 1280.0, 140.0),
        MarginCommentPlacement::WideCard {
            x: 818.0,
            y: 140.0,
            width: 224.0,
        }
    );

    // Ultra-narrow viewport clamps pill and popover coordinates to >= 8 px.
    assert_eq!(
        compute_margin_comment_placement(200.0, 40.0, 120.0, 50.0),
        MarginCommentPlacement::NarrowPill {
            x: 80.0,
            y: 52.0,
            popover_x: 8.0,
        }
    );
}

#[test]
fn collect_visible_comment_anchors_handles_visible_rects_and_sum_tree_fallback() {
    let mut doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("Unflagged prose."),
        BlockData::text("Bare flag without comment."),
        BlockData::text("Single todo comment."),
        BlockData::text("Multi-flag stacked deck."),
    ]);
    doc.set_block_flag(1, BlockFlags::TODO, DocPos::default());
    doc.add_block_comment(2, BlockFlags::TODO, "Check numbers", DocPos::default());
    doc.add_block_comment(3, BlockFlags::TODO, "Verify proof", DocPos::default());
    doc.add_block_comment(3, BlockFlags::CRITIQUE, "Tone too abrupt", DocPos::default());

    let typo = TypographyConfig::default();
    let vp = MarginViewportSlice {
        scroll_y: 0.0,
        vp_w: 1280.0,
        vp_h: 800.0,
        typo: &typo,
    };

    // 1. Live visible_blocks path (including a stale out-of-bounds block_idx that must be skipped).
    let visible = vec![
        visible_rect(0, 260.0, 48.0, 680.0, 32.0),
        visible_rect(1, 260.0, 92.0, 680.0, 32.0),
        visible_rect(2, 260.0, 140.0, 680.0, 36.0),
        visible_rect(3, 260.0, 192.0, 680.0, 40.0),
        visible_rect(99, 260.0, 260.0, 680.0, 32.0),
    ];
    let live = collect_visible_comment_anchors(&doc, &visible, vp);
    assert_eq!(live.len(), 2);
    assert_eq!(live[0].block_idx, 2);
    assert_eq!(live[0].block_y, 140.0);
    assert_eq!(live[0].margin_right_x, 940.0);
    assert_eq!(live[0].comments.len(), 1);
    assert_eq!(live[1].block_idx, 3);
    assert_eq!(live[1].comments.len(), 2);
    assert_eq!(live[1].flags, BlockFlags::TODO.with(BlockFlags::CRITIQUE));

    // 2. Empty visible_blocks fallback (headless before first GPU draw) computes exact centered
    //    column right edge and scroll-adjusted Y coordinates.
    let scrolled_vp = MarginViewportSlice {
        scroll_y: 25.0,
        vp_w: 1280.0,
        vp_h: 800.0,
        typo: &typo,
    };
    let fallback = collect_visible_comment_anchors(&doc, &[], scrolled_vp);
    assert_eq!(fallback.len(), 2);
    assert_eq!(fallback[0].block_idx, 2);
    assert_eq!(fallback[1].block_idx, 3);
    let expected_measure = folio_typo::clamped_frame_typography(&typo, 1280.0).measure_px;
    let expected_right_x = ((1280.0 - expected_measure) * 0.5).max(48.0) + expected_measure;
    assert!(
        (fallback[0].margin_right_x - expected_right_x).abs() < 0.01,
        "fallback margin_right_x must equal centered column right edge ({expected_right_x}), got {}",
        fallback[0].margin_right_x
    );
    let expected_y2 =
        (doc.block_y_offset(2) + f64::from(folio_ui::DOCUMENT_TOP_PADDING_PX) - 25.0) as f32;
    assert!(
        (fallback[0].block_y - expected_y2).abs() < 0.01,
        "fallback block_y must account for DOCUMENT_TOP_PADDING_PX and scroll_y ({expected_y2}), got {}",
        fallback[0].block_y
    );
}

fn click_widget_id(app: &mut FolioApp, id_str: &str) {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id(id_str.to_owned()))
            .unwrap_or_else(|e| panic!("click widget {id_str:?} failed: {e:?}"));
        sim.into_messages().collect()
    };
    for m in msgs {
        let _ = app.update(m);
    }
}

fn assert_view_contains(app: &FolioApp, needle: &str) {
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    );
    assert!(sim.find(needle).is_ok(), "expected {needle:?} in rendered view");
}

#[test]
fn block_menu_flags_table_edits_and_removes_margin_note_and_undoes_cleanly() {
    let (_dir, mut app) =
        boot_with_markdown("Intro paragraph.\n\n| Col A | Col B |\n|---|---|\n| 1 | 2 |\n");
    let _ = app.update(Message::ToggleOutline);
    let pane = app.inspect_ui_state().focused_pane;
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].0, BlockType::Table);

    // 1. Open Block Menu on the Table block, open Todo submenu, and click "Mark".
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    click_widget_id(&mut app, BLOCK_MENU_FLAG_TODO_ID);
    assert_view_contains(&app, "Mark");
    assert_view_contains(&app, "Comment");
    click_widget_id(&mut app, BLOCK_MENU_TOGGLE_TODO_ID);
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_blocks[1].0, BlockType::Table);
    assert_eq!(snap.active_doc_block_annotations[1].flags(), BlockFlags::TODO);
    assert!(snap.active_doc_block_annotations[1].comments().is_empty());
    // Document Map source must reflect the new flag immediately without waiting for a WorkerEvent.
    let mut lru = folio_ui::WordPillLru::new();
    let map_frame = folio_ui::compute_viewport_camera_frame(
        &app.active_doc_map_source(),
        &Default::default(),
        folio_ui::DocumentMapViewport {
            width: 220.0,
            height: 600.0,
            camera: app.active_doc_map_camera_snapshot(),
        },
        &mut lru,
    );
    assert_eq!(map_frame.layout.items[1].flags, BlockFlags::TODO);

    // 2. Re-open Block Menu -> Todo submenu shows ✓ on Mark, click "Comment" to open editor.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    click_widget_id(&mut app, BLOCK_MENU_FLAG_TODO_ID);
    assert_view_contains(&app, "✓");
    click_widget_id(&mut app, BLOCK_MENU_EDIT_TODO_NOTE_ID);
    assert!(!app.is_editor_focused(), "margin comment editor must claim focus");

    // 3. Type note and save -> persists on Table block and restores editor focus.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Cross-check units in column B".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    assert!(app.is_editor_focused());
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[1].comments()[0]
            .text
            .to_string(),
        "Cross-check units in column B"
    );

    // 4. Re-open via Block Menu -> open Todo submenu -> Comment opens chain with turn 0 + Reply.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    click_widget_id(&mut app, BLOCK_MENU_FLAG_TODO_ID);
    assert_view_contains(&app, "Comment");
    click_widget_id(&mut app, BLOCK_MENU_EDIT_TODO_NOTE_ID);
    assert_view_contains(&app, "Cross-check units in column B");
    assert_view_contains(&app, "Reply");
    click_widget_id(&mut app, "margin-chain-edit-0");
    assert_view_contains(&app, "Save");
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Updated units check".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    let snap3 = app.inspect_ui_state();
    assert_eq!(snap3.active_doc_block_annotations[1].comments().len(), 1);
    assert_eq!(
        snap3.active_doc_block_annotations[1].comments()[0].text.to_string(),
        "Updated units check"
    );

    // 5. Escape cancels unsaved draft edits cleanly.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 1,
        comment_idx: Some(0),
        default_flags: BlockFlags::TODO,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Discarded draft".into(),
    )));
    let _ = app.update(Message::DismissOverlay);
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[1].comments()[0]
            .text
            .to_string(),
        "Updated units check"
    );

    // 6. Remove deletes the comment; Undo restores it!
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 1,
        comment_idx: Some(0),
        default_flags: BlockFlags::TODO,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteComment));
    assert!(app.inspect_ui_state().active_doc_block_annotations[1].comments().is_empty());

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::Undo,
    )));
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[1].comments().len(),
        1
    );
}

#[test]
fn open_comment_editor_resolves_matching_flag_and_handles_oob_block_safely() {
    let (_dir, mut app) = boot_with_markdown("First paragraph.\n");
    let pane = app.inspect_ui_state().focused_pane;
    app.add_block_comment_in_active_pane(0, BlockFlags::CRITIQUE, "First critique");
    app.add_block_comment_in_active_pane(0, BlockFlags::TODO, "Second todo");

    // Opening with `comment_idx: None` and `default_flags: TODO` opens only the Todo chain.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::TODO,
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Second todo").is_ok());
        assert!(sim.find("First critique").is_err());
        assert!(sim.find("Reply").is_ok());
    }

    // Out-of-bounds block_idx safely opens a blank chain composer without panicking or showing turns.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 99,
        comment_idx: None,
        default_flags: BlockFlags::TODO,
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Save").is_ok());
        assert!(sim.find("Reply").is_err());
    }
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CloseCommentEditor));
}

#[test]
fn multi_comment_deck_fans_out_on_hover_and_collapses_to_pill_in_narrow_pane() {
    let (_dir, mut app) = boot_with_markdown(
        "A paragraph carrying both Todo and Critique notes.\n\nSecond block with its own note.\n",
    );
    let pane = app.inspect_ui_state().focused_pane;
    app.add_block_comment_in_active_pane(0, BlockFlags::TODO, "Verify archival date");
    app.add_block_comment_in_active_pane(0, BlockFlags::CRITIQUE, "Trim opening clause");
    app.add_block_comment_in_active_pane(1, BlockFlags::TODO, "Check second block");

    // 1. Wide pane: margin_right_x = 240 + 680 = 920 -> avail_w = 1280 - 938 - 14 = 328 >= 160.
    app.set_visible_blocks_for_tests(
        vec![
            visible_rect(0, 240.0, 64.0, 680.0, 48.0),
            visible_rect(1, 240.0, 160.0, 680.0, 48.0),
        ],
        1280.0,
        800.0,
    );

    // Resting deck: shows front card + "+1" count pill; second card stays tucked away.
    // Moving real pointer onto the resting card emits HoverDeck(Some) through opaque(mouse_area),
    // and a follow-up pointer move inside the same card must keep it fanned (no Tree slot swap
    // with the second block's resting card below it).
    let (card_center, hover_msgs): (iced::Point, Vec<Message>) = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let card_bounds = sim
            .find(iced_test::selector::id("margin-comment-card-0-0"))
            .expect("resting margin card")
            .bounds();
        assert!(sim.find("+1").is_ok());
        assert!(sim.find("Verify archival date").is_ok());
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-1")).is_err());
        let pt = card_bounds.center();
        sim.point_at(pt);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: pt,
        })]);
        (pt, sim.into_messages().collect())
    };
    assert!(
        !hover_msgs.is_empty(),
        "pointing at resting margin card must emit HoverDeck through opaque(mouse_area)"
    );
    for m in hover_msgs {
        let _ = app.update(m);
    }

    // Second pointer movement inside block 0's fanned deck must NOT trigger a phantom on_exit.
    let second_move_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        let pt2 = iced::Point::new(card_center.x + 2.0, card_center.y + 2.0);
        sim.point_at(pt2);
        let _ = sim.simulate([iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: pt2,
        })]);
        sim.into_messages().collect()
    };
    for m in second_move_msgs {
        let _ = app.update(m);
    }

    // Hovering the deck fans out BOTH cards and removes the "+1" stack badge.
    let click_second_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-0")).is_ok());
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-1")).is_ok());
        assert!(sim.find("Verify archival date").is_ok());
        assert!(sim.find("Trim opening clause").is_ok());
        assert!(sim.find("+1").is_err());
        sim.click(iced_test::selector::id("margin-comment-card-0-1"))
            .expect("click fanned second comment card");
        sim.into_messages().collect()
    };
    for m in click_second_msgs {
        let _ = app.update(m);
    }
    // Clicking the second card opens the inline editor for Critique inside the right margin gutter.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("CRITIQUE").is_ok());
        assert!(sim.find("1 note").is_ok());
        let ed_bounds = sim
            .find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID))
            .expect("inline comment editor")
            .bounds();
        assert!(
            ed_bounds.x >= 920.0,
            "wide-gutter inline comment editor (x={}) must not overlap prose column (right=920)",
            ed_bounds.x
        );
    }
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CloseCommentEditor));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::HoverDeck(None)));

    // 2. Narrow pane: 540 px wide with 48 px margins -> margin_right_x = 492, avail_w < 160.
    app.set_visible_blocks_for_tests(vec![visible_rect(0, 48.0, 64.0, 444.0, 48.0)], 540.0, 800.0);

    // At rest in narrow gutter -> compact count pill ("2") strictly clear of prose edge 492.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(540.0, 800.0),
            app.view(),
        );
        let pill_bounds = sim
            .find(iced_test::selector::id("margin-comment-pill-0"))
            .expect("narrow margin pill")
            .bounds();
        assert!(
            pill_bounds.x > 492.0,
            "narrow margin pill (x={}) must stay clear of prose right edge 492",
            pill_bounds.x
        );
        assert!(sim.find("2").is_ok());
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-0")).is_err());
    }

    // Hovering the narrow pill expands the floating elevated fanned cards without reflowing prose.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::HoverDeck(Some((pane, 0)))));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(540.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-0")).is_ok());
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-1")).is_ok());
    }
}

#[test]
fn command_palette_toggles_todo_flag_and_opens_margin_note_editor() {
    let (_dir, mut app) = boot_with_markdown("Target sentence for palette flag command.\n");
    let ctx = folio_ui::PaletteContext {
        focused_pane: app.inspect_ui_state().focused_pane,
        active_tab_idx: 0,
        active_block: 0,
        keymap_mode: folio_core::KeymapMode::Cua,
        pane_count: 1,
        focused_pane_tab_count: 1,
        undo_depth: 0,
        redo_depth: 0,
        kill_ring_len: 0,
        recent_files_len: 0,
        metadata_block_count: 0,
        has_selection: false,
        show_status_bar: true,
        spellcheck_enabled: true,
        atproto_publish: folio_ui::PublishAvailability::Unavailable,
        pane_split_policy: folio_ui::command_palette::PaneSplitPolicy::Allowed,
    };
    let matches = rank_palette_commands("todo", &ctx, &BTreeMap::new(), 1_700_000_000);
    assert!(matches.iter().any(|m| m.spec.id == PaletteCommandId::ToggleTodoFlag));
    assert!(matches.iter().any(|m| m.spec.id == PaletteCommandId::EditTodoNote));

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::ToggleTodoFlag,
    )));
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].flags(),
        BlockFlags::TODO
    );

    let pane = app.inspect_ui_state().focused_pane;
    let br = visible_rect(0, 120.0, 96.0, 620.0, 36.0);
    app.set_visible_blocks_for_tests(vec![br], 1280.0, 800.0);
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(br)),
        pointer_window_y: 0.0,
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id("block-drag-gripper")).is_ok(),
            "hovered block must show drag gripper before comment editor opens"
        );
    }

    let _ = app.update(Message::Palette(PaletteMessage::Execute(
        PaletteCommandId::EditTodoNote,
    )));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID)).is_ok());
        assert!(
            sim.find(iced_test::selector::id("block-drag-gripper")).is_err(),
            "left drag gripper must stay hidden while inline comment editor backdrop is open"
        );
        sim.tap_key(iced::keyboard::Key::Named(
            iced::keyboard::key::Named::Escape,
        ));
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(m, Message::DismissOverlay)),
            "pressing Escape while comment editor is open must publish DismissOverlay"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert!(
        app.is_editor_focused(),
        "dismissing comment editor with Escape must return focus to editor"
    );
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID))
                .is_err(),
            "comment editor must close after Escape"
        );
        assert!(
            sim.find(iced_test::selector::id("block-drag-gripper")).is_ok(),
            "drag gripper must return once comment editor is dismissed"
        );
    }
}

#[test]
fn margin_comment_box_grows_in_height_and_wraps_multiline_text_with_enter_and_ctrl_enter_save() {
    let (_dir, mut app) = boot_with_markdown("Paragraph ready for a multi-line critique note.\n");
    let pane = app.inspect_ui_state().focused_pane;
    let br = visible_rect(0, 120.0, 96.0, 620.0, 36.0);
    app.set_visible_blocks_for_tests(vec![br], 1280.0, 800.0);

    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));

    let empty_h = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.find(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID))
            .expect("multi-line text_editor visible")
            .bounds()
            .height
    };
    assert!(
        empty_h >= 50.0,
        "empty multi-line text box should start at ~2-line minimum height, got {empty_h}"
    );

    // Click inside text_editor, type wrapped prose + plain Enter + second paragraph.
    let type_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID))
            .expect("focus multi-line text box");
        sim.typewrite(
            "Opening metaphor mixes mechanical imagery with print typography across several clauses.",
        );
        let _ = sim.simulate([iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            physical_key: iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Enter),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        })]);
        sim.typewrite(
            "Second paragraph explains how to tighten clause two so the claim lands sooner.",
        );
        let _ = sim.simulate([iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            physical_key: iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Enter),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        })]);
        sim.typewrite("Third paragraph confirms the box grows across multiple wrapped lines.");
        sim.into_messages().collect()
    };
    for m in type_msgs {
        let _ = app.update(m);
    }

    // Plain Enter must keep the editor open and grow the text box height vertically!
    let grown_h = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID)).is_ok(),
            "plain Enter must insert a newline instead of submitting"
        );
        sim.find(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID))
            .expect("grown multi-line text_editor visible")
            .bounds()
            .height
    };
    assert!(
        grown_h > empty_h + 16.0,
        "multi-line wrapped prose must grow the text box height (empty={empty_h}, grown={grown_h})"
    );

    // Ctrl+Enter submits and saves the multi-line note verbatim, closing the editor.
    let save_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID))
            .expect("focus text box before Ctrl+Enter");
        let _ = sim.simulate([iced::Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            modified_key: iced::keyboard::Key::Named(iced::keyboard::key::Named::Enter),
            physical_key: iced::keyboard::key::Physical::Code(iced::keyboard::key::Code::Enter),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::CTRL,
            text: None,
            repeat: false,
        })]);
        sim.into_messages().collect()
    };
    for m in save_msgs {
        let _ = app.update(m);
    }

    assert!(app.is_editor_focused(), "Ctrl+Enter save must restore editor focus");
    let comments = &app.inspect_ui_state().active_doc_block_annotations[0];
    assert_eq!(comments.comments().len(), 1);
    let saved = comments.comments()[0].text.to_string();
    assert!(
        saved.contains('\n'),
        "saved multi-line note must preserve newline: {saved:?}"
    );
    assert!(saved.starts_with("Opening metaphor mixes mechanical imagery"));
    assert!(saved.ends_with("grows across multiple wrapped lines."));
}

#[test]
fn per_flag_comment_chains_hover_as_compact_summaries_and_expand_with_replies_authors_and_turn_edits()
{
    let (_dir, mut app) = boot_with_markdown("Paragraph under active editorial critique.\n");
    let pane = app.inspect_ui_state().focused_pane;
    app.add_block_comment_with_author_in_active_pane(
        0,
        BlockFlags::CRITIQUE,
        Some("Editor"),
        "Opening metaphor mixes imagery.",
    );
    app.add_block_comment_with_author_in_active_pane(
        0,
        BlockFlags::CRITIQUE,
        Some("Alexis"),
        "Swapped machinery for scaffolding.",
    );
    app.add_block_comment_in_active_pane(0, BlockFlags::TODO, "Verify citation date.");
    app.set_visible_blocks_for_tests(
        vec![visible_rect(0, 200.0, 64.0, 640.0, 48.0)],
        1280.0,
        800.0,
    );

    // 1. Resting state: stacked deck shows "+2" (3 total turns across chains).
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("+2").is_ok());
    }

    // 2. Hover state: fans ONE compact summary card per flag chain (2 cards total, not 3),
    //    with a "2 notes" pill on Critique and clicking Critique expands the full chain.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::HoverDeck(Some((pane, 0)))));
    let open_chain_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-0")).is_ok());
        assert!(sim.find(iced_test::selector::id("margin-comment-card-0-1")).is_ok());
        assert!(
            sim.find(iced_test::selector::id("margin-comment-card-0-2")).is_err(),
            "hover must group multi-turn Critique chain into one compact summary card"
        );
        assert!(sim.find("2 notes").is_ok());
        sim.click(iced_test::selector::id("margin-comment-card-0-0"))
            .expect("click Critique summary card");
        sim.into_messages().collect()
    };
    for m in open_chain_msgs {
        let _ = app.update(m);
    }

    // 3. Expanded chain shows BOTH prior turns with authors, optional Author field, and Reply button.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Editor").is_ok());
        assert!(sim.find("Opening metaphor mixes imagery.").is_ok());
        assert!(sim.find("Alexis").is_ok());
        assert!(sim.find("Swapped machinery for scaffolding.").is_ok());
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_AUTHOR_ID)).is_ok());
        assert!(sim.find("Reply").is_ok());
    }

    // 4. Append a 3rd Critique turn with author "Reviewer" and newline via Reply.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentAuthorChanged(
        "Reviewer".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Much clearer.\nShip this phrasing.".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    assert!(app.is_editor_focused());
    let ann = &app.inspect_ui_state().active_doc_block_annotations[0];
    assert_eq!(ann.comments().len(), 4);
    assert_eq!(ann.chains()[0].entries.len(), 3);
    assert_eq!(ann.chains()[0].entries[2].1.author.as_deref(), Some("Reviewer"));
    assert_eq!(
        ann.chains()[0].entries[2].1.text,
        "Much clearer.\nShip this phrasing."
    );

    // 5. Re-open Critique chain, edit turn 0 in place, then delete turn 1 while keeping chain open.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::EditChainTurn(0)));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentAuthorChanged(
        "Lead Editor".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Edited opening critique.".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].comments()[0]
            .author
            .as_deref(),
        Some("Lead Editor")
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].comments()[0].text,
        "Edited opening critique."
    );

    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let del_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("margin-chain-delete-1"))
            .expect("delete second turn in Critique chain");
        sim.into_messages().collect()
    };
    for m in del_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].chains()[0]
            .entries
            .len(),
        2
    );
    // Chain card stays open when turns remain so the user can inspect or reply.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID)).is_ok());
    }
}

#[test]
fn block_menu_and_command_palette_support_critique_flag_and_comment_chain() {
    let (_dir, mut app) = boot_with_markdown("Target sentence for critique workflow.\n");
    let pane = app.inspect_ui_state().focused_pane;
    let ctx = folio_ui::PaletteContext {
        focused_pane: pane,
        active_tab_idx: 0,
        active_block: 0,
        keymap_mode: folio_core::KeymapMode::Cua,
        pane_count: 1,
        focused_pane_tab_count: 1,
        undo_depth: 0,
        redo_depth: 0,
        kill_ring_len: 0,
        recent_files_len: 0,
        metadata_block_count: 0,
        has_selection: false,
        show_status_bar: true,
        spellcheck_enabled: true,
        atproto_publish: folio_ui::PublishAvailability::Unavailable,
        pane_split_policy: folio_ui::command_palette::PaneSplitPolicy::Allowed,
    };
    let matches = rank_palette_commands("critique", &ctx, &BTreeMap::new(), 1_700_000_000);
    assert!(matches.iter().any(|m| m.spec.id == PaletteCommandId::ToggleCritiqueFlag));
    assert!(matches.iter().any(|m| m.spec.id == PaletteCommandId::EditCritiqueNote));

    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 120.0));
    let _ = app.update(Message::BlockDragRelease);
    click_widget_id(&mut app, BLOCK_MENU_FLAG_CRITIQUE_ID);
    let flag_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Mark").is_ok());
        assert!(sim.find("Comment").is_ok());
        sim.click(iced_test::selector::id(BLOCK_MENU_TOGGLE_CRITIQUE_ID))
            .expect("click Mark in Critique submenu");
        sim.into_messages().collect()
    };
    for m in flag_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].flags(),
        BlockFlags::CRITIQUE
    );

    let _ = app.update(Message::BlockGripperPress(pane, 0, 80.0, 120.0));
    let _ = app.update(Message::BlockDragRelease);
    click_widget_id(&mut app, BLOCK_MENU_FLAG_CRITIQUE_ID);
    let open_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("✓").is_ok());
        sim.click(iced_test::selector::id(BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID))
            .expect("click Comment in Critique submenu");
        sim.into_messages().collect()
    };
    for m in open_msgs {
        let _ = app.update(m);
    }
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID)).is_ok());
        assert!(sim.find("CRITIQUE").is_ok());
    }
}

#[test]
fn margin_comment_key_binding_handles_enter_ctrl_cmd_numpad_and_unfocused() {
    use iced::keyboard::{Key, Modifiers, key};
    use iced::widget::text_editor::{Binding, KeyPress, Status};

    let focused = Status::Focused { is_hovered: false };

    // Unfocused editor never intercepts Ctrl+Enter.
    let unfocused_ctrl_enter = KeyPress {
        key: Key::Named(key::Named::Enter),
        modified_key: Key::Named(key::Named::Enter),
        physical_key: key::Physical::Code(key::Code::Enter),
        modifiers: Modifiers::CTRL,
        text: None,
        status: Status::Active,
    };
    assert!(margin_comment_key_binding(unfocused_ctrl_enter).is_none());

    // Physical NumpadEnter with Unidentified logical key + Cmd submits via Custom(SaveComment).
    let numpad_cmd_enter = KeyPress {
        key: Key::Unidentified,
        modified_key: Key::Unidentified,
        physical_key: key::Physical::Code(key::Code::NumpadEnter),
        modifiers: Modifiers::LOGO,
        text: None,
        status: focused,
    };
    assert!(matches!(
        margin_comment_key_binding(numpad_cmd_enter),
        Some(Binding::Custom(Message::BlockFlag(BlockFlagAction::SaveComment)))
    ));

    // Logical Enter with unidentified physical key + Ctrl also submits.
    let logical_ctrl_enter = KeyPress {
        key: Key::Named(key::Named::Enter),
        modified_key: Key::Named(key::Named::Enter),
        physical_key: key::Physical::Unidentified(key::NativeCode::Unidentified),
        modifiers: Modifiers::CTRL,
        text: None,
        status: focused,
    };
    assert!(matches!(
        margin_comment_key_binding(logical_ctrl_enter),
        Some(Binding::Custom(Message::BlockFlag(BlockFlagAction::SaveComment)))
    ));

    // Ctrl+Alt+Enter must not trigger SaveComment.
    let ctrl_alt_enter = KeyPress {
        key: Key::Named(key::Named::Enter),
        modified_key: Key::Named(key::Named::Enter),
        physical_key: key::Physical::Code(key::Code::Enter),
        modifiers: Modifiers::CTRL | Modifiers::ALT,
        text: None,
        status: focused,
    };
    assert!(!matches!(
        margin_comment_key_binding(ctrl_alt_enter),
        Some(Binding::Custom(Message::BlockFlag(BlockFlagAction::SaveComment)))
    ));
}

#[test]
fn delete_chain_turn_reindexes_active_edit_handles_oob_and_closes_when_chain_empties() {
    let (_dir, mut app) = boot_with_markdown("Paragraph with multi-turn critique chain.\n");
    let pane = app.inspect_ui_state().focused_pane;
    app.add_block_comment_in_active_pane(0, BlockFlags::CRITIQUE, "Turn zero");
    app.add_block_comment_in_active_pane(0, BlockFlags::CRITIQUE, "Turn one");
    app.add_block_comment_in_active_pane(0, BlockFlags::CRITIQUE, "Turn two");
    app.add_block_comment_in_active_pane(0, BlockFlags::TODO, "Separate todo note");

    // Open Critique chain and begin editing turn 2 ("Turn two").
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::EditChainTurn(2)));

    // Out-of-bounds delete is a safe no-op that leaves editor open and turns intact.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteChainTurn(99)));
    assert_eq!(app.inspect_ui_state().active_doc_block_annotations[0].comments().len(), 4);
    assert!(
        Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view())
            .find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID))
            .is_ok()
    );

    // Deleting earlier turn 0 shifts active edit index from 2 -> 1 so saving updates "Turn two".
    let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteChainTurn(0)));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Turn two revised".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    let after_shift = &app.inspect_ui_state().active_doc_block_annotations[0];
    assert_eq!(after_shift.comments()[0].text, "Turn one");
    assert_eq!(after_shift.comments()[1].text, "Turn two revised");
    assert_eq!(after_shift.comments()[2].text, "Separate todo note");

    // Re-open Critique chain, edit turn 0 ("Turn one"), delete later turn 1 -> editing_idx stays 0!
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::EditChainTurn(0)));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteChainTurn(1)));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Turn one revised".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    let after_later_del = &app.inspect_ui_state().active_doc_block_annotations[0];
    assert_eq!(after_later_del.comments().len(), 2);
    assert_eq!(after_later_del.comments()[0].text, "Turn one revised");
    assert_eq!(after_later_del.comments()[1].text, "Separate todo note");

    // Add a second Critique turn so we can test deleting the turn currently being edited,
    // which must clear editing_idx and flip the composer back to Reply mode.
    app.add_block_comment_in_active_pane(0, BlockFlags::CRITIQUE, "Second critique turn");
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::EditChainTurn(0)));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteChainTurn(0)));
    assert_view_contains(&app, "Reply");

    // Deleting the last remaining Critique turn (now at index 1, after Todo at index 0)
    // must close the Critique chain editor even though a Todo comment still exists on the block!
    let _ = app.update(Message::BlockFlag(BlockFlagAction::DeleteChainTurn(1)));
    assert!(app.is_editor_focused());
    assert!(
        Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), app.view())
            .find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID))
            .is_err(),
        "deleting the final turn of a chain must close the chain card even if another flag has notes"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].comments().len(),
        1
    );
}

#[test]
fn expanded_chain_card_stays_strictly_inside_198px_gutter_without_overlapping_prose_or_clipping_buttons()
{
    let (_dir, mut app) = boot_with_markdown("Typography shapes reading rhythm.\n");
    let pane = app.inspect_ui_state().focused_pane;
    app.add_block_comment_with_author_in_active_pane(
        0,
        BlockFlags::CRITIQUE,
        Some("Editor"),
        "Opening metaphor mixes imagery.",
    );
    // Simulate 1440x900 with Outline sidebar open: pane canvas width 1140 px, prose right = 910 px
    // -> gutter_x = 928 px, avail_w = 198 px (>= 160 px wide gutter, < 216 px).
    app.set_visible_blocks_for_tests(
        vec![visible_rect(0, 230.0, 96.0, 680.0, 44.0)],
        1140.0,
        840.0,
    );
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1140.0, 840.0),
        app.view(),
    );
    let card_bounds = sim
        .find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID))
        .expect("expanded chain card")
        .bounds();
    assert!(
        card_bounds.x >= 910.0,
        "expanded chain card (x={}) must not overlap prose column right edge (910.0)",
        card_bounds.x
    );
    assert!(
        card_bounds.x + card_bounds.width <= 1140.0,
        "expanded chain card right edge ({}) must stay inside 1140 px pane",
        card_bounds.x + card_bounds.width
    );
    let reply_bounds = sim.find("Reply").expect("Reply button visible").bounds();
    assert!(
        reply_bounds.width >= 20.0,
        "Reply button must not be squeezed to zero width (got {})",
        reply_bounds.width
    );
    let cancel_bounds = sim.find("Cancel").expect("Cancel button visible").bounds();
    assert!(
        cancel_bounds.width >= 20.0,
        "Cancel button must not be squeezed to zero width (got {})",
        cancel_bounds.width
    );
}

#[test]
fn margin_comment_composer_inherits_settings_author_and_renders_anonymous_when_blank() {
    use folio_ui::settings::AuthorField;

    let (_dir, mut app) = boot_with_markdown("Paragraph awaiting editorial comments.\n");
    let pane = app.inspect_ui_state().focused_pane;
    app.set_visible_blocks_for_tests(
        vec![visible_rect(0, 200.0, 64.0, 640.0, 48.0)],
        1280.0,
        800.0,
    );

    // 1. With blank Author settings, a new comment stores author: None (clean Markdown)
    //    and displays "Anonymous" in the expanded turn header.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Unattributed critique note.".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].comments()[0].author,
        None
    );

    // Re-open the Critique chain and verify the blank-author turn displays "Anonymous".
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Anonymous").is_ok(),
            "expanded chain must render Anonymous for comments with author: None"
        );
    }
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CloseCommentEditor));

    // 2. Configure Author name in Settings; new comments automatically pre-fill and save it.
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Name,
        "Alexis Purslane".into(),
    ));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::CRITIQUE,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Attributed reply from Settings author.".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    let comments = &app.inspect_ui_state().active_doc_block_annotations[0];
    assert_eq!(comments.comments().len(), 2);
    assert_eq!(
        comments.comments()[1].author.as_deref(),
        Some("Alexis Purslane"),
        "new margin comment must inherit AuthorProfile::name when user does not override it"
    );

    // 3. Clearing the author field explicitly on one comment still saves author: None.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::TODO,
    }));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentAuthorChanged(
        String::new(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Explicitly anonymous todo.".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0].comments()[2].author,
        None
    );
}

#[test]
fn synopsis_omitted_and_alt_margin_cards_render_and_cycle_alt_lines_preserving_content() {
    let (_dir, mut app) = boot_with_markdown(
        "<!-- folio:block dialogue -->\nFirst spoken line.\n\n\
         <!-- folio:block action -->\nRain lashes the café window.\n\n\
         <!-- folio:block action -->\nCut beat kept for reference.\n",
    );
    let pane = app.inspect_ui_state().focused_pane;
    app.add_block_comment_in_active_pane(0, BlockFlags::ALT, "Second alternate phrasing.");
    app.add_block_comment_in_active_pane(1, BlockFlags::SYNOPSIS, "Mara confronts Jonah.");
    app.add_block_comment_in_active_pane(2, BlockFlags::OMITTED, "Trimmed for pacing.");

    app.set_visible_blocks_for_tests(
        vec![
            visible_rect(0, 260.0, 60.0, 620.0, 36.0),
            visible_rect(1, 260.0, 140.0, 620.0, 36.0),
            visible_rect(2, 260.0, 220.0, 620.0, 36.0),
        ],
        1280.0,
        800.0,
    );

    // All three new flag kinds render their uppercase labels in the right-margin deck.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("ALT").is_ok(), "Alt margin card must render ALT label");
        assert!(
            sim.find("SYNOPSIS").is_ok(),
            "Synopsis margin card must render SYNOPSIS label"
        );
        assert!(
            sim.find("OMITTED").is_ok(),
            "Omitted margin card must render OMITTED label"
        );
    }

    // Hovering the Alt deck reveals quiet Prev / Next / Save as Alt controls.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::HoverDeck(Some((
        pane, 0,
    )))));
    let next_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Prev").is_ok(), "hovered Alt card must show Prev button");
        assert!(sim.find("Next").is_ok(), "hovered Alt card must show Next button");
        assert!(
            sim.find("Save as Alt").is_ok(),
            "hovered Alt card must show Save as Alt button"
        );
        sim.click("Next").expect("click Next on hovered Alt card");
        sim.into_messages().collect()
    };
    for m in next_msgs {
        let _ = app.update(m);
    }
    let after_next = app.inspect_ui_state();
    assert_eq!(
        after_next.active_doc_blocks[0].1, "Second alternate phrasing.",
        "clicking Next must swap the stored Alt line into the active block"
    );
    assert_eq!(
        after_next.active_doc_block_annotations[0].comments()[0]
            .text
            .to_string(),
        "First spoken line.",
        "cycling Alt must conserve the prior active line inside the Alt comment list"
    );

    // Clicking Prev swaps back cleanly.
    let prev_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click("Prev").expect("click Prev on hovered Alt card");
        sim.into_messages().collect()
    };
    for m in prev_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "First spoken line."
    );

    // Clicking Save as Alt snapshots the active block text as an additional Alt comment.
    let save_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        sim.click("Save as Alt")
            .expect("click Save as Alt on hovered Alt card");
        sim.into_messages().collect()
    };
    for m in save_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_block_annotations[0]
            .comments()
            .len(),
        2,
        "Save as Alt must append a new Alt comment preserving existing variants"
    );

    // Expanding the Alt margin editor also exposes Prev / Next / Save as Alt controls.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::OpenCommentEditor {
        pane_id: pane,
        block_idx: 0,
        comment_idx: None,
        default_flags: BlockFlags::ALT,
    }));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Prev").is_ok(), "expanded Alt editor must show Prev");
        assert!(sim.find("Next").is_ok(), "expanded Alt editor must show Next");
        assert!(
            sim.find("Save as Alt").is_ok(),
            "expanded Alt editor must show Save as Alt"
        );
    }
}
