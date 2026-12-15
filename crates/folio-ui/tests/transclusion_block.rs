//! BDD scenario and Iced simulator tests for single-level off-UI-thread Document Transclusion:
//! - Off-thread `TransclusionWorker` delivery over Iced's `WorkerEvent::TransclusionUpdated`
//! - Live updates when an open target document is edited (including nested-transclusion rejection)
//! - Disk-backed resolution and external file refresh via `Message::RefreshTransclusions`
//! - OS file manager insert/cancel and upper-right "Change…" button via `iced_test::Simulator`
//! - Faint dimming across all 4 themes, light rounded hover box (`kind == 5`), and accurate height

use folio_core::{BlockData, BlockType, DocPos, DocumentBuffer, TransclusionStatus};
use folio_typo::FontLibrary;
use folio_ui::PaperTheme;
use folio_ui::app::{
    FolioApp, FolioBootConfig, Message, transclusion_change_button_id,
};
use folio_ui::workspace::PaneId;
use iced::{Settings as IcedSettings, Size};
use iced_test::Simulator;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

const VIEWPORT: Size = Size::new(1280.0, 800.0);

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn ensure_tiny_skia() {
    if std::env::var_os("ICED_TEST_BACKEND").is_none() {
        // SAFETY: integration test runs single-threaded initialization before Iced simulator creation.
        unsafe { std::env::set_var("ICED_TEST_BACKEND", "tiny-skia") };
    }
}

fn boot_with_files(dir: &TempDir, cli_paths: Vec<PathBuf>) -> FolioApp {
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(folio_spell::SpellDictionary::empty()),
        personal_dict: folio_spell::PersonalDictionary::load_from_path(
            &dir.path().join("personal_dict.txt"),
        ),
        cli_paths,
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: Some(dir.path().join("citations.sqlite")),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    app
}

fn click_id(app: &mut FolioApp, id: &str) {
    ensure_tiny_skia();
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(IcedSettings::default(), VIEWPORT, app.view());
        let el = sim
            .find(iced_test::selector::id(id.to_owned()))
            .unwrap_or_else(|e| panic!("expected widget id `{id}` in view tree: {e:?}"));
        let bounds = el.bounds();
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect()
    };
    assert!(
        !msgs.is_empty(),
        "clicking `{id}` must produce at least one Message"
    );
    for m in msgs {
        let _ = app.update(m);
    }
}

#[test]
fn transclusion_resolves_off_thread_via_worker_event_with_faint_dimming_and_hover_box() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(
        &child_path,
        "# Child Heading\n\nFirst transcluded paragraph.\n\n- Included bullet",
    )
    .expect("write child");
    std::fs::write(
        &main_path,
        "Intro before transclusion.\n\n![[child.md]]\n\nFollowing paragraph after transclusion.",
    )
    .expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path.clone(), child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();

    let snap = app.inspect_ui_state();
    assert_eq!(
        snap.active_doc_transclusions,
        vec![(
            1,
            Some(Ok(vec![
                (BlockType::Heading1, "Child Heading".to_owned()),
                (BlockType::Text, "First transcluded paragraph.".to_owned()),
                (BlockType::BulletItem, "Included bullet".to_owned()),
            ]))
        )],
        "transclusion expansion must be delivered via WorkerEvent::TransclusionUpdated"
    );

    let frame = app
        .render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height)
        .expect("render frame");
    assert_eq!(frame.transclusion_rects.len(), 1);
    assert!(!frame.transclusion_rects[0].needs_attention);
    assert_eq!(frame.transclusion_rects[0].block_idx, 1);
    assert_eq!(frame.transclusion_rects[0].span_end, 4);
    let trans_rect = &frame.transclusion_rects[0];
    let after_rect = frame
        .block_rects
        .iter()
        .find(|r| r.block_idx == 4)
        .expect("following parent block rect");
    assert!(
        trans_rect.height > 100.0,
        "expanded 3-block transclusion span must measure taller than placeholder, got {}",
        trans_rect.height
    );
    assert!(
        after_rect.y >= trans_rect.y + trans_rect.height - 8.0,
        "following block (y={}) must sit cleanly below expanded transclusion (bottom={})",
        after_rect.y,
        trans_rect.y + trans_rect.height
    );

    // At rest (cursor on block 0, not hovered), no rounded box (`kind == 5`) is drawn.
    let rest_rounded = frame.quads.iter().filter(|q| q.kind == 5).count();
    assert_eq!(rest_rounded, 0, "resolved transclusion must not draw a rounded box at rest");

    // Hover the transclusion block -> draws a light rounded box (`kind == 5`).
    app.set_hovered_block_for_tests(pane_id, Some(1));
    let hovered = app
        .render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height)
        .expect("render hovered transclusion");
    let hovered_rounded = hovered.quads.iter().filter(|q| q.kind == 5).count();
    assert!(
        hovered_rounded >= 2,
        "hovering a resolved transclusion must emit fill + border rounded quads (kind == 5), got {hovered_rounded}"
    );

    // Verify very faint dimming stays subtle across all 4 themes.
    for theme in [
        PaperTheme::PaperLight,
        PaperTheme::WarmSepia,
        PaperTheme::DarkInk,
        PaperTheme::OledBlack,
    ] {
        let base = theme.palette();
        let dimmed = base.transcluded_palette();
        let dist = (0..3)
            .map(|c| (base.ink[c] - dimmed.ink[c]).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            dist > 0.03 && dist < 0.15,
            "theme {theme:?} transclusion dimming should be whisper-subtle (got max channel delta {dist})"
        );
        let (hover_border, hover_fill) = base.transclusion_box_colors(false, false);
        let (active_border, active_fill) = base.transclusion_box_colors(true, false);
        assert!(
            hover_border[3] <= 0.45 && active_border[3] <= 0.55,
            "theme {theme:?} transclusion hover/focus borders must stay quiet (got {}, {})",
            hover_border[3],
            active_border[3]
        );
        assert!(
            hover_fill[3] <= 0.02 && active_fill[3] <= 0.02,
            "theme {theme:?} transclusion hover/focus fills must stay whisper-faint (got {}, {})",
            hover_fill[3],
            active_fill[3]
        );
    }
}

