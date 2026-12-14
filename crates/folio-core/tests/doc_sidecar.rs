//! Level 1 BDD scenarios and Level 2 stateless property-based specifications for
//! `folio_core::doc_sidecar` (`DocumentKey`, `DocumentSidecar`, atomic persistence,
//! untitled->path migration, and unified slot allocation across autosave + sidecar dirs).

use folio_core::{
    DOCUMENT_SIDECAR_SCHEMA_VERSION, DocumentKey, DocumentSidecar, PublishedPostLink,
    SubstackDraftLink, autosave_filename_for_path, delete_document_sidecar_if_exists,
    list_untitled_sidecar_slots, load_document_sidecar, migrate_document_sidecar,
    next_free_untitled_slot_across, normalize_path_for_autosave_key,
    normalize_path_for_document_key, save_document_sidecar, sidecar_path,
    untitled_autosave_filename,
};
use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

struct TestDir(PathBuf);

impl TestDir {
    fn new() -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "folio-doc-sidecar-test-{}-{id}",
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

fn sample_link(pub_suffix: &str, rkey: &str, greengale: bool) -> PublishedPostLink {
    PublishedPostLink {
        publication_uri: format!("at://did:plc:tester/site.standard.publication/{pub_suffix}"),
        document_uri: format!("at://did:plc:tester/site.standard.document/{rkey}"),
        rkey: rkey.to_owned(),
        path: format!("/{rkey}"),
        format: if greengale {
            "greengale".to_owned()
        } else {
            "leaflet".to_owned()
        },
        published_at: "2026-12-13T10:00:00Z".to_owned(),
        updated_at: "2026-12-13T11:00:00Z".to_owned(),
        greengale_uri: greengale
            .then(|| format!("at://did:plc:tester/app.greengale.document/{rkey}")),
    }
}

fn dir_entries_sorted(dir: &Path) -> Vec<String> {
    if !dir.is_dir() {
        return Vec::new();
    }
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read_dir")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

// =========================================================================
// Level 1 BDD scenario specs (core pathways and specified error paths)
// =========================================================================

#[test]
fn given_absent_or_corrupt_sidecar_when_loaded_then_returns_empty_default() {
    let tmp = TestDir::new();
    let sidecar_dir = tmp.path().join("documents");
    let key = DocumentKey::for_path(&tmp.path().join("essay.md"));

    // Given no sidecar file exists on disk
    // When loading the sidecar
    let absent = load_document_sidecar(&sidecar_dir, &key);
    // Then an empty schema-v1 default is returned
    assert!(absent.is_empty());
    assert_eq!(absent.version, DOCUMENT_SIDECAR_SCHEMA_VERSION);
    assert_eq!(absent, DocumentSidecar::default());

    // Given a corrupt JSON file occupies the sidecar path
    fs::create_dir_all(&sidecar_dir).expect("mkdir");
    let target = sidecar_path(&sidecar_dir, &key);
    fs::write(&target, b"{corrupt json").expect("write corrupt");

    // When loading the sidecar
    let corrupt = load_document_sidecar(&sidecar_dir, &key);
    // Then it recovers cleanly to an empty default without panicking
    assert!(corrupt.is_empty());
    assert_eq!(corrupt, DocumentSidecar::default());

    // Given a minimal JSON object omitting the `version` field
    fs::write(&target, b"{}").expect("write minimal json");

    // When loading the sidecar
    let minimal = load_document_sidecar(&sidecar_dir, &key);
    // Then serde defaults `version` to DOCUMENT_SIDECAR_SCHEMA_VERSION (1)
    assert!(minimal.is_empty());
    assert_eq!(minimal.version, DOCUMENT_SIDECAR_SCHEMA_VERSION);
}

#[test]
fn given_equivalent_lexical_and_symlink_paths_when_keyed_then_autosave_and_sidecar_match() {
    let tmp = TestDir::new();
    let real_dir = tmp.path().join("real_notes");
    fs::create_dir_all(&real_dir).expect("mkdir real_dir");
    let real_file = real_dir.join("essay.md");
    fs::write(&real_file, "# Essay").expect("write essay");

    let dot_variant = real_dir.join(".").join("essay.md");
    let parent_variant = tmp
        .path()
        .join("real_notes")
        .join("..")
        .join("real_notes")
        .join("essay.md");

    let key_real = DocumentKey::for_path(&real_file);
    let key_dot = DocumentKey::for_path(&dot_variant);
    let key_parent = DocumentKey::for_path(&parent_variant);

    assert_eq!(key_real, key_dot);
    assert_eq!(key_real, key_parent);
    assert_eq!(key_real.stem().len(), 64);
    assert_eq!(
        key_real.autosave_filename(),
        format!("{}.md", key_real.stem())
    );
    assert_eq!(
        key_real.autosave_filename(),
        autosave_filename_for_path(&real_file)
    );
    assert_eq!(
        key_real.sidecar_filename(),
        format!("{}.json", key_real.stem())
    );
    assert_eq!(
        DocumentKey::untitled("7").autosave_filename(),
        "untitled-7.md"
    );
    assert_eq!(
        DocumentKey::untitled("7").autosave_filename(),
        untitled_autosave_filename("7")
    );
    assert_eq!(
        DocumentKey::untitled("7").sidecar_filename(),
        "untitled-7.json"
    );

    let sidecar_dir = tmp.path().join("documents");
    let mut sidecar = DocumentSidecar::default();
    let link = sample_link("pub1", "3l00000000001", false);
    sidecar
        .published_posts
        .insert(link.publication_uri.clone(), link);
    save_document_sidecar(&sidecar_dir, &key_real, &sidecar).expect("save sidecar");

    assert_eq!(load_document_sidecar(&sidecar_dir, &key_dot), sidecar);
    assert_eq!(load_document_sidecar(&sidecar_dir, &key_parent), sidecar);

    #[cfg(unix)]
    {
        let link_dir = tmp.path().join("linked_notes");
        std::os::unix::fs::symlink(&real_dir, &link_dir).expect("symlink dir");
        let symlinked_file = link_dir.join("essay.md");
        let key_sym = DocumentKey::for_path(&symlinked_file);
        assert_eq!(key_sym, key_real);
        assert_eq!(
            normalize_path_for_document_key(&symlinked_file),
            normalize_path_for_autosave_key(&real_file)
        );
        assert_eq!(load_document_sidecar(&sidecar_dir, &key_sym), sidecar);
    }
}

#[test]
fn given_untitled_sidecar_when_migrated_to_path_then_payload_moves_and_source_is_removed() {
    let tmp = TestDir::new();
    let sidecar_dir = tmp.path().join("documents");
    let from = DocumentKey::untitled("3");
    let to = DocumentKey::for_path(&tmp.path().join("published.md"));

    // Given an untitled draft with two published links on disk
    let mut sidecar = DocumentSidecar::default();
    let link_a = sample_link("pub-a", "3l000000000aa", false);
    let link_b = sample_link("pub-b", "3l000000000bb", true);
    sidecar
        .published_posts
        .insert(link_a.publication_uri.clone(), link_a);
    sidecar
        .published_posts
        .insert(link_b.publication_uri.clone(), link_b);
    save_document_sidecar(&sidecar_dir, &from, &sidecar).expect("save untitled sidecar");
    assert!(sidecar_path(&sidecar_dir, &from).is_file());

    // When migrated to the saved path key
    migrate_document_sidecar(&sidecar_dir, &from, &to).expect("migrate sidecar");

    // Then the path sidecar carries both links and the old untitled file is deleted
    assert!(!sidecar_path(&sidecar_dir, &from).exists());
    assert!(sidecar_path(&sidecar_dir, &to).is_file());
    assert_eq!(load_document_sidecar(&sidecar_dir, &to), sidecar);

    // When migrated to the same key (no-op)
    migrate_document_sidecar(&sidecar_dir, &to, &to).expect("self migrate");
    assert!(sidecar_path(&sidecar_dir, &to).is_file());
    assert_eq!(load_document_sidecar(&sidecar_dir, &to), sidecar);

    // When migrated from a raw unnormalized DocumentKey::Path pointing at the same target file
    let raw_same_target = DocumentKey::Path(tmp.path().join("sub").join("..").join("published.md"));
    assert_ne!(raw_same_target, to);
    migrate_document_sidecar(&sidecar_dir, &raw_same_target, &to).expect("unnormalized self migrate");
    assert!(sidecar_path(&sidecar_dir, &to).is_file());
    assert_eq!(load_document_sidecar(&sidecar_dir, &to), sidecar);

    // When deleted explicitly
    delete_document_sidecar_if_exists(&sidecar_dir, &to);
    assert!(!sidecar_path(&sidecar_dir, &to).exists());
    assert!(dir_entries_sorted(&sidecar_dir).is_empty());
}

fn sample_substack_draft(origin: &str, draft_id: &str, post_url: Option<&str>) -> SubstackDraftLink {
    SubstackDraftLink {
        publication_url: origin.to_owned(),
        draft_id: draft_id.to_owned(),
        draft_url: format!("{origin}/publish/post/{draft_id}"),
        post_url: post_url.map(str::to_owned),
        created_at: "2026-12-13T12:00:00Z".to_owned(),
        updated_at: "2026-12-13T12:05:00Z".to_owned(),
    }
}

#[test]
fn given_substack_only_sidecar_when_saved_and_migrated_then_persists_and_survives_round_trip() {
    let tmp = TestDir::new();
    let sidecar_dir = tmp.path().join("documents");
    let from = DocumentKey::untitled("7");
    let to = DocumentKey::for_path(&tmp.path().join("essay.md"));

    // Given a sidecar containing only a Substack draft link (zero ATProto posts)
    let mut sidecar = DocumentSidecar::default();
    let draft = sample_substack_draft("https://alexis.substack.com", "424242", None);
    sidecar
        .substack_drafts
        .insert(draft.publication_url.clone(), draft);
    assert!(!sidecar.is_empty());

    // When saved under the untitled key and migrated on Save As
    save_document_sidecar(&sidecar_dir, &from, &sidecar).expect("save substack sidecar");
    assert!(sidecar_path(&sidecar_dir, &from).is_file());
    migrate_document_sidecar(&sidecar_dir, &from, &to).expect("migrate substack sidecar");

    // Then the migrated path sidecar preserves the Substack draft link cleanly
    assert!(!sidecar_path(&sidecar_dir, &from).exists());
    assert!(sidecar_path(&sidecar_dir, &to).is_file());
    assert_eq!(load_document_sidecar(&sidecar_dir, &to), sidecar);
}

#[test]
fn given_legacy_v1_sidecar_json_without_substack_drafts_when_loaded_then_defaults_empty() {
    let tmp = TestDir::new();
    let sidecar_dir = tmp.path().join("documents");
    fs::create_dir_all(&sidecar_dir).expect("mkdir sidecar dir");
    let key = DocumentKey::for_path(&tmp.path().join("legacy.md"));
    let legacy_json = r#"{
        "version": 1,
        "published_posts": {
            "at://did:plc:alice/site.standard.publication/offprint": {
                "publication_uri": "at://did:plc:alice/site.standard.publication/offprint",
                "document_uri": "at://did:plc:alice/site.standard.document/3l0000000001a",
                "rkey": "3l0000000001a",
                "path": "/3l0000000001a",
                "format": "offprint",
                "published_at": "2026-12-13T12:00:00Z",
                "updated_at": "2026-12-13T12:00:00Z"
            }
        }
    }"#;
    fs::write(sidecar_path(&sidecar_dir, &key), legacy_json).expect("write legacy json");

    let loaded = load_document_sidecar(&sidecar_dir, &key);
    assert_eq!(loaded.version, DOCUMENT_SIDECAR_SCHEMA_VERSION);
    assert_eq!(loaded.published_posts.len(), 1);
    assert!(loaded.substack_drafts.is_empty());
    assert!(!loaded.is_empty());
}

// =========================================================================
// Level 2 stateless PBTs (combinatorial exploration & algebraic invariants)
// =========================================================================

fn arb_segment() -> impl Strategy<Value = String> {
    "[a-z0-9_-]{1,8}"
}

fn arb_published_post_link() -> impl Strategy<Value = PublishedPostLink> {
    (
        prop_oneof![Just("leaflet-a"), Just("offprint-b"), Just("greengale-c")],
        1u32..100_000,
        any::<bool>(),
    )
        .prop_map(|(pub_name, seed, has_gg)| {
            let rkey = format!("3l{seed:011x}");
            sample_link(pub_name, &rkey, has_gg)
        })
}

fn arb_substack_draft_link() -> impl Strategy<Value = SubstackDraftLink> {
    (
        prop_oneof![
            Just("https://alexis.substack.com"),
            Just("https://notes.example.org"),
        ],
        1u32..100_000,
        any::<bool>(),
    )
        .prop_map(|(origin, seed, has_post_url)| {
            let draft_id = format!("{seed}");
            let post_url = has_post_url.then(|| format!("{origin}/p/post-{seed}"));
            sample_substack_draft(origin, &draft_id, post_url.as_deref())
        })
}

fn arb_sidecar() -> impl Strategy<Value = DocumentSidecar> {
    (
        prop::collection::vec(arb_published_post_link(), 0..4),
        prop::collection::vec(arb_substack_draft_link(), 0..3),
    )
        .prop_map(|(links, drafts)| {
            let mut published_posts = BTreeMap::new();
            for link in links {
                published_posts.insert(link.publication_uri.clone(), link);
            }
            let mut substack_drafts = BTreeMap::new();
            for draft in drafts {
                substack_drafts.insert(draft.publication_url.clone(), draft);
            }
            DocumentSidecar {
                version: DOCUMENT_SIDECAR_SCHEMA_VERSION,
                published_posts,
                substack_drafts,
            }
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 64,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_path_normalization_equivalence_idempotence_and_key_unification(
        dir_a in arb_segment(),
        dir_b in arb_segment(),
        file_stem in arb_segment(),
        create_file in any::<bool>(),
    ) {
        let tmp = TestDir::new();
        let base_dir = tmp.path().join(&dir_a);
        fs::create_dir_all(&base_dir).expect("mkdir base_dir");

        let direct = base_dir.join(&dir_b).join(format!("{file_stem}.md"));
        if create_file {
            fs::create_dir_all(direct.parent().expect("parent")).expect("mkdir nested");
            fs::write(&direct, "body").expect("write");
        }
        let lexical_variant = base_dir
            .join(".")
            .join(&dir_b)
            .join("temp_sub")
            .join("..")
            .join(".")
            .join(format!("{file_stem}.md"));

        let norm_direct = normalize_path_for_document_key(&direct);
        let norm_variant = normalize_path_for_document_key(&lexical_variant);

        // Lexical equivalence
        prop_assert_eq!(&norm_direct, &norm_variant);
        // Exact delegation parity with autosave normalization
        prop_assert_eq!(&norm_direct, &normalize_path_for_autosave_key(&direct));
        prop_assert_eq!(&norm_variant, &normalize_path_for_autosave_key(&lexical_variant));
        // Idempotence: normalize(normalize(p)) == normalize(p)
        prop_assert_eq!(normalize_path_for_document_key(&norm_direct), norm_direct.clone());

        let key_a = DocumentKey::for_path(&direct);
        let key_b = DocumentKey::for_path(&lexical_variant);
        prop_assert_eq!(&key_a, &key_b);
        prop_assert_eq!(key_a.stem(), key_b.stem());
        prop_assert_eq!(key_a.stem().len(), 64);
        prop_assert_eq!(key_a.autosave_filename(), autosave_filename_for_path(&direct));
        prop_assert_eq!(key_a.sidecar_filename(), format!("{}.json", key_a.stem()));
    }

    #[test]
    fn pbt_sidecar_save_load_empty_delete_round_trip_leaves_zero_tmp_orphans(
        updates in prop::collection::vec(arb_sidecar(), 1..8),
        is_untitled in any::<bool>(),
        slot_num in 1u32..500,
    ) {
        let tmp = TestDir::new();
        let sidecar_dir = tmp.path().join("documents");
        let key = if is_untitled {
            DocumentKey::untitled(slot_num.to_string())
        } else {
            DocumentKey::for_path(&tmp.path().join(format!("doc-{slot_num}.md")))
        };

        for sidecar in &updates {
            save_document_sidecar(&sidecar_dir, &key, sidecar).expect("save_document_sidecar");
            let loaded = load_document_sidecar(&sidecar_dir, &key);
            prop_assert_eq!(&loaded, sidecar);

            let path = sidecar_path(&sidecar_dir, &key);
            let entries = dir_entries_sorted(&sidecar_dir);
            prop_assert!(
                entries.iter().all(|name| !name.ends_with(".tmp")),
                "found orphan temp file in {:?}",
                entries
            );
            if sidecar.is_empty() {
                prop_assert!(!path.exists());
                prop_assert!(entries.is_empty());
            } else {
                prop_assert!(path.is_file());
                prop_assert_eq!(entries, vec![key.sidecar_filename()]);
            }
        }
    }

    #[test]
    fn pbt_migrate_document_sidecar_handles_distinct_and_identical_keys(
        from_sidecar in arb_sidecar(),
        to_initial in arb_sidecar(),
        same_target in any::<bool>(),
        from_untitled in any::<bool>(),
        to_untitled in any::<bool>(),
    ) {
        let tmp = TestDir::new();
        let sidecar_dir = tmp.path().join("documents");
        let from_key = if from_untitled {
            DocumentKey::untitled("1")
        } else {
            DocumentKey::for_path(&tmp.path().join("source.md"))
        };
        let to_key = if same_target {
            if from_untitled {
                DocumentKey::untitled("1")
            } else {
                DocumentKey::for_path(&tmp.path().join(".").join("source.md"))
            }
        } else if to_untitled {
            DocumentKey::untitled("2")
        } else {
            DocumentKey::for_path(&tmp.path().join("dest.md"))
        };

        if !same_target {
            save_document_sidecar(&sidecar_dir, &to_key, &to_initial).expect("seed dest");
        }
        save_document_sidecar(&sidecar_dir, &from_key, &from_sidecar).expect("seed source");

        migrate_document_sidecar(&sidecar_dir, &from_key, &to_key).expect("migrate");

        let entries = dir_entries_sorted(&sidecar_dir);
        prop_assert!(entries.iter().all(|name| !name.ends_with(".tmp")));

        if same_target {
            prop_assert_eq!(load_document_sidecar(&sidecar_dir, &from_key), from_sidecar);
        } else {
            prop_assert!(!sidecar_path(&sidecar_dir, &from_key).exists());
            let expected_to = if from_sidecar.is_empty() {
                to_initial
            } else {
                from_sidecar
            };
            prop_assert_eq!(load_document_sidecar(&sidecar_dir, &to_key), expected_to);
        }
    }

    #[test]
    fn pbt_next_free_untitled_slot_across_avoids_all_autosave_sidecar_and_live_slots(
        auto_slots in prop::collection::btree_set(1u64..40, 0..8),
        sidecar_slots in prop::collection::btree_set(1u64..40, 0..8),
        in_use_slots in prop::collection::btree_set(1u64..40, 0..8),
    ) {
        let tmp = TestDir::new();
        let autosave_dir = tmp.path().join("autosave");
        let sidecar_dir = tmp.path().join("documents");
        fs::create_dir_all(&autosave_dir).expect("mkdir autosave");
        fs::create_dir_all(&sidecar_dir).expect("mkdir sidecar");

        for n in &auto_slots {
            fs::write(autosave_dir.join(format!("untitled-{n}.md")), "draft").expect("write auto");
        }
        for n in &sidecar_slots {
            fs::write(sidecar_dir.join(format!("untitled-{n}.json")), "{}").expect("write sidecar");
        }
        // Plant non-matching noise files that must be ignored by slot listing.
        fs::write(sidecar_dir.join("untitled-.json"), "{}").expect("write noise 1");
        fs::write(sidecar_dir.join("untitled-1.2.json"), "{}").expect("write noise 2");
        fs::write(sidecar_dir.join("deadbeef.json"), "{}").expect("write noise 3");
        fs::write(sidecar_dir.join("untitled-99.md"), "wrong ext").expect("write noise 4");

        let expected_listed: Vec<String> = sidecar_slots.iter().map(u64::to_string).collect();
        prop_assert_eq!(list_untitled_sidecar_slots(&sidecar_dir), expected_listed);

        let in_use: HashSet<String> = in_use_slots.iter().map(u64::to_string).collect();
        let allocated = next_free_untitled_slot_across(&autosave_dir, &sidecar_dir, &in_use);
        let allocated_num: u64 = allocated.parse().expect("numeric slot");

        let all_used: BTreeSet<u64> = auto_slots
            .iter()
            .chain(sidecar_slots.iter())
            .chain(in_use_slots.iter())
            .copied()
            .collect();
        let expected_next = all_used.iter().copied().max().unwrap_or(0) + 1;
        prop_assert_eq!(allocated_num, expected_next);
        prop_assert!(!all_used.contains(&allocated_num));
    }
}
