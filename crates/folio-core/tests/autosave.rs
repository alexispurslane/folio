//! Level 1 & Level 2 (stateless PBT) specifications for `folio_core::autosave`:
//! FIPS 180-4 SHA-256 hashing, path normalization, bounded 1-second crash-loss autosave state
//! transitions with explicit I/O margin (`FLUSH_DELAY_MS = 800`, `IO_BUDGET_MS = 200`),
//! sticky mid-flush `next_oldest_unautosaved_ms`, atomic writes with parent-directory `sync_all`,
//! and content-hash base tracking immune to coarse mtime precision and backward NTP clock skew.

use folio_core::{
    AUTOSAVE_FLUSH_DELAY_MS, AUTOSAVE_IO_BUDGET_MS, AutosaveOpenDecision, AutosaveState,
    CRASH_LOSS_BOUND_MS, TabSaveState, atomic_write_autosave, atomic_write_bytes,
    autosave_filename_for_path, autosave_meta_path, decide_autosave_on_open,
    delete_autosave_if_exists, list_untitled_autosaves, next_free_untitled_slot,
    normalize_path_for_autosave_key, parse_untitled_slot_from_filename, sha256_hex,
    untitled_autosave_filename,
};
use proptest::prelude::*;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "folio-autosave-core-test-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn sha256_hex_matches_official_nist_test_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let million_a = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256_hex(&million_a),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
}

#[test]
fn normalized_equivalent_paths_produce_identical_autosave_filenames() {
    let tmp = TestDir::new();
    let sub = tmp.path().join("notes");
    fs::create_dir_all(&sub).expect("mkdir");
    let direct = sub.join("draft.md");
    fs::write(&direct, "hello").expect("write");

    let dot_path = tmp.path().join("notes").join(".").join("draft.md");
    let parent_path = tmp
        .path()
        .join("notes")
        .join("..")
        .join("notes")
        .join("draft.md");
    let canonical = normalize_path_for_autosave_key(&direct);
    assert_eq!(normalize_path_for_autosave_key(&dot_path), canonical);
    assert_eq!(normalize_path_for_autosave_key(&parent_path), canonical);

    let name = autosave_filename_for_path(&direct);
    assert_eq!(name.len(), 67, "64 hex chars + '.md'");
    assert!(name.ends_with(".md"));
    assert_eq!(autosave_filename_for_path(&dot_path), name);
    assert_eq!(autosave_filename_for_path(&parent_path), name);

    // Distinct paths must produce distinct normalized paths and autosave filenames.
    let other = sub.join("other.md");
    fs::write(&other, "other").expect("write other");
    assert_ne!(normalize_path_for_autosave_key(&other), canonical);
    assert_ne!(autosave_filename_for_path(&other), name);

    // Non-existent nested paths resolve lexical `.` and `..` consistently against existing parent,
    // and relative leading `..` components are preserved rather than silently dropped.
    let future_a = sub.join("newdir").join("a.md");
    let future_b = sub.join("newdir").join("sub").join("..").join(".").join("a.md");
    assert_eq!(
        normalize_path_for_autosave_key(&future_a),
        normalize_path_for_autosave_key(&future_b)
    );
    assert_ne!(
        normalize_path_for_autosave_key(&future_a),
        normalize_path_for_autosave_key(&sub.join("newdir").join("b.md"))
    );
    let rel_parent = normalize_path_for_autosave_key(Path::new("../nonexistent-folio-a/doc.md"));
    let expected_parent = fs::canonicalize("..")
        .expect("canonicalize parent dir")
        .join("nonexistent-folio-a")
        .join("doc.md");
    assert_eq!(rel_parent, expected_parent);
}

