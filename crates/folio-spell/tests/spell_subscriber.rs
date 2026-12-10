use folio_core::{
    DocIndexSubscriber, DocPos, DocumentBuffer, DocumentIndexHub, EditOrigin, SharedDocument,
};
use folio_spell::{SharedSpellCache, SpellDictionary, SpellWorker};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_idle(worker: &SpellWorker) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!worker.has_pending_work(), "spell worker did not settle");
}

#[test]
fn spell_worker_subscribes_to_document_hub_and_reacts_to_cited_authors_and_enabled() {
    let dict = Arc::new(SpellDictionary::from_entries([
        ("hello", 100),
        ("world", 100),
        ("paper", 100),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = Arc::new(SpellWorker::spawn(dict, Arc::clone(&cache)));

    let hub = DocumentIndexHub::new();
    hub.register(Arc::clone(&worker) as Arc<dyn DocIndexSubscriber>);

    let shared = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("hello world"),
        Arc::clone(&hub),
    );
    hub.activate_document(1, shared.snapshot(), 0..1);
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());

    // Edit adds an unknown capitalized surname without any manual submit() call.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 11), " Knuth");
    });
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);
    assert_eq!(cache.doc_issues()[0].word, "Knuth");

    // Updating cited authors reruns against the held snapshot and clears the issue.
    let mut authors = HashSet::new();
    authors.insert("knuth".to_owned());
    worker.set_cited_authors(Arc::new(authors));
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());

    // Disabling spellcheck clears outputs immediately on next edit.
    shared.edit(EditOrigin::User, |doc| {
        doc.insert_text(DocPos::new(0, 17), " zzzbad");
    });
    wait_idle(&worker);
    assert_eq!(cache.doc_issues().len(), 1);

    worker.set_enabled(false);
    wait_idle(&worker);
    assert!(cache.doc_issues().is_empty());
}
