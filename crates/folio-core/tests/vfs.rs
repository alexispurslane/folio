//! Level 1 BDD scenarios and Level 2 stateless PBTs for `folio_core::vfs`:
//! virtual path byte store (`WasmVfs`), IndexedDB snapshot export/hydrate round-trip,
//! flush-hook notifications, and autosave `.md`/`.meta` + `DocumentSidecar` persistence.

use folio_core::time::{Duration, UNIX_EPOCH};
use folio_core::{
    AutosaveOpenDecision, DocumentKey, DocumentSidecar, PublishedPostLink, SubstackDraftLink,
    VfsMutation, WasmVfs, atomic_write_autosave_in, atomic_write_bytes_in, autosave_meta_path,
    decide_autosave_on_open_in, delete_autosave_if_exists_in, delete_document_sidecar_if_exists_in,
    list_untitled_autosaves_in, list_untitled_sidecar_slots_in, load_document_sidecar_in,
    migrate_document_sidecar_in, normalize_lexical_path, save_document_sidecar_in, sha256_hex,
    sidecar_path, try_load_document_sidecar_in,
};
use proptest::prelude::*;
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[test]
fn bdd_wasm_vfs_read_write_rename_list_remove_and_flush_hook_contract() {
    // Given an empty WasmVfs with a flush hook recording every mutation
    let vfs = WasmVfs::new();
    let events: Arc<Mutex<Vec<VfsMutation>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    vfs.set_flush_hook(Some(Arc::new(move |mutation| {
        events_cb.lock().expect("events lock").push(mutation);
    })));

    // Missing paths report NotFound and exists == false
    let err = vfs
        .read_bytes(Path::new("/folio/missing.md"))
        .expect_err("missing file must error");
    assert_eq!(err.kind(), ErrorKind::NotFound);
    assert!(!vfs.exists(Path::new("/folio/missing.md")));

    // When writing via an unnormalized lexical path and another sibling file
    vfs.write_bytes(Path::new("/folio/notes/./sub/../draft.md"), b"hello draft")
        .expect("write draft");
    vfs.write_bytes(Path::new("/folio/notes/alpha.md"), b"alpha")
        .expect("write alpha");
    vfs.write_bytes(Path::new("/folio/notes/nested/deep.md"), b"deep")
        .expect("write nested");

    // Then reads normalize lexically, list_dir returns sorted direct children only, and hook saw Puts
    assert!(vfs.exists(Path::new("/folio/notes/draft.md")));
    assert_eq!(
        vfs.read_to_string(Path::new("/folio/notes/draft.md"))
            .expect("read normalized"),
        "hello draft"
    );
    assert_eq!(
        vfs.list_dir(Path::new("/folio/notes")),
        vec![
            PathBuf::from("/folio/notes/alpha.md"),
            PathBuf::from("/folio/notes/draft.md"),
        ]
    );

    // When renaming draft.md -> renamed.md and removing alpha.md
    vfs.rename(
        Path::new("/folio/notes/draft.md"),
        Path::new("/folio/notes/renamed.md"),
    )
    .expect("rename");
    assert!(!vfs.exists(Path::new("/folio/notes/draft.md")));
    assert_eq!(
        vfs.read_bytes(Path::new("/folio/notes/renamed.md"))
            .expect("read renamed"),
        b"hello draft"
    );

    vfs.remove(Path::new("/folio/notes/alpha.md"))
        .expect("remove alpha");
    assert!(!vfs.exists(Path::new("/folio/notes/alpha.md")));
    let remove_missing = vfs
        .remove(Path::new("/folio/notes/alpha.md"))
        .expect_err("second remove must report NotFound");
    assert_eq!(remove_missing.kind(), ErrorKind::NotFound);

    let recorded = events.lock().expect("events lock").clone();
    assert_eq!(
        recorded,
        vec![
            VfsMutation::Put {
                path: PathBuf::from("/folio/notes/draft.md"),
                bytes: b"hello draft".to_vec(),
            },
            VfsMutation::Put {
                path: PathBuf::from("/folio/notes/alpha.md"),
                bytes: b"alpha".to_vec(),
            },
            VfsMutation::Put {
                path: PathBuf::from("/folio/notes/nested/deep.md"),
                bytes: b"deep".to_vec(),
            },
            VfsMutation::Remove {
                path: PathBuf::from("/folio/notes/draft.md"),
            },
            VfsMutation::Put {
                path: PathBuf::from("/folio/notes/renamed.md"),
                bytes: b"hello draft".to_vec(),
            },
            VfsMutation::Remove {
                path: PathBuf::from("/folio/notes/alpha.md"),
            },
        ]
    );
}