#[test]
fn untitled_slot_parsing_listing_and_collision_free_allocation() {
    let tmp = TestDir::new();
    assert_eq!(untitled_autosave_filename("7"), "untitled-7.md");
    assert_eq!(parse_untitled_slot_from_filename("untitled-7.md"), Some("7"));
    assert_eq!(parse_untitled_slot_from_filename("untitled-.md"), None);
    assert_eq!(parse_untitled_slot_from_filename("deadbeef.md"), None);
    assert_eq!(parse_untitled_slot_from_filename("untitled-1.2.md"), None);

    fs::write(tmp.path().join("untitled-10.md"), "ten").expect("write 10");
    fs::write(tmp.path().join("untitled-2.md"), "two").expect("write 2");
    fs::write(tmp.path().join("other.md"), "ignore").expect("write other");

    let listed = list_untitled_autosaves(tmp.path());
    let slots: Vec<&str> = listed.iter().map(|(s, _)| s.as_str()).collect();
    assert_eq!(slots, vec!["2", "10"]);

    let mut in_use = HashSet::new();
    in_use.insert("12".to_owned());
    assert_eq!(next_free_untitled_slot(tmp.path(), &in_use), "13");
}

#[test]
fn bounded_window_uses_io_margin_and_keeps_next_oldest_sticky_across_mid_flush_edits() {
    assert_eq!(AUTOSAVE_FLUSH_DELAY_MS, 800);
    assert_eq!(AUTOSAVE_IO_BUDGET_MS, 200);
    assert_eq!(AUTOSAVE_FLUSH_DELAY_MS + AUTOSAVE_IO_BUDGET_MS, CRASH_LOSS_BOUND_MS);
    const {
        assert!(AUTOSAVE_IO_BUDGET_MS <= AUTOSAVE_FLUSH_DELAY_MS);
    }

    let mut state = AutosaveState::Clean;
    assert!(!state.is_dirty());
    state = state.on_edit(1_000, 1);
    assert!(state.is_dirty());
    assert_eq!(state.deadline_ms(), Some(1_800));
    assert!(state.needs_autosave_timer());
    assert!(!state.is_flush_due(1_799, true));

    // Additional edits inside the window preserve oldest_unautosaved_ms = 1_000.
    state = state.on_edit(1_350, 2);
    state = state.on_edit(1_750, 3);
    assert_eq!(state.deadline_ms(), Some(1_800));
    assert!(state.is_flush_due(1_800, true));
    assert!(!state.is_flush_due(1_800, false));

    // Begin flush at t = 1_800 for v3 while TWO edits arrive during I/O at 1_820 and 1_910.
    state = state.begin_flush(3);
    assert_eq!(state.tab_save_state(), TabSaveState::Dirty);
    assert_eq!(state.status_bar_label(), Some("Autosaving…"));
    state = state.on_edit(1_820, 4);
    state = state.on_edit(1_910, 5);

    // Completing v3 at t = 1_950 (< 2_000!) must preserve sticky next_oldest = 1_820, NOT 1_910!
    state = state.complete_flush(3, 5, 1_950, true);
    assert_eq!(state.deadline_ms(), Some(1_820 + AUTOSAVE_FLUSH_DELAY_MS));
    assert_eq!(state.tab_save_state(), TabSaveState::Dirty);

    // Completing v5 when no concurrent edit occurred enters Autosaved (gray dot, zero timer).
    state = state.begin_flush(5);
    assert!(state.is_dirty());
    state = state.complete_flush(5, 5, 2_700, true);
    assert!(state.is_dirty());
    assert_eq!(state.tab_save_state(), TabSaveState::Autosaved);
    assert_eq!(state.status_bar_label(), Some("Autosaved"));
    assert!(!state.needs_autosave_timer());

    // Completing v6 when doc version already advanced to v7 (even with next_oldest == None)
    // must remain DirtyPending instead of prematurely entering Autosaved.
    let stale_ver = AutosaveState::Clean
        .on_edit(3_000, 6)
        .begin_flush(6)
        .complete_flush(6, 7, 3_900, true);
    assert_eq!(stale_ver.tab_save_state(), TabSaveState::Dirty);
    assert_eq!(stale_ver.deadline_ms(), Some(3_900 + AUTOSAVE_FLUSH_DELAY_MS));
}

#[test]
fn failed_autosave_flush_preserves_oldest_unautosaved_timestamp_for_retry() {
    let state = AutosaveState::Clean
        .on_edit(5_000, 1)
        .begin_flush(1)
        .complete_flush(1, 1, 5_900, false);
    assert_eq!(state.deadline_ms(), Some(5_800));
    assert!(state.is_flush_due(5_900, true));
    assert_eq!(state.tab_save_state(), TabSaveState::Dirty);
}