#[test]
fn external_target_edits_only_propagate_on_target_save_via_writeback_and_never_dirty_parent() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Initial child text.").expect("write child");
    std::fs::write(&main_path, "Header\n\n![[child.md]]").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path.clone(), child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert!(!app.inspect_ui_state().active_doc_dirty);

    // Tab 1 is `child.md`: edit it unsaved in memory -> parent must NOT update or become dirty!
    let _ = app.update(Message::SelectTab(pane_id, 1));
    let _ = app.update(Message::InsertBlockType(pane_id, 1, BlockType::Heading2));
    app.flush_background_workers_sync();

    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    let snap_unsaved = app.inspect_ui_state();
    assert!(!snap_unsaved.active_doc_dirty);
    assert_eq!(
        snap_unsaved.active_doc_transclusions,
        vec![(1, Some(Ok(vec![(BlockType::Text, "Initial child text.".to_owned())])))],
        "unsaved external edits in target tab must NOT propagate to parent before save"
    );

    // Now SAVE `child.md` -> TransclusionWorker pushes TreeWriteback via WritebackReady,
    // updating parent WITHOUT dirtying parent!
    let _ = app.update(Message::SelectTab(pane_id, 1));
    app.save_active_document_to_path(child_path.clone())
        .expect("save child");
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();

    let snap_saved = app.inspect_ui_state();
    assert!(
        !snap_saved.active_doc_dirty,
        "external target save must NOT dirty parent"
    );
    assert_eq!(
        snap_saved.active_doc_transclusions,
        vec![(
            1,
            Some(Ok(vec![
                (BlockType::Text, "Initial child text.".to_owned()),
                (BlockType::Heading2, String::new()),
            ]))
        )],
        "saving target document must propagate materialized blocks via TreeWriteback"
    );

    // Insert a transclusion inside `child.md` and save -> parent rejects as NestedTransclusion!
    let _ = app.update(Message::SelectTab(pane_id, 1));
    let nested_target = dir.path().join("leaf.md");
    std::fs::write(&nested_target, "Leaf").expect("write leaf");
    let p = nested_target.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(p.clone()))));
    let _ = app.update(Message::InsertBlockType(pane_id, 2, BlockType::Transclusion));
    app.set_transclusion_picker_override_for_tests(None);
    app.save_active_document_to_path(child_path.clone())
        .expect("save nested child");

    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert!(!app.inspect_ui_state().active_doc_dirty);
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            1,
            Some(Err(TransclusionStatus::NestedTransclusion {
                target: "child.md".to_owned(),
            }))
        )],
        "saved target containing a transclusion must be rejected as NestedTransclusion"
    );

    // Delete inner transclusion and save -> parent recovers cleanly!
    let _ = app.update(Message::SelectTab(pane_id, 1));
    let _ = app.update(Message::BlockMenuDelete(pane_id, 2));
    app.save_active_document_to_path(child_path)
        .expect("save restored child");
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert!(
        matches!(
            app.inspect_ui_state().active_doc_transclusions.as_slice(),
            [(1, Some(Ok(_)))]
        ),
        "removing the nested transclusion and saving must restore parent expansion"
    );
}

