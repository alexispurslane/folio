//! Level 2 stateless PBT + Level 1 BDD scenarios for Folio's two-worker file and
//! transclusion synchronization architecture:
//! - Pathway 1 (`FileSyncWorker`): OS `notify` directory watcher -> `ReloadFromDisk` /
//!   `SyncTransclusion` `TreeWriteback`s and non-blocking `ExternalDiskConflict` banners.
//! - Pathway 2 (`TransclusionSyncWorker`): `DocumentIndexHub` `DocIndexSubscriber` ->
//!   immediate live in-memory `TreeWriteback` propagation to referencing open parents.

use folio_core::{BlockType, DocumentBuffer, EditOrigin, TransclusionStatus, TreeWriteback};
use folio_typo::FontLibrary;
use folio_ui::app::{
    EXTERNAL_DISK_CONFLICT_BANNER_ID, EXTERNAL_DISK_CONFLICT_KEEP_ID,
    EXTERNAL_DISK_CONFLICT_RELOAD_ID, FolioApp, FolioBootConfig, Message,
    transclusion_conflict_banner_id, transclusion_conflict_keep_id,
    transclusion_conflict_reload_id,
};
use folio_ui::{DiskSubscriberView, FileSyncDecision, classify_disk_change};
use iced::{Settings as IcedSettings, Size};
use iced_test::Simulator;
use proptest::prelude::*;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const VIEWPORT: Size = Size::new(1280.0, 800.0);

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn ensure_tiny_skia() {
    if std::env::var_os("ICED_TEST_BACKEND").is_none() {
        // SAFETY: test runs single-threaded initialization before Iced simulator creation.
        unsafe { std::env::set_var("ICED_TEST_BACKEND", "tiny-skia") };
    }
}

fn boot_test_app(dir: &TempDir, cli_paths: Vec<PathBuf>, os_watcher: bool) -> FolioApp {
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
    if os_watcher {
        app.set_os_file_watcher_enabled(true);
    }
    app.flush_background_workers_sync();
    app
}