#[test]
fn bdd_wasm_vfs_snapshot_export_and_hydrate_round_trips_without_triggering_flush_hook() {
    // Given a populated WasmVfs
    let source = WasmVfs::new();
    source
        .write_bytes(Path::new("/folio/settings.json"), br#"{"theme":"sepia"}"#)
        .expect("write settings");
    source
        .write_bytes(Path::new("/folio/dictionary.txt"), b"haecceity\nquiddity\n")
        .expect("write dict");

    // When exporting a snapshot and hydrating a fresh WasmVfs that already has a flush hook
    let snapshot = source.export_snapshot();
    assert_eq!(
        snapshot,
        vec![
            (
                "/folio/dictionary.txt".to_owned(),
                b"haecceity\nquiddity\n".to_vec()
            ),
            (
                "/folio/settings.json".to_owned(),
                br#"{"theme":"sepia"}"#.to_vec()
            ),
        ]
    );

    let target = WasmVfs::new();
    let hook_calls = Arc::new(Mutex::new(Vec::<VfsMutation>::new()));
    let hook_cb = Arc::clone(&hook_calls);
    target.set_flush_hook(Some(Arc::new(move |m| {
        hook_cb.lock().expect("lock").push(m);
    })));
    target
        .write_bytes(Path::new("/folio/stale.tmp"), b"old")
        .expect("seed stale");
    hook_calls.lock().expect("lock").clear();

    target.hydrate_snapshot(snapshot);

    // Then the hydrated store contains exact snapshot entries, discards stale entries, and does not fire hook
    assert!(
        hook_calls.lock().expect("lock").is_empty(),
        "hydrate_snapshot must not echo IndexedDB reads back into the flush hook"
    );
    assert!(!target.exists(Path::new("/folio/stale.tmp")));
    assert_eq!(
        target
            .read_to_string(Path::new("/folio/settings.json"))
            .expect("settings"),
        r#"{"theme":"sepia"}"#
    );
    assert_eq!(
        target
            .read_to_string(Path::new("/folio/dictionary.txt"))
            .expect("dict"),
        "haecceity\nquiddity\n"
    );
}

#[test]
fn bdd_autosave_draft_meta_and_recovery_work_through_wasm_vfs() {
    // Given a virtual target file and autosave directory in WasmVfs
    let vfs = WasmVfs::new();
    let target = Path::new("/docs/essay.md");
    let autosave_dir = Path::new("/folio/autosave");
    let autosave_md = autosave_dir.join("essay-cache.md");
    let base_bytes = b"# Essay\n\nSaved version.";
    let base_hash = sha256_hex(base_bytes);
    let t_base = UNIX_EPOCH + Duration::from_secs(10_000);

    atomic_write_bytes_in(&vfs, target, base_bytes, Some(t_base)).expect("write target");

    // When writing an autosave with base_sha256 even with an older mtime (clock skew)
    let draft_bytes = b"# Essay\n\nRecovered draft.";
    atomic_write_autosave_in(
        &vfs,
        &autosave_md,
        draft_bytes,
        Some(&base_hash),
        Some(UNIX_EPOCH + Duration::from_secs(5_000)),
    )
    .expect("write autosave");

    // Then companion .meta exists and open decision restores the autosave
    assert!(vfs.exists(&autosave_meta_path(&autosave_md)));
    assert_eq!(
        decide_autosave_on_open_in(&vfs, target, &autosave_md),
        AutosaveOpenDecision::RestoreAutosave(autosave_md.clone())
    );

    // When the target file changes externally, stale autosave is discarded
    atomic_write_bytes_in(&vfs, target, b"# Essay\n\nExternal edit.", Some(t_base))
        .expect("external edit");
    assert_eq!(
        decide_autosave_on_open_in(&vfs, target, &autosave_md),
        AutosaveOpenDecision::DiscardStaleAutosave(autosave_md.clone())
    );

    // When deleting the autosave, both .md and .meta are removed
    delete_autosave_if_exists_in(&vfs, &autosave_md);
    assert!(!vfs.exists(&autosave_md));
    assert!(!vfs.exists(&autosave_meta_path(&autosave_md)));

    // Untitled slot discovery works through WasmVfs in numeric order
    atomic_write_bytes_in(&vfs, &autosave_dir.join("untitled-10.md"), b"ten", None)
        .expect("write 10");
    atomic_write_bytes_in(&vfs, &autosave_dir.join("untitled-2.md"), b"two", None)
        .expect("write 2");
    let slots: Vec<String> = list_untitled_autosaves_in(&vfs, autosave_dir)
        .into_iter()
        .map(|(s, _)| s)
        .collect();
    assert_eq!(slots, vec!["2", "10"]);
}

#[test]
fn bdd_document_sidecar_persists_migrates_and_quarantines_corrupt_json_through_wasm_vfs() {
    // Given a WasmVfs sidecar directory and a populated DocumentSidecar
    let vfs = WasmVfs::new();
    let dir = Path::new("/folio/sidecars");
    let key_untitled = DocumentKey::untitled("3");
    let key_saved = DocumentKey::Path(PathBuf::from("/docs/article.md"));

    let mut sidecar = DocumentSidecar::default();
    sidecar.published_posts.insert(
        "at://did:plc:abc/site.standard.publication/pub1".into(),
        PublishedPostLink {
            publication_uri: "at://did:plc:abc/site.standard.publication/pub1".into(),
            document_uri: "at://did:plc:abc/site.standard.document/r1".into(),
            rkey: "r1".into(),
            path: "/posts/r1".into(),
            format: "leaflet".into(),
            published_at: "2026-12-25T00:00:00Z".into(),
            updated_at: "2026-12-25T00:00:00Z".into(),
            greengale_uri: None,
        },
    );
    sidecar.substack_drafts.insert(
        "https://writer.substack.com".into(),
        SubstackDraftLink {
            publication_url: "https://writer.substack.com".into(),
            draft_id: "42".into(),
            draft_url: "https://writer.substack.com/publish/post/42".into(),
            post_url: None,
            created_at: "2026-12-25T00:00:00Z".into(),
            updated_at: "2026-12-25T00:00:00Z".into(),
        },
    );

    // When saving, listing, and migrating from untitled slot to path-backed key
    save_document_sidecar_in(&vfs, dir, &key_untitled, &sidecar).expect("save sidecar");
    assert_eq!(list_untitled_sidecar_slots_in(&vfs, dir), vec!["3"]);
    assert_eq!(load_document_sidecar_in(&vfs, dir, &key_untitled), sidecar);

    migrate_document_sidecar_in(&vfs, dir, &key_untitled, &key_saved).expect("migrate sidecar");
    assert!(list_untitled_sidecar_slots_in(&vfs, dir).is_empty());
    assert_eq!(load_document_sidecar_in(&vfs, dir, &key_saved), sidecar);

    // When saving an empty sidecar, the file is deleted
    save_document_sidecar_in(&vfs, dir, &key_saved, &DocumentSidecar::default())
        .expect("save empty deletes");
    assert!(!vfs.exists(&sidecar_path(dir, &key_saved)));

    // When a corrupt JSON sidecar exists, try_load errors and load quarantines to .corrupt
    let corrupt_path = sidecar_path(dir, &key_saved);
    vfs.write_bytes(&corrupt_path, b"{not valid json")
        .expect("plant corrupt json");
    assert!(try_load_document_sidecar_in(&vfs, dir, &key_saved).is_err());
    assert_eq!(
        load_document_sidecar_in(&vfs, dir, &key_saved),
        DocumentSidecar::default()
    );
    assert!(!vfs.exists(&corrupt_path));
    let quarantined = dir.join(format!("{}.corrupt", key_saved.sidecar_filename()));
    assert_eq!(
        vfs.read_bytes(&quarantined).expect("read quarantined"),
        b"{not valid json"
    );

    delete_document_sidecar_if_exists_in(&vfs, dir, &key_saved);
}

#[derive(Debug, Clone)]
enum VfsOp {
    Write { dir: String, name: String, bytes: Vec<u8> },
    Remove { dir: String, name: String },
    Rename {
        from_dir: String,
        from_name: String,
        to_dir: String,
        to_name: String,
    },
    ListDir { dir: String },
}

fn arb_dir() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("/folio".to_owned()),
        Just("/folio/autosave".to_owned()),
        Just("/folio/sidecars".to_owned()),
        Just("/docs/./notes/../drafts".to_owned()),
    ]
}