#[test]
fn inline_editing_inside_transclusion_dirties_both_owns_undo_on_target_and_saves_both() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Original child.").expect("write child");
    std::fs::write(&main_path, "Intro.\n\n![[child.md]]\n\nOutro.").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path.clone(), child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();

    // Transcluded block is materialized directly inside main.md's tree at index 1.
    let snap0 = app.inspect_ui_state();
    assert!(!snap0.active_doc_dirty);
    assert_eq!(
        snap0.active_doc_blocks,
        vec![
            (BlockType::Text, "Intro.".to_owned()),
            (BlockType::Text, "Original child.".to_owned()),
            (BlockType::Text, "Outro.".to_owned()),
        ]
    );

    // Type inline inside block 1 (the materialized transclusion).
    app.type_in_block_at(1, "Original child.".len(), " Edited!");
    app.flush_background_workers_sync();

    // Both parent (tab 0) and target (tab 1) must be dirty, and both show the edit.
    let snap1 = app.inspect_ui_state();
    assert!(snap1.active_doc_dirty, "editing inside transclusion must dirty parent");
    assert_eq!(snap1.active_doc_blocks[1].1, "Original child. Edited!");
    assert!(
        snap1.panes[0].tabs[1].1,
        "editing inside transclusion must also dirty open target tab"
    );

    // Undo while cursor is inside transclusion undoes target's undo stack.
    let _ = app.update(Message::ContextUndo);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Original child.",
        "Ctrl+Z inside transclusion must undo the target edit"
    );

    // Redo restores the inline edit.
    let _ = app.update(Message::ContextRedo);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Original child. Edited!",
        "Redo inside transclusion must redo the target edit"
    );

    // Saving parent saves parent (collapsed back to ![[child.md]]) AND saves modified target!
    app.save_active_document_to_path(main_path.clone())
        .expect("save parent");
    app.flush_background_workers_sync();

    let saved_main = std::fs::read_to_string(&main_path).expect("read main");
    let saved_child = std::fs::read_to_string(&child_path).expect("read child");
    assert_eq!(saved_main, "Intro.\n\n![[child.md]]\n\nOutro.");
    assert_eq!(saved_child, "Original child. Edited!");
    let snap_after_save = app.inspect_ui_state();
    assert!(!snap_after_save.active_doc_dirty, "parent must be clean after save");
    assert!(
        !snap_after_save.panes[0].tabs[1].1,
        "target must also be clean after parent saved it"
    );
}

#[test]
fn document_wide_replace_all_skips_materialized_transcluded_blocks() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Child token stays.").expect("write child");
    std::fs::write(&main_path, "Parent token changes.\n\n![[child.md]]").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path, child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();

    let _ = app.update(Message::OpenSearchPanel { replace: true });
    let _ = app.update(Message::SearchQueryChanged("token".into()));
    let _ = app.update(Message::SearchReplacementChanged("REPLACED".into()));
    app.flush_background_workers_sync();
    let _ = app.update(Message::ReplaceAllSearchMatches);
    app.flush_background_workers_sync();

    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_blocks[0].1, "Parent REPLACED changes.");
    assert_eq!(
        snap.active_doc_blocks[1].1, "Child token stays.",
        "Replace All must NOT modify materialized transcluded blocks"
    );
    assert!(
        !snap.panes[0].tabs[1].1,
        "Replace All in parent must NOT dirty the target document"
    );
}

#[test]
fn closed_disk_transclusion_refreshes_externally_and_rejects_nested_files() {
    let dir = TempDir::new().expect("tempdir");
    let closed_path = dir.path().join("external.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&closed_path, "Version one on disk.").expect("write closed");
    std::fs::write(&main_path, "Top\n\n![[external.md]]").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path]);
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(1, Some(Ok(vec![(BlockType::Text, "Version one on disk.".to_owned())])))]
    );

    // Mutate external file on disk and trigger RefreshTransclusions (same path as WindowFocused).
    std::fs::write(&closed_path, "# Updated\n\nVersion two on disk.").expect("update closed");
    let _ = app.update(Message::RefreshTransclusions);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            1,
            Some(Ok(vec![
                (BlockType::Heading1, "Updated".to_owned()),
                (BlockType::Text, "Version two on disk.".to_owned()),
            ]))
        )]
    );

    // Mutate external file to contain a nested transclusion -> rejected!
    std::fs::write(&closed_path, "Now nested\n\n![[other.md]]").expect("nest closed");
    let _ = app.update(Message::RefreshTransclusions);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![(
            1,
            Some(Err(TransclusionStatus::NestedTransclusion {
                target: "external.md".to_owned(),
            }))
        )]
    );
}