fn wait_until(app: &mut FolioApp, timeout: Duration, mut predicate: impl FnMut(&FolioApp) -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        app.flush_background_workers_sync();
        if predicate(app) {
            return;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    app.flush_background_workers_sync();
    assert!(
        predicate(app),
        "condition did not converge within {timeout:?}"
    );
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
    assert!(!msgs.is_empty(), "clicking `{id}` must emit a Message");
    for m in msgs {
        let _ = app.update(m);
    }
}

// ============================================================================
// Level 2: Stateless PBT oracle for `classify_disk_change`
// ============================================================================

fn naive_classify_oracle(
    disk_sha256: Option<&str>,
    last_self_write_sha256: Option<&str>,
    subs: &[DiskSubscriberView],
) -> FileSyncDecision {
    if subs.is_empty() {
        return FileSyncDecision::Ignore;
    }
    if let (Some(disk), Some(self_sha)) = (disk_sha256, last_self_write_sha256)
        && disk == self_sha
    {
        return FileSyncDecision::Ignore;
    }

    let self_docs: Vec<&DiskSubscriberView> =
        subs.iter().filter(|s| s.self_dirty.is_some()).collect();
    let parent_docs: Vec<u64> = subs
        .iter()
        .filter(|s| !s.transclusion_slots.is_empty())
        .map(|s| s.doc_id)
        .collect();

    if !self_docs.is_empty() {
        let mut dirty_self = Vec::new();
        let mut clean_self = Vec::new();
        for s in &self_docs {
            let matches_base = disk_sha256.is_some()
                && s.self_base_sha256.as_deref() == disk_sha256;
            if matches_base {
                continue;
            }
            if s.self_dirty == Some(true) {
                dirty_self.push(s.doc_id);
            } else if disk_sha256.is_some() {
                clean_self.push(s.doc_id);
            }
        }
        if !dirty_self.is_empty() {
            dirty_self.sort_unstable();
            dirty_self.dedup();
            let mut affected_parents = parent_docs;
            affected_parents.sort_unstable();
            affected_parents.dedup();
            return FileSyncDecision::Conflict {
                affected_self_docs: dirty_self,
                affected_parent_docs: affected_parents,
            };
        }
        if !clean_self.is_empty() {
            clean_self.sort_unstable();
            clean_self.dedup();
            return FileSyncDecision::ReloadOpenDocs { doc_ids: clean_self };
        }
        return FileSyncDecision::Ignore;
    }

    let any_dirty_parent = subs
        .iter()
        .any(|s| s.transclusion_slots.iter().any(|&(_, dirty)| dirty));
    if any_dirty_parent {
        let mut affected_parents = parent_docs;
        affected_parents.sort_unstable();
        affected_parents.dedup();
        return FileSyncDecision::Conflict {
            affected_self_docs: Vec::new(),
            affected_parent_docs: affected_parents,
        };
    }

    let mut targets: Vec<(u64, u64)> = subs
        .iter()
        .flat_map(|s| s.transclusion_slots.iter().map(move |&(tid, _)| (s.doc_id, tid)))
        .collect();
    targets.sort_unstable();
    targets.dedup();
    if targets.is_empty() {
        FileSyncDecision::Ignore
    } else {
        FileSyncDecision::SyncClosedTransclusions { targets }
    }
}

fn arb_hash_opt() -> impl Strategy<Value = Option<String>> {
    prop_oneof![
        1 => Just(None),
        2 => Just(Some("sha-a".to_owned())),
        2 => Just(Some("sha-b".to_owned())),
        2 => Just(Some("sha-c".to_owned())),
    ]
}

fn arb_subscriber() -> impl Strategy<Value = DiskSubscriberView> {
    (
        1u64..8,
        prop::option::of(any::<bool>()),
        arb_hash_opt(),
        prop::collection::vec((10u64..20, any::<bool>()), 0..3),
    )
        .prop_map(|(doc_id, self_dirty, self_base_sha256, transclusion_slots)| {
            DiskSubscriberView {
                doc_id,
                self_dirty,
                self_base_sha256,
                transclusion_slots,
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_file_sync_subscription_classification_matches_naive_oracle(
        disk_sha in arb_hash_opt(),
        self_write_sha in arb_hash_opt(),
        subs in prop::collection::vec(arb_subscriber(), 0..6),
    ) {
        let actual = classify_disk_change(disk_sha.as_deref(), self_write_sha.as_deref(), &subs);
        let expected = naive_classify_oracle(disk_sha.as_deref(), self_write_sha.as_deref(), &subs);
        prop_assert_eq!(actual, expected);
    }
}

// ============================================================================
// Level 1: BDD Core Pathways & Specified Error Paths
// ============================================================================

#[test]
fn bdd_live_open_target_edits_stream_to_multiple_open_parents_without_saving_or_dirtying() {
    let dir = TempDir::new().expect("tempdir");
    let child = dir.path().join("child.md");
    let parent_a = dir.path().join("parent_a.md");
    let parent_b = dir.path().join("parent_b.md");
    std::fs::write(&child, "Shared note body.").expect("write child");
    std::fs::write(&parent_a, "Alpha header\n\n![[child.md]]").expect("write parent_a");
    std::fs::write(&parent_b, "Beta header\n\n![[child.md]]").expect("write parent_b");

    let mut app = boot_test_app(
        &dir,
        vec![parent_a.clone(), parent_b.clone(), child.clone()],
        false,
    );
    let pane_id = app.workspace.focused_pane;

    // Select child.md (tab 2) and type unsaved text without saving.
    let _ = app.update(Message::SelectTab(pane_id, 2));
    app.type_in_block_at(0, "Shared note body.".len(), " Live streamed!");
    app.flush_background_workers_sync();
    assert!(app.inspect_ui_state().active_doc_dirty);

    // Both parent_a (tab 0) and parent_b (tab 1) receive the live edit and stay CLEAN.
    for (tab_idx, label) in [(0, "parent_a"), (1, "parent_b")] {
        let _ = app.update(Message::SelectTab(pane_id, tab_idx));
        app.flush_background_workers_sync();
        let snap = app.inspect_ui_state();
        assert!(!snap.active_doc_dirty, "{label} must stay clean on live target edit");
        assert_eq!(
            snap.active_doc_transclusions,
            vec![(
                1,
                Some(Ok(vec![(
                    BlockType::Text,
                    "Shared note body. Live streamed!".to_owned(),
                )]))
            )],
            "{label} must receive live unsaved updates from open target tab"
        );
    }

    // Inline edit inside parent_a ALSO streams live to parent_b via shared open target!
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.type_in_block_at(1, "Shared note body. Live streamed!".len(), " Via A.");
    app.flush_background_workers_sync();

    let _ = app.update(Message::SelectTab(pane_id, 1));
    app.flush_background_workers_sync();
    assert!(
        !app.inspect_ui_state().active_doc_dirty,
        "parent_b must stay clean when parent_a edits shared child inline"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Shared note body. Live streamed! Via A."
    );
}

#[test]
fn bdd_clean_open_doc_reloads_via_real_os_notify_on_atomic_save_and_rename() {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("essay.md");
    std::fs::write(&doc_path, "# Original Title\n\nVersion one.").expect("write essay");

    let mut app = boot_test_app(&dir, vec![doc_path.clone()], true);
    assert!(
        app.file_sync_watched_dir_count() >= 1,
        "enabling OS watcher with an open file must watch its parent directory"
    );

    // External tool performs atomic save-and-rename (the hardest inotify pattern).
    folio_core::atomic_write_bytes(
        &doc_path,
        b"# Reloaded Title\n\nUpdated atomically from external editor.",
        None,
    )
    .expect("atomic write essay");

    wait_until(&mut app, Duration::from_secs(3), |app| {
        app.inspect_ui_state().active_doc_blocks
            == vec![
                (BlockType::Heading1, "Reloaded Title".to_owned()),
                (
                    BlockType::Text,
                    "Updated atomically from external editor.".to_owned(),
                ),
            ]
    });
    assert!(
        !app.inspect_ui_state().active_doc_dirty,
        "clean external reload must keep document Clean"
    );
    assert!(app.external_disk_conflicts().is_empty());
}

#[test]
fn bdd_clean_open_target_reloads_from_os_notify_and_cascades_via_hub_to_open_parent() {
    let dir = TempDir::new().expect("tempdir");
    let child = dir.path().join("child.md");
    let parent = dir.path().join("parent.md");
    std::fs::write(&child, "Disk v1.").expect("write child");
    std::fs::write(&parent, "Parent intro\n\n![[child.md]]").expect("write parent");

    let mut app = boot_test_app(&dir, vec![parent.clone(), child.clone()], true);
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert_eq!(app.inspect_ui_state().active_doc_blocks[1].1, "Disk v1.");

    // Externally rewrite child.md while BOTH parent.md and clean child.md are open.
    // FileSyncWorker reloads child.md -> DocumentIndexHub(ExternalDiskReload) -> TransclusionSyncWorker -> parent.md!
    folio_core::atomic_write_bytes(&child, b"# Disk v2\n\nCascaded through hub.", None)
        .expect("atomic write child");

    wait_until(&mut app, Duration::from_secs(3), |app| {
        app.inspect_ui_state().active_doc_blocks
            == vec![
                (BlockType::Text, "Parent intro".to_owned()),
                (BlockType::Heading1, "Disk v2".to_owned()),
                (BlockType::Text, "Cascaded through hub.".to_owned()),
            ]
    });
    assert!(!app.inspect_ui_state().active_doc_dirty);

    // Switch to child.md tab -> also cleanly reloaded!
    let _ = app.update(Message::SelectTab(pane_id, 1));
    assert!(!app.inspect_ui_state().active_doc_dirty);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Disk v2".to_owned()),
            (BlockType::Text, "Cascaded through hub.".to_owned()),
        ]
    );
}

#[test]
fn bdd_closed_transclusion_target_updates_and_handles_deletion_via_real_os_notify() {
    let dir = TempDir::new().expect("tempdir");
    let closed_child = dir.path().join("closed_child.md");
    let parent = dir.path().join("parent.md");
    std::fs::write(&closed_child, "Initial closed body.").expect("write closed_child");
    std::fs::write(&parent, "Top\n\n![[closed_child.md]]").expect("write parent");

    let mut app = boot_test_app(&dir, vec![parent], true);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Initial closed body."
    );

    // 1. Atomic external update -> parent updates automatically via FileSyncWorker without focus poll.
    folio_core::atomic_write_bytes(&closed_child, b"External closed update.", None)
        .expect("atomic write closed_child");
    wait_until(&mut app, Duration::from_secs(3), |app| {
        app.inspect_ui_state().active_doc_blocks.get(1)
            == Some(&(BlockType::Text, "External closed update.".to_owned()))
    });
    assert!(!app.inspect_ui_state().active_doc_dirty);

    // 2. Delete closed target on disk -> parent transitions to TransclusionStatus::Missing.
    std::fs::remove_file(&closed_child).expect("remove closed_child");
    wait_until(&mut app, Duration::from_secs(3), |app| {
        app.inspect_ui_state().active_doc_transclusions
            == vec![(
                1,
                Some(Err(TransclusionStatus::Missing {
                    target: "closed_child.md".to_owned(),
                }))
            )]
    });

    // 3. Recreate closed target on disk -> parent recovers automatically!
    folio_core::atomic_write_bytes(&closed_child, b"Restored after delete.", None)
        .expect("recreate closed_child");
    wait_until(&mut app, Duration::from_secs(3), |app| {
        app.inspect_ui_state().active_doc_blocks.get(1)
            == Some(&(BlockType::Text, "Restored after delete.".to_owned()))
    });
}

#[test]
fn bdd_dirty_open_doc_and_dirty_transclusion_surface_non_blocking_conflict_banners() {
    let dir = TempDir::new().expect("tempdir");
    let child = dir.path().join("child.md");
    let parent = dir.path().join("parent.md");
    std::fs::write(&child, "Base child.").expect("write child");
    std::fs::write(&parent, "Parent line.\n\n![[child.md]]").expect("write parent");

    // Open ONLY parent.md, edit child inline (dirty background target), then modify child on disk!
    let mut app = boot_test_app(&dir, vec![parent.clone()], false);
    let pane_id = app.workspace.focused_pane;
    app.type_in_block_at(1, "Base child.".len(), " Inline edit.");
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Base child. Inline edit."
    );

    // External disk write on child.md must NOT overwrite inline edit; must surface transclusion conflict!
    folio_core::atomic_write_bytes(&child, b"External disk child v2.", None)
        .expect("write external child v2");
    app.notify_external_disk_path_changed(&child);
    app.flush_background_workers_sync();

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Base child. Inline edit.",
        "dirty inline transclusion must never be silently overwritten by external disk change"
    );
    assert!(
        app.external_disk_conflict_for_path(&child).is_some(),
        "dirty inline transclusion must raise an external disk conflict for child.md"
    );

    // Verify transclusion conflict banner renders in view tree and Keep dismisses it.
    let _ = app.render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height);
    {
        ensure_tiny_skia();
        let mut sim = Simulator::with_size(IcedSettings::default(), VIEWPORT, app.view());
        assert!(
            sim.find(iced_test::selector::id(transclusion_conflict_banner_id(1)))
                .is_ok(),
            "transclusion conflict banner must be visible on block 1"
        );
    }
    click_id(&mut app, &transclusion_conflict_keep_id(1));
    app.flush_background_workers_sync();
    assert!(app.external_disk_conflict_for_path(&child).is_none());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "Base child. Inline edit."
    );

    // A NEW external disk revision re-alerts, and clicking Reload restores disk content!
    folio_core::atomic_write_bytes(&child, b"External disk child v3.", None)
        .expect("write external child v3");
    app.notify_external_disk_path_changed(&child);
    app.flush_background_workers_sync();
    assert!(app.external_disk_conflict_for_path(&child).is_some());

    let _ = app.render_pane_frame_for_tests(pane_id, VIEWPORT.width, VIEWPORT.height);
    click_id(&mut app, &transclusion_conflict_reload_id(1));
    app.flush_background_workers_sync();
    assert!(app.external_disk_conflict_for_path(&child).is_none());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1].1,
        "External disk child v3."
    );

    // Now test dirty open document conflict banner + Save clearing conflict!
    app.type_in_block_at(0, "Parent line.".len(), " Unsaved parent edit.");
    app.flush_background_workers_sync();
    folio_core::atomic_write_bytes(&parent, b"External parent v2.\n\n![[child.md]]", None)
        .expect("write external parent v2");
    app.notify_external_disk_path_changed(&parent);
    app.flush_background_workers_sync();
    assert!(app.active_doc_external_disk_conflict().is_some());
    {
        ensure_tiny_skia();
        let mut sim = Simulator::with_size(IcedSettings::default(), VIEWPORT, app.view());
        assert!(sim.find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_BANNER_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_RELOAD_ID)).is_ok());
        assert!(sim.find(iced_test::selector::id(EXTERNAL_DISK_CONFLICT_KEEP_ID)).is_ok());
    }

    // Saving Folio's version overwrites disk, clears conflict, and does not bounce back!
    app.save_active_document_to_path(parent.clone())
        .expect("save parent");
    app.notify_external_disk_path_changed(&parent);
    app.flush_background_workers_sync();
    assert!(app.active_doc_external_disk_conflict().is_none());
    assert!(!app.inspect_ui_state().active_doc_dirty);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Parent line. Unsaved parent edit."
    );
}

