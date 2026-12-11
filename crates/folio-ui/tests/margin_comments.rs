//! Behavioral Tier 1 tests for per-block flags, right-margin stacked comment decks,
//! inline comment editing, narrow-gutter pill collapse, and Command Palette flag commands.

use folio_core::{BlockData, BlockFlags, BlockType, DocPos, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, TypographyConfig};
use folio_ui::app::{
    BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_TOGGLE_TODO_ID, BlockFlagAction, FolioBootConfig,
    MARGIN_COMMENT_EDITOR_ID, MARGIN_COMMENT_INPUT_ID, MARGIN_GUTTER_MIN_WIDE_PX,
    MarginCommentPlacement, MarginViewportSlice, Message, collect_visible_comment_anchors,
    compute_margin_comment_placement, elevated_comment_card_style, resting_comment_card_style,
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

#[test]
fn block_menu_flags_table_edits_and_removes_margin_note_and_undoes_cleanly() {
    let (_dir, mut app) =
        boot_with_markdown("Intro paragraph.\n\n| Col A | Col B |\n|---|---|\n| 1 | 2 |\n");
    let pane = app.inspect_ui_state().focused_pane;
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].0, BlockType::Table);

    // 1. Open Block Menu on the Table block and click "Flag Todo".
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let flag_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Flag Todo").is_ok());
        assert!(sim.find("Add Todo note").is_ok());
        sim.click(iced_test::selector::id(BLOCK_MENU_TOGGLE_TODO_ID))
            .expect("click Flag Todo");
        sim.into_messages().collect()
    };
    for m in flag_msgs {
        let _ = app.update(m);
    }
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_blocks[1].0, BlockType::Table);
    assert_eq!(snap.active_doc_block_annotations[1].flags(), BlockFlags::TODO);
    assert!(snap.active_doc_block_annotations[1].comments().is_empty());
    // Document Map source must reflect the new flag immediately without waiting for ConvergenceTick.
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

    // 2. Re-open Block Menu -> label flips to "Clear Todo", click "Add Todo note" to open editor.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let open_editor_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Clear Todo").is_ok());
        sim.click(iced_test::selector::id(BLOCK_MENU_EDIT_TODO_NOTE_ID))
            .expect("click Add Todo note");
        sim.into_messages().collect()
    };
    for m in open_editor_msgs {
        let _ = app.update(m);
    }
    assert!(!app.is_editor_focused(), "margin comment editor must claim focus");
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_EDITOR_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(MARGIN_COMMENT_INPUT_ID)).is_ok());
    }

    // 3. Type note and save -> persists on Table block and restores editor focus.
    let _ = app.update(Message::BlockFlag(BlockFlagAction::CommentDraftChanged(
        "Cross-check units in column B".into(),
    )));
    let _ = app.update(Message::BlockFlag(BlockFlagAction::SaveComment));
    assert!(app.is_editor_focused());
    let snap2 = app.inspect_ui_state();
    assert_eq!(snap2.active_doc_block_annotations[1].comments().len(), 1);
    assert_eq!(
        snap2.active_doc_block_annotations[1].comments()[0].text.to_string(),
        "Cross-check units in column B"
    );

    // 4. Re-open via Block Menu -> says "Edit Todo note", resolves existing comment (shows "Remove"
    //    button and pre-fills draft), and updates in place without duplicating.
    let _ = app.update(Message::BlockGripperPress(pane, 1, 80.0, 180.0));
    let _ = app.update(Message::BlockDragRelease);
    let edit_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(sim.find("Edit Todo note").is_ok());
        sim.click(iced_test::selector::id(BLOCK_MENU_EDIT_TODO_NOTE_ID))
            .expect("click Edit Todo note");
        sim.into_messages().collect()
    };
    for m in edit_msgs {
        let _ = app.update(m);
    }
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1280.0, 800.0),
            app.view(),
        );
        assert!(
            sim.find("Remove").is_ok(),
            "editing an existing comment must resolve its comment_idx and show the Remove button"
        );
    }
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

    // Opening with `comment_idx: None` and `default_flags: TODO` resolves the Todo comment (not Critique).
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
        assert!(sim.find("TODO NOTE").is_ok());
        assert!(sim.find("Remove").is_ok());
    }

    // Out-of-bounds block_idx safely opens a blank editor without panicking or showing Remove.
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
        assert!(sim.find("Remove").is_err());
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
        assert!(sim.find("CRITIQUE NOTE").is_ok());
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
        has_selection: false,
        show_status_bar: true,
        spellcheck_enabled: true,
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
        hovered: Some(br),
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