#[test]
fn os_file_manager_insert_cancel_and_upper_right_change_button_work_via_simulator() {
    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("main.md");
    let first_doc = dir.path().join("first.md");
    let second_doc = dir.path().join("second.md");
    std::fs::write(&main_path, "Main paragraph.").expect("write main");
    std::fs::write(&first_doc, "First included text.").expect("write first");
    std::fs::write(&second_doc, "Second included text.").expect("write second");

    let mut app = boot_with_files(&dir, vec![main_path]);
    let pane_id: PaneId = app.workspace.focused_pane;

    // 1. Canceling OS file manager inserts nothing and does not record block-type usage.
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(|| None)));
    let _ = app.update(Message::InsertBlockType(pane_id, 1, BlockType::Transclusion));
    let after_cancel = app.inspect_ui_state();
    assert_eq!(after_cancel.active_doc_blocks.len(), 1);
    assert!(
        !after_cancel
            .persisted_settings
            .block_type_usage
            .contains_key("transclusion"),
        "canceling the OS file dialog must not record block_type_usage for transclusion"
    );

    // 2. Picking `first.md` via OS file manager inserts & expands it.
    let p1 = first_doc.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(p1.clone()))));
    let _ = app.update(Message::InsertBlockType(pane_id, 1, BlockType::Transclusion));
    app.set_transclusion_picker_override_for_tests(None);
    app.flush_background_workers_sync();

    let snap1 = app.inspect_ui_state();
    assert_eq!(
        snap1.active_doc_blocks[1],
        (BlockType::Text, "First included text.".to_owned())
    );
    let inserted_block_id = snap1.active_doc_block_ids[1];
    assert_eq!(
        snap1.active_doc_transclusions,
        vec![(1, Some(Ok(vec![(BlockType::Text, "First included text.".to_owned())])))]
    );

    // 3. Render pane, click upper-right "Change…" button via Iced simulator, choose `second.md`.
    let _ = app.render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height);
    let p2 = second_doc.clone();
    app.set_transclusion_picker_override_for_tests(Some(Arc::new(move || Some(p2.clone()))));
    let btn_id = transclusion_change_button_id(1);
    click_id(&mut app, &btn_id);
    app.set_transclusion_picker_override_for_tests(None);
    app.flush_background_workers_sync();

    let snap2 = app.inspect_ui_state();
    assert_eq!(
        snap2.active_doc_blocks[1],
        (BlockType::Text, "Second included text.".to_owned())
    );
    assert_eq!(
        snap2.active_doc_block_ids[1], inserted_block_id,
        "replacing a transclusion target must preserve BlockId continuity"
    );
    assert_eq!(
        snap2.active_doc_transclusions,
        vec![(1, Some(Ok(vec![(BlockType::Text, "Second included text.".to_owned())])))]
    );
}

#[test]
fn unconfigured_missing_and_self_transclusions_render_status_boxes_and_buffer_stays_pure() {
    let dir = TempDir::new().expect("tempdir");
    let main_path = dir.path().join("self_doc.md");
    std::fs::write(&main_path, "![[]]\n\n![[missing.md]]\n\n![[self_doc.md]]")
        .expect("write self_doc");

    let mut app = boot_with_files(&dir, vec![main_path]);
    let pane_id = app.workspace.focused_pane;
    assert_eq!(
        app.inspect_ui_state().active_doc_transclusions,
        vec![
            (0, Some(Err(TransclusionStatus::Unconfigured))),
            (
                1,
                Some(Err(TransclusionStatus::Missing {
                    target: "missing.md".to_owned(),
                }))
            ),
            (
                2,
                Some(Err(TransclusionStatus::NestedTransclusion {
                    target: "self_doc.md".to_owned(),
                }))
            ),
        ]
    );

    let frame = app
        .render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height)
        .expect("render status frame");
    assert_eq!(frame.transclusion_rects.len(), 3);
    assert!(frame.transclusion_rects.iter().all(|r| r.needs_attention));
    assert!(frame.quads.iter().filter(|q| q.kind == 5).count() >= 6);

    // Pure value-type check on DocumentBuffer.
    let doc = DocumentBuffer::from_blocks(vec![BlockData::transclusion("sub.md")]);
    let mut doc_clone = doc.clone();
    let _ = doc_clone.set_transclusion_block(0, "other.md".into(), DocPos::ZERO);
    assert_eq!(doc.block(0).data, BlockData::transclusion("sub.md"));
    assert_eq!(doc_clone.block(0).data, BlockData::transclusion("other.md"));
}