#[test]
fn base_hash_recovery_survives_coarse_mtime_and_backward_ntp_clock_skew() {
    let tmp = TestDir::new();
    let target = tmp.path().join("essay.md");
    let autosave = tmp.path().join("cache.md");
    let base_bytes = b"# Essay\n\nOriginal on disk.";
    let base_hash = sha256_hex(base_bytes);

    // Target file written at t = 10_000 ms.
    atomic_write_bytes(&target, base_bytes, Some(UNIX_EPOCH + Duration::from_millis(10_000)))
        .expect("write target");

    // Case 1: Coarse 1-second filesystem gives autosave_mtime == file_mtime (10_000 ms).
    atomic_write_autosave(
        &autosave,
        b"# Essay\n\nUnsaved edit.",
        Some(&base_hash),
        Some(UNIX_EPOCH + Duration::from_millis(10_000)),
    )
    .expect("write autosave");
    assert_eq!(
        decide_autosave_on_open(&target, &autosave),
        AutosaveOpenDecision::RestoreAutosave(autosave.clone()),
        "matching base_sha256 must restore even when autosave_mtime == file_mtime"
    );

    // Case 2: NTP steps system clock backward so autosave_mtime (5_000 ms) < file_mtime (10_000 ms).
    atomic_write_autosave(
        &autosave,
        b"# Essay\n\nUnsaved edit after backward NTP step.",
        Some(&base_hash),
        Some(UNIX_EPOCH + Duration::from_millis(5_000)),
    )
    .expect("write autosave with backward clock");
    assert_eq!(
        decide_autosave_on_open(&target, &autosave),
        AutosaveOpenDecision::RestoreAutosave(autosave.clone()),
        "matching base_sha256 must restore even when NTP stepped clock backward"
    );

    // Case 3: External editor changes target file content even with an older mtime (4_000 ms).
    atomic_write_bytes(
        &target,
        b"# Essay\n\nExternally modified content.",
        Some(UNIX_EPOCH + Duration::from_millis(4_000)),
    )
    .expect("external modify");
    assert_eq!(
        decide_autosave_on_open(&target, &autosave),
        AutosaveOpenDecision::DiscardStaleAutosave(autosave.clone()),
        "different disk SHA-256 must discard stale autosave regardless of mtime"
    );

    // Deleting autosave removes both `.md` and `.meta`.
    let meta = autosave_meta_path(&autosave);
    assert!(meta.is_file());
    delete_autosave_if_exists(&autosave);
    assert!(!autosave.exists());
    assert!(!meta.exists());

    // Missing target file restores autosave both with and without a `.meta` sidecar.
    let missing_target = tmp.path().join("never_written.md");
    atomic_write_autosave(&autosave, b"draft", Some(&base_hash), None).expect("write with meta");
    assert_eq!(
        decide_autosave_on_open(&missing_target, &autosave),
        AutosaveOpenDecision::RestoreAutosave(autosave.clone())
    );
    // Unreadable target (directory instead of regular file) with `.meta` falls back to UseTarget.
    assert_eq!(
        decide_autosave_on_open(tmp.path(), &autosave),
        AutosaveOpenDecision::UseTarget
    );
    let _ = fs::remove_file(autosave_meta_path(&autosave));
    assert_eq!(
        decide_autosave_on_open(&missing_target, &autosave),
        AutosaveOpenDecision::RestoreAutosave(autosave.clone())
    );
    // Non-NotFound metadata error (traversing a regular file as a directory -> ENOTDIR) falls back to UseTarget.
    assert_eq!(
        decide_autosave_on_open(&autosave.join("not_a_dir"), &autosave),
        AutosaveOpenDecision::UseTarget
    );

    // Without `.meta`, equal mtime (auto_t == file_t) discards the autosave rather than restoring.
    let same_t = Some(UNIX_EPOCH + Duration::from_millis(20_000));
    atomic_write_bytes(&target, b"same time target", same_t).expect("write target");
    atomic_write_bytes(&autosave, b"same time auto", same_t).expect("write auto");
    assert_eq!(
        decide_autosave_on_open(&target, &autosave),
        AutosaveOpenDecision::DiscardStaleAutosave(autosave.clone()),
        "mtime fallback must require strictly newer autosave_mtime > file_mtime"
    );
}