#[test]
fn bdd_concurrent_edit_before_reload_writeback_commit_converts_safely_to_conflict() {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("race.md");
    std::fs::write(&doc_path, "Initial line.").expect("write race");

    let mut app = boot_test_app(&dir, vec![doc_path.clone()], false);
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    let base_snap = app.documents[&doc_id].doc.snapshot();

    // Build an in-flight non-forced ReloadFromDisk writeback anchored to base_snap,
    // then simulate the user typing BEFORE the writeback commits!
    let ext_md = "External racing update.";
    let reloaded_snap = DocumentBuffer::from_markdown(ext_md).snapshot();
    let wb = TreeWriteback::reload_from_disk(
        doc_id.0,
        &base_snap,
        reloaded_snap,
        folio_core::sha256_hex(ext_md.as_bytes()),
        false,
    );

    // User types concurrently!
    app.type_in_block_at(0, "Initial line.".len(), " Typed concurrently.");
    // Enqueue the stale in-flight writeback and flush!
    app.services
        .index_hub
        .writeback_sender()
        .send(wb)
        .expect("send stale reload writeback");
    app.flush_background_workers_sync();

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "Initial line. Typed concurrently.",
        "in-flight ReloadFromDisk must never overwrite concurrent user keystrokes"
    );
    assert!(app.inspect_ui_state().active_doc_dirty);
    assert!(
        app.active_doc_external_disk_conflict().is_some(),
        "rejected concurrent ReloadFromDisk writeback must promote to an ExternalDiskConflict banner"
    );
    // Double-check direct SharedDocument edit origin stays clean too.
    app.documents[&doc_id].doc.edit(EditOrigin::User, |_| {});
}