#[test]
fn dragging_blocks_within_transclusion_reorders_target_and_marks_outside_drop_invalid() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Alpha\n\nBeta\n\nGamma").expect("write child");
    std::fs::write(&main_path, "Intro\n\n![[child.md]]\n\nOutro").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path.clone(), child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    // Parent blocks: 0=Intro, 1=Alpha, 2=Beta, 3=Gamma, 4=Outro (transclusion span = 1..4)

    // Hovering a single transcluded block at gap 0 (outside span 1..=4) is INVALID and cancels on release.
    app.hover_block_drag_at_gap_in_active_pane(&[1], 0);
    assert_eq!(
        app.active_block_drag_drop_invalid_for_tests(),
        Some(true),
        "dragging a transcluded block to gap 0 outside 1..=4 must be marked invalid"
    );
    let _ = app.update(Message::BlockDragRelease);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Intro".into()),
            (BlockType::Text, "Alpha".into()),
            (BlockType::Text, "Beta".into()),
            (BlockType::Text, "Gamma".into()),
            (BlockType::Text, "Outro".into()),
        ]
    );
    assert!(
        !app.inspect_ui_state().active_doc_dirty,
        "releasing an invalid drag must not dirty parent"
    );

    // Dragging block 1 (Alpha) to gap 4 (contiguous end of span 1..=4) reorders inside child.md!
    app.hover_block_drag_at_gap_in_active_pane(&[1], 4);
    assert_eq!(
        app.active_block_drag_drop_invalid_for_tests(),
        Some(false),
        "gap 4 (span.end) is contiguous with transclusion 1..4 and must be valid"
    );
    let _ = app.update(Message::BlockDragRelease);
    app.flush_background_workers_sync();

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Intro".into()),
            (BlockType::Text, "Beta".into()),
            (BlockType::Text, "Gamma".into()),
            (BlockType::Text, "Alpha".into()),
            (BlockType::Text, "Outro".into()),
        ],
        "moving block 1 to gap 4 must reorder target blocks inside transclusion"
    );
    assert!(app.inspect_ui_state().active_doc_dirty);

    // Verify child.md open tab reflects the reordered blocks and is dirty.
    let _ = app.update(Message::SelectTab(pane_id, 1));
    let child_snap = app.inspect_ui_state();
    assert!(child_snap.active_doc_dirty);
    assert_eq!(
        child_snap.active_doc_blocks,
        vec![
            (BlockType::Text, "Beta".into()),
            (BlockType::Text, "Gamma".into()),
            (BlockType::Text, "Alpha".into()),
        ]
    );

    // Switch back to main.md and drag a parent block (Intro at 0) into interior gap 2 -> invalid!
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.hover_block_drag_at_gap_in_active_pane(&[0], 2);
    assert_eq!(
        app.active_block_drag_drop_invalid_for_tests(),
        Some(true),
        "dragging a parent block into an interior gap of a transclusion must be marked invalid"
    );
    let _ = app.update(Message::BlockDragRelease);

    // Selecting ALL blocks of the transclusion (1, 2, 3) and dragging to gap 0 moves the whole transclusion!
    app.hover_block_drag_at_gap_in_active_pane(&[1, 2, 3], 0);
    assert_eq!(
        app.active_block_drag_drop_invalid_for_tests(),
        Some(false),
        "dragging the entire transclusion span to gap 0 must be valid"
    );
    let _ = app.update(Message::BlockDragRelease);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Beta".into()),
            (BlockType::Text, "Gamma".into()),
            (BlockType::Text, "Alpha".into()),
            (BlockType::Text, "Intro".into()),
            (BlockType::Text, "Outro".into()),
        ]
    );
}