#[derive(Debug, Clone, Copy)]
enum SimOp {
    Edit,
    Advance(u64),
    ToggleEnabled(bool),
    SaveClean,
}

fn arb_sim_op() -> impl Strategy<Value = SimOp> {
    prop_oneof![
        4 => Just(SimOp::Edit),
        4 => prop_oneof![Just(50u64), Just(100), Just(200), Just(400), Just(800), Just(1_000)]
            .prop_map(SimOp::Advance),
        1 => any::<bool>().prop_map(SimOp::ToggleEnabled),
        1 => Just(SimOp::SaveClean),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn pbt_sha256_hex_is_deterministic_64_lowercase_hex_chars(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let a = sha256_hex(&bytes);
        let b = sha256_hex(&bytes);
        prop_assert_eq!(&a, &b);
        prop_assert_eq!(a.len(), 64);
        prop_assert!(a.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')));
    }

    #[test]
    fn pbt_atomic_write_bytes_replaces_atomically_with_zero_orphan_temp_files(
        writes in prop::collection::vec((any::<String>(), 1_700_000_000_000u64..1_800_000_000_000u64), 1..8)
    ) {
        let tmp = TestDir::new();
        let target = tmp.path().join("nested").join("cache.md");
        for (content, mtime_ms) in &writes {
            let stamp = UNIX_EPOCH + Duration::from_millis(*mtime_ms);
            atomic_write_bytes(&target, content.as_bytes(), Some(stamp)).expect("atomic write");
            let on_disk = fs::read_to_string(&target).expect("read target");
            prop_assert_eq!(&on_disk, content);
            let entries: Vec<_> = fs::read_dir(target.parent().expect("parent"))
                .expect("read_dir")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            prop_assert_eq!(entries, vec!["cache.md".to_owned()]);
        }
        delete_autosave_if_exists(&target);
        prop_assert!(!target.exists());
    }

    #[test]
    fn pbt_decide_autosave_on_open_prefers_base_hash_and_falls_back_to_mtime(
        file_ms in 1_700_000_000_000u64..1_700_000_100_000u64,
        auto_ms in 1_700_000_000_000u64..1_700_000_100_000u64,
        has_autosave in any::<bool>(),
        has_meta in any::<bool>(),
        externally_modified in any::<bool>(),
    ) {
        let tmp = TestDir::new();
        let target = tmp.path().join("doc.md");
        let auto_path = tmp.path().join("auto.md");
        let initial_bytes = b"initial disk content";
        let final_bytes: &[u8] = if externally_modified {
            b"externally changed disk content"
        } else {
            initial_bytes
        };
        let base_hash = sha256_hex(initial_bytes);
        atomic_write_bytes(&target, final_bytes, Some(UNIX_EPOCH + Duration::from_millis(file_ms)))
            .expect("write target");
        if has_autosave {
            if has_meta {
                atomic_write_autosave(
                    &auto_path,
                    b"autosave content",
                    Some(&base_hash),
                    Some(UNIX_EPOCH + Duration::from_millis(auto_ms)),
                )
                .expect("write autosave with meta");
            } else {
                atomic_write_bytes(
                    &auto_path,
                    b"autosave content",
                    Some(UNIX_EPOCH + Duration::from_millis(auto_ms)),
                )
                .expect("write legacy autosave");
            }
        }
        let decision = decide_autosave_on_open(&target, &auto_path);
        if !has_autosave {
            prop_assert_eq!(decision, AutosaveOpenDecision::UseTarget);
        } else if has_meta {
            if externally_modified {
                prop_assert_eq!(decision, AutosaveOpenDecision::DiscardStaleAutosave(auto_path));
            } else {
                prop_assert_eq!(decision, AutosaveOpenDecision::RestoreAutosave(auto_path));
            }
        } else if auto_ms > file_ms {
            prop_assert_eq!(decision, AutosaveOpenDecision::RestoreAutosave(auto_path));
        } else {
            prop_assert_eq!(decision, AutosaveOpenDecision::DiscardStaleAutosave(auto_path));
        }
    }

    #[test]
    fn pbt_bounded_window_holds_even_with_mid_flush_io_latency_and_concurrent_edits(
        ops in prop::collection::vec(arb_sim_op(), 1..80),
        io_latency_ms in 0u64..=AUTOSAVE_IO_BUDGET_MS,
    ) {
        let mut now_ms = 1_700_000_000_000u64;
        let mut version = 0u64;
        let mut enabled = true;
        let mut state = AutosaveState::Clean;
        let mut last_flushed_version = 0u64;
        // In-flight background write: `(finish_at_ms, snapshot_version)`.
        let mut in_flight: Option<(u64, u64)> = None;
        let mut committed: Vec<(u64, u64)> = Vec::new();
        let mut always_enabled_since_dirty = true;

        for op in ops {
            match op {
                SimOp::Edit => {
                    version += 1;
                    if !state.is_dirty() || matches!(state, AutosaveState::Autosaved { .. }) {
                        always_enabled_since_dirty = enabled;
                    } else if !enabled {
                        always_enabled_since_dirty = false;
                    }
                    state = state.on_edit(now_ms, version);
                    committed.push((now_ms, version));
                }
                SimOp::Advance(delta) => {
                    // Simulate 1 ms resolution timer/IO ticks so mid-flush crashes are checked
                    // at EVERY intermediate instant during `io_latency_ms`!
                    let target = now_ms.saturating_add(delta);
                    while now_ms < target {
                        let next_io = in_flight.map_or(u64::MAX, |(fin, _)| fin);
                        let next_due = if enabled {
                            state.deadline_ms().unwrap_or(u64::MAX)
                        } else {
                            u64::MAX
                        };
                        let next_event = target.min(next_io).min(next_due);
                        now_ms = next_event.max(now_ms);

                        // Complete any in-flight I/O whose latency elapsed.
                        if let Some((fin, snap_ver)) = in_flight
                            && now_ms >= fin
                        {
                            in_flight = None;
                            state = state.complete_flush(snap_ver, version, now_ms, true);
                            last_flushed_version = snap_ver;
                            if matches!(state, AutosaveState::Autosaved { .. }) {
                                always_enabled_since_dirty = enabled;
                            }
                        }

                        // Start a new flush if due (and none in flight).
                        if in_flight.is_none() && state.is_flush_due(now_ms, enabled) {
                            let snap_ver = version;
                            state = state.begin_flush(snap_ver);
                            if io_latency_ms == 0 {
                                state = state.complete_flush(snap_ver, version, now_ms, true);
                                last_flushed_version = snap_ver;
                                always_enabled_since_dirty = enabled;
                            } else {
                                in_flight = Some((now_ms + io_latency_ms, snap_ver));
                            }
                        }

                        // Check the strict 1-second crash-loss bound AT THIS EXACT INSTANT,
                        // including while `in_flight.is_some()` (crash mid-flush)!
                        if enabled && always_enabled_since_dirty {
                            let cutoff = now_ms.saturating_sub(CRASH_LOSS_BOUND_MS);
                            for &(edit_ms, edit_ver) in &committed {
                                if edit_ms < cutoff {
                                    prop_assert!(
                                        last_flushed_version >= edit_ver,
                                        "mid-flush/tick crash at {now_ms}ms (io_latency={io_latency_ms}ms) lost edit v{edit_ver} from {edit_ms}ms (last_flushed={last_flushed_version}, state={state:?})"
                                    );
                                }
                            }
                        }

                        if now_ms == target {
                            break;
                        }
                    }
                }
                SimOp::ToggleEnabled(next) => {
                    enabled = next;
                    if !enabled && state.is_dirty() {
                        always_enabled_since_dirty = false;
                    }
                    if in_flight.is_none() && state.is_flush_due(now_ms, enabled) {
                        let snap_ver = version;
                        state = state.begin_flush(snap_ver);
                        if io_latency_ms == 0 {
                            state = state.complete_flush(snap_ver, version, now_ms, true);
                            last_flushed_version = snap_ver;
                            always_enabled_since_dirty = true;
                        } else {
                            in_flight = Some((now_ms + io_latency_ms, snap_ver));
                        }
                    }
                }
                SimOp::SaveClean => {
                    in_flight = None;
                    state = AutosaveState::Clean;
                    last_flushed_version = version;
                    committed.clear();
                    always_enabled_since_dirty = true;
                }
            }
        }
    }
}