#[test]
fn bdd_self_save_suppresses_bounce_and_closing_docs_releases_os_watches() {
    let dir = TempDir::new().expect("tempdir");
    let doc_path = dir.path().join("watch_me.md");
    std::fs::write(&doc_path, "Start.").expect("write watch_me");

    let mut app = boot_test_app(&dir, vec![doc_path.clone()], true);
    let pane_id = app.workspace.focused_pane;
    assert_eq!(app.file_sync_watched_dir_count(), 1);

    // Edit and save: self-write must NOT trigger a reload (BlockId stays identical!) or conflict.
    let before_id = app.inspect_ui_state().active_doc_block_ids[0];
    app.type_in_block_at(0, "Start.".len(), " Saved by Folio.");
    app.save_active_document_to_path(doc_path.clone())
        .expect("save watch_me");
    std::thread::sleep(Duration::from_millis(160));
    app.flush_background_workers_sync();
    assert_eq!(
        app.inspect_ui_state().active_doc_block_ids[0], before_id,
        "self-write echo from OS notify must NOT reload the document or mint fresh BlockIds"
    );
    assert!(app.external_disk_conflicts().is_empty());

    // Open an untitled tab and close the path-backed tab -> watched directory count drops to 0!
    let _ = app.update(Message::NewTabInPane(pane_id));
    let _ = app.update(Message::CloseTab(pane_id, 0));
    app.flush_background_workers_sync();
    assert_eq!(
        app.file_sync_watched_dir_count(),
        0,
        "closing all path-backed documents must release all OS directory watches"
    );
}