#[test]
fn selecting_multiple_blocks_inside_transclusion_deletes_target_blocks_while_full_span_deletes_transclusion() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "One\n\nTwo\n\nThree\n\nFour").expect("write child");
    std::fs::write(&main_path, "Before\n\n![[child.md]]\n\nAfter").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path.clone(), child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    // Parent blocks: 0=Before, 1=One, 2=Two, 3=Three, 4=Four, 5=After (span = 1..5)

    // Select a strict subset [2, 3] (Two, Three) and press DeleteSelectedBlocks -> deletes in child.md!
    app.select_blocks_in_active_pane(&[2, 3]);
    let _ = app.update(Message::DeleteSelectedBlocks);
    app.flush_background_workers_sync();

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Before".into()),
            (BlockType::Text, "One".into()),
            (BlockType::Text, "Four".into()),
            (BlockType::Text, "After".into()),
        ],
        "deleting a subset of selected blocks in a transclusion must delete only those target blocks"
    );
    assert!(app.inspect_ui_state().active_doc_dirty);

    // Confirm child.md tab updated and owns the undo entry.
    let _ = app.update(Message::SelectTab(pane_id, 1));
    assert!(app.inspect_ui_state().active_doc_dirty);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "One".into()),
            (BlockType::Text, "Four".into()),
        ]
    );

    // Switch back to main.md, save parent -> writes modified child.md to disk!
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.save_active_document_to_path(main_path.clone())
        .expect("save parent");
    app.flush_background_workers_sync();
    assert_eq!(
        std::fs::read_to_string(&child_path).expect("read child"),
        "One\n\nFour"
    );

    // Select ALL remaining blocks of the transclusion ([1, 2]) and press DeleteSelectedBlocks ->
    // removes the transclusion from parent without emptying child.md!
    app.select_blocks_in_active_pane(&[1, 2]);
    let _ = app.update(Message::DeleteSelectedBlocks);
    app.flush_background_workers_sync();

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Before".into()),
            (BlockType::Text, "After".into()),
        ],
        "deleting all blocks of a transclusion span must remove the transclusion from parent"
    );
    let _ = app.update(Message::SelectTab(pane_id, 1));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "One".into()),
            (BlockType::Text, "Four".into()),
        ],
        "removing the transclusion from parent must leave child.md intact"
    );
}

#[test]
fn keyboard_backspace_on_selected_blocks_and_block_menu_ops_inside_transclusion_edit_target() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "First\n\nSecond\n\nThird").expect("write child");
    std::fs::write(&main_path, "Top\n\n![[child.md]]").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path.clone(), child_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    // Parent blocks: 0=Top, 1=First, 2=Second, 3=Third (span = 1..4)

    // Convert block 2 (Second) to Heading2 via BlockMenuConvert -> updates child.md!
    let _ = app.update(Message::BlockMenuConvert(pane_id, 2, BlockType::Heading2));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2],
        (BlockType::Heading2, "Second".into())
    );

    // Duplicate block 1 (First) via BlockMenuDuplicate -> duplicates inside child.md!
    let _ = app.update(Message::BlockMenuDuplicate(pane_id, 1));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Top".into()),
            (BlockType::Text, "First".into()),
            (BlockType::Text, "First".into()),
            (BlockType::Heading2, "Second".into()),
            (BlockType::Text, "Third".into()),
        ]
    );

    // Select [2, 3] and send Backspace keystroke through the real Message::Document(KeyStroke)
    // pipeline -> deletes those two blocks from child.md instead of deleting the whole transclusion!
    app.select_blocks_in_active_pane(&[2, 3]);
    let backspace = folio_core::KeyStroke::new(
        folio_core::Key::Backspace,
        folio_core::Modifiers::default(),
    );
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::KeyStroke {
            pane_id: pane_id.0,
            stroke: backspace,
            external_clipboard: None,
        },
    ));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Top".into()),
            (BlockType::Text, "First".into()),
            (BlockType::Text, "Third".into()),
        ]
    );
}