fn arb_name() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("a.md".to_owned()),
        Just("b.md".to_owned()),
        Just("c.json".to_owned()),
        Just("untitled-1.md".to_owned()),
    ]
}

fn arb_vfs_op() -> impl Strategy<Value = VfsOp> {
    prop_oneof![
        4 => (arb_dir(), arb_name(), prop::collection::vec(any::<u8>(), 0..64))
            .prop_map(|(dir, name, bytes)| VfsOp::Write { dir, name, bytes }),
        2 => (arb_dir(), arb_name()).prop_map(|(dir, name)| VfsOp::Remove { dir, name }),
        2 => (arb_dir(), arb_name(), arb_dir(), arb_name()).prop_map(
            |(from_dir, from_name, to_dir, to_name)| VfsOp::Rename {
                from_dir,
                from_name,
                to_dir,
                to_name,
            },
        ),
        2 => arb_dir().prop_map(|dir| VfsOp::ListDir { dir }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 96,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_wasm_vfs_matches_naive_path_map_and_emits_exact_mutations(
        ops in prop::collection::vec(arb_vfs_op(), 1..40),
    ) {
        let vfs = WasmVfs::new();
        let hook_model = Arc::new(Mutex::new(BTreeMap::<PathBuf, Vec<u8>>::new()));
        let hook_ref = Arc::clone(&hook_model);
        vfs.set_flush_hook(Some(Arc::new(move |mutation| {
            let mut map = hook_ref.lock().expect("hook map");
            match mutation {
                VfsMutation::Put { path, bytes } => {
                    map.insert(path, bytes);
                }
                VfsMutation::Remove { path } => {
                    map.remove(&path);
                }
            }
        })));

        let mut model: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();

        for op in ops {
            match op {
                VfsOp::Write { dir, name, bytes } => {
                    let raw = Path::new(&dir).join(&name);
                    let norm = normalize_lexical_path(&raw);
                    vfs.write_bytes(&raw, &bytes).expect("write");
                    model.insert(norm.clone(), bytes.clone());
                    prop_assert!(vfs.exists(&raw));
                    prop_assert_eq!(vfs.read_bytes(&raw).expect("read"), bytes);
                }
                VfsOp::Remove { dir, name } => {
                    let raw = Path::new(&dir).join(&name);
                    let norm = normalize_lexical_path(&raw);
                    let res = vfs.remove(&raw);
                    let had = model.remove(&norm).is_some();
                    prop_assert_eq!(res.is_ok(), had);
                    prop_assert!(!vfs.exists(&raw));
                }
                VfsOp::Rename { from_dir, from_name, to_dir, to_name } => {
                    let from_raw = Path::new(&from_dir).join(&from_name);
                    let to_raw = Path::new(&to_dir).join(&to_name);
                    let from_norm = normalize_lexical_path(&from_raw);
                    let to_norm = normalize_lexical_path(&to_raw);
                    let res = vfs.rename(&from_raw, &to_raw);
                    if let Some(bytes) = model.remove(&from_norm) {
                        prop_assert!(res.is_ok());
                        model.insert(to_norm, bytes);
                    } else {
                        prop_assert_eq!(res.unwrap_err().kind(), ErrorKind::NotFound);
                    }
                }
                VfsOp::ListDir { dir } => {
                    let raw = Path::new(&dir);
                    let norm_dir = normalize_lexical_path(raw);
                    let expected: Vec<PathBuf> = model
                        .keys()
                        .filter(|p| p.parent() == Some(norm_dir.as_path()))
                        .cloned()
                        .collect();
                    prop_assert_eq!(vfs.list_dir(raw), expected);
                }
            }
            // Hook-replayed mirror must stay 100% identical to the model at every step
            prop_assert_eq!(&*hook_model.lock().expect("hook map"), &model);
        }

        // Snapshot export -> hydrate into a brand-new WasmVfs preserves every entry identically
        let exported = vfs.export_snapshot();
        let hydrated = WasmVfs::new();
        hydrated.hydrate_snapshot(exported.clone());
        prop_assert_eq!(hydrated.export_snapshot(), exported);
        for (path, bytes) in &model {
            prop_assert_eq!(&hydrated.read_bytes(path).expect("hydrated read"), bytes);
        }
    }

    #[test]
    fn pbt_autosave_recovery_in_wasm_vfs_matches_hash_and_mtime_contract(
        base_bytes in prop::collection::vec(any::<u8>(), 0..128),
        draft_bytes in prop::collection::vec(any::<u8>(), 0..128),
        ext_modified in any::<bool>(),
        with_meta in any::<bool>(),
        target_ms in 10_000u64..100_000u64,
        auto_ms in 10_000u64..100_000u64,
    ) {
        let vfs = WasmVfs::new();
        let target = Path::new("/docs/book.md");
        let auto_path = Path::new("/folio/autosave/book.md");
        let base_hash = sha256_hex(&base_bytes);

        let disk_bytes: Vec<u8> = if ext_modified {
            let mut changed = base_bytes.clone();
            changed.push(b'!');
            changed
        } else {
            base_bytes.clone()
        };
        atomic_write_bytes_in(
            &vfs,
            target,
            &disk_bytes,
            Some(UNIX_EPOCH + Duration::from_millis(target_ms)),
        )
        .expect("write target");

        if with_meta {
            atomic_write_autosave_in(
                &vfs,
                auto_path,
                &draft_bytes,
                Some(&base_hash),
                Some(UNIX_EPOCH + Duration::from_millis(auto_ms)),
            )
            .expect("write autosave with meta");
        } else {
            atomic_write_bytes_in(
                &vfs,
                auto_path,
                &draft_bytes,
                Some(UNIX_EPOCH + Duration::from_millis(auto_ms)),
            )
            .expect("write autosave without meta");
        }

        let decision = decide_autosave_on_open_in(&vfs, target, auto_path);
        let expected = if with_meta {
            if ext_modified {
                AutosaveOpenDecision::DiscardStaleAutosave(auto_path.to_path_buf())
            } else {
                AutosaveOpenDecision::RestoreAutosave(auto_path.to_path_buf())
            }
        } else if auto_ms > target_ms {
            AutosaveOpenDecision::RestoreAutosave(auto_path.to_path_buf())
        } else {
            AutosaveOpenDecision::DiscardStaleAutosave(auto_path.to_path_buf())
        };
        prop_assert_eq!(decision, expected);
    }
}