#[test]
fn parent_undo_and_redo_interleave_chronologically_with_transcluded_child_edits() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Child A\n\nChild B").expect("write child");
    std::fs::write(&main_path, "Parent Top\n\n![[child.md]]\n\nParent Bottom").expect("write main");

    // Open ONLY main.md (child.md stays a background target) to also verify post-save undo!
    let mut app = boot_with_files(&dir, vec![main_path.clone()]);
    let pane_id = app.workspace.focused_pane;
    app.flush_background_workers_sync();
    // Blocks: 0="Parent Top", 1="Child A", 2="Child B", 3="Parent Bottom"

    // Edit 1: parent block 0
    app.type_in_block_at(0, "Parent Top".len(), " 1");
    // Edit 2: transcluded block 1 ("Child A" -> "Child A 2")
    app.type_in_block_at(1, "Child A".len(), " 2");
    // Edit 3: drag transcluded block 1 to gap 3 ("Child B", "Child A 2")
    app.drag_blocks_to_gap_in_active_pane(&[1], 3);
    // Edit 4: parent block 3 ("Parent Bottom" -> "Parent Bottom 4")
    app.type_in_block_at(3, "Parent Bottom".len(), " 4");
    app.flush_background_workers_sync();

    // Save parent (and child) — undo history for both parent and background child must survive save!
    app.save_active_document_to_path(main_path.clone())
        .expect("save parent");
    app.flush_background_workers_sync();
    assert_eq!(
        std::fs::read_to_string(&child_path).expect("read saved child"),
        "Child B\n\nChild A 2"
    );

    // Cursor is on parent block 3 (OUTSIDE transclusion).
    // Press Ctrl+Z four times via real KeyStroke and verify exact reverse chronological order!
    let ctrl_z = folio_core::KeyStroke::new(
        folio_core::Key::Char('z'),
        folio_core::Modifiers::CTRL,
    );
    let ctrl_shift_z = folio_core::KeyStroke::new(
        folio_core::Key::Char('z'),
        folio_core::Modifiers::CTRL.with_shift(true),
    );
    let send_key = |app: &mut FolioApp, stroke: folio_core::KeyStroke| {
        let _ = app.update(Message::Document(
            folio_ui::doc_widget::DocumentSignal::KeyStroke {
                pane_id: pane_id.0,
                stroke,
                external_clipboard: None,
            },
        ));
        app.flush_background_workers_sync();
    };

    // Undo #1 -> reverts Edit 4 (parent block 3)
    send_key(&mut app, ctrl_z);
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "Parent Bottom");

    // Undo #2 (cursor still outside transclusion!) -> reverts Edit 3 (child drag reorder)
    send_key(&mut app, ctrl_z);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Parent Top 1".into()),
            (BlockType::Text, "Child A 2".into()),
            (BlockType::Text, "Child B".into()),
            (BlockType::Text, "Parent Bottom".into()),
        ],
        "parent Undo #2 must undo the transcluded drag reorder even when cursor is in parent"
    );

    // Undo #3 -> reverts Edit 2 (child text edit)
    send_key(&mut app, ctrl_z);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Parent Top 1".into()),
            (BlockType::Text, "Child A".into()),
            (BlockType::Text, "Child B".into()),
            (BlockType::Text, "Parent Bottom".into()),
        ],
        "parent Undo #3 must undo the transcluded text edit"
    );

    // Undo #4 (cursor is now inside transclusion!) -> reverts Edit 1 (parent block 0)
    send_key(&mut app, ctrl_z);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Parent Top".into()),
            (BlockType::Text, "Child A".into()),
            (BlockType::Text, "Child B".into()),
            (BlockType::Text, "Parent Bottom".into()),
        ],
        "parent Undo #4 must undo parent block 0 even when cursor sits inside transclusion"
    );

    // Redo all 4 edits in exact forward order using Ctrl+Shift+Z and ContextRedo!
    send_key(&mut app, ctrl_shift_z);
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "Parent Top 1");

    let _ = app.update(Message::ContextRedo);
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].1, "Child A 2");

    send_key(&mut app, ctrl_shift_z);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1..3],
        [
            (BlockType::Text, "Child B".into()),
            (BlockType::Text, "Child A 2".into()),
        ]
    );

    let _ = app.update(Message::ContextRedo);
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "Parent Bottom 4");
}

#[test]
fn selection_inside_resolved_transclusion_emits_visible_highlight_quads() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Selectable transcluded prose.").expect("write child");
    std::fs::write(&main_path, "Header.\n\n![[child.md]]\n").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path]);
    let pane_id = app.workspace.focused_pane;
    app.flush_background_workers_sync();

    let sel_color = PaperTheme::PaperLight.palette().selection;
    let is_selection_quad = |q: &folio_ui::render_list::GpuQuad| {
        q.kind == 0
            && (0..4).all(|c| (q.fg_color[c] - sel_color[c]).abs() < 0.01)
    };

    // No selection -> zero selection highlight quads.
    let frame_none = app
        .render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height)
        .expect("frame without selection");
    assert_eq!(frame_none.quads.iter().filter(|q| is_selection_quad(q)).count(), 0);

    // Select "transcluded" inside materialized block 1 -> must emit selection highlight quad(s).
    app.set_active_cursor_and_mark(DocPos::new(1, 22), Some(DocPos::new(1, 11)));
    let frame_sel = app
        .render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height)
        .expect("frame with transclusion selection");
    let sel_count = frame_sel.quads.iter().filter(|q| is_selection_quad(q)).count();
    assert!(
        sel_count > 0,
        "selecting text inside a resolved transclusion must emit selection highlight quads"
    );
}

#[test]
fn discarding_parent_with_unsaved_transclusion_edits_prunes_background_target() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Clean disk child.").expect("write child");
    std::fs::write(&main_path, "Parent.\n\n![[child.md]]\n").expect("write main");

    // Open ONLY main.md so child.md lives only in `transclusion_targets`.
    let mut app = boot_with_files(&dir, vec![main_path]);
    let pane_id = app.workspace.focused_pane;
    app.flush_background_workers_sync();

    app.type_in_block_at(1, "Clean disk child.".len(), " Unsaved draft!");
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Clean disk child. Unsaved draft!"
    );

    // Open a sibling tab so main.md is closable, then close main.md and discard unsaved changes.
    let _ = app.update(Message::NewTabInPane(pane_id));
    let _ = app.update(Message::CloseTab(pane_id, 0));
    assert!(
        !app.unsaved_changes_dialog_docs().is_empty(),
        "closing dirty parent tab must prompt unsaved changes dialog"
    );
    let _ = app.update(Message::UnsavedDialog(
        folio_ui::app::UnsavedDialogAction::Discard,
    ));
    app.flush_background_workers_sync();

    // Opening child.md directly now must read the clean disk file, not the discarded edit.
    let _ = app.open_file_in_focused_pane(child_path);
    app.flush_background_workers_sync();
    assert!(!app.inspect_ui_state().active_doc_dirty);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Clean disk child.".to_owned())]
    );
}

#[test]
fn selection_toolbar_context_cut_ime_unicode_and_kill_ring_route_into_transclusion() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "Hello world here.").expect("write child");
    std::fs::write(&main_path, "Intro.\n\n![[child.md]]\n\nOutro.").expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path, child_path]);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();

    // 1. Selection toolbar Bold toggle on "world" (bytes 6..11 in block 1).
    app.set_active_cursor_and_mark(DocPos::new(1, 11), Some(DocPos::new(1, 6)));
    let _ = app.update(Message::SelectionFormat(
        folio_ui::app::SelectionFormatAction::Toggle(folio_core::InlineFormatKind::Bold),
    ));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Hello **world** here."
    );
    // Selection stays active on the formatted text.
    assert!(app.active_tab_cursor_and_mark().and_then(|(_, m)| m).is_some());

    // 2. ContextCut cuts selected inner text ("world") from target and pushes to parent kill ring.
    let _ = app.update(Message::ContextCut);
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].1, "Hello **** here.");
    assert_eq!(
        app.active_tab_kill_ring().first().map(String::as_str),
        Some("world")
    );

    // 3. IME Commit inserts into target document.
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::Ime {
            pane_id: pane_id.0,
            event: folio_ui::doc_widget::DocumentImeEvent::Commit("日本語".into()),
        },
    ));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Hello **日本語** here."
    );

    // 4. Unicode picker Pick inserts glyph into target document.
    let _ = app.update(Message::UnicodePicker(
        folio_ui::unicode_picker::UnicodePickerAction::Open,
    ));
    let _ = app.update(Message::UnicodePicker(
        folio_ui::unicode_picker::UnicodePickerAction::Pick("—".into()),
    ));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Hello **日本語—** here."
    );

    // 5. KillRingPick yanks "world" back into target document.
    let _ = app.update(Message::Document(
        folio_ui::doc_widget::DocumentSignal::AppCommand {
            pane_id: pane_id.0,
            command: folio_core::EditorCommand::BrowseKillRing,
        },
    ));
    let _ = app.update(Message::KillRingPick(0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Hello **日本語—world** here."
    );

    // 6. Cross-boundary selection (block 0 to interior block 1) shows clear toast and does not corrupt.
    app.set_active_cursor_and_mark(DocPos::new(1, 5), Some(DocPos::new(0, 2)));
    let _ = app.update(Message::ContextCut);
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().status_toast,
        "Cannot edit across a transclusion boundary"
    );
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "Intro.");
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Hello **日本語—world** here."
    );

    // Confirm target tab (tab 1) holds all routed edits and invariants pass!
    app.check_internal_invariants();
    let _ = app.update(Message::SelectTab(pane_id, 1));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Hello **日本語—world** here."
    );
}

#[test]
fn inserting_document_metadata_ignores_headings_inside_transclusion() {
    let dir = TempDir::new().expect("tempdir");
    let child_path = dir.path().join("child.md");
    let main_path = dir.path().join("main.md");
    std::fs::write(&child_path, "# Child Heading\n\nTranscluded body.\n").expect("write child");
    std::fs::write(&main_path, "![[child.md]]\n\n# Parent Heading\n\nParent body.\n")
        .expect("write main");

    let mut app = boot_with_files(&dir, vec![main_path]);
    let pane_id = app.workspace.focused_pane;
    app.flush_background_workers_sync();

    let _ = app.update(Message::InsertBlockType(
        pane_id,
        0,
        BlockType::DocumentMetadata,
    ));
    let (meta_idx, _, meta) = app
        .active_doc_metadata_snapshot()
        .expect("singleton DocumentMetadata block must be inserted");
    assert_eq!(meta_idx, 0);
    assert_eq!(
        meta.title, "Parent Heading",
        "inferred document title must come from the parent document's own heading, never a transcluded child heading"
    );
    app.check_internal_invariants();
}
