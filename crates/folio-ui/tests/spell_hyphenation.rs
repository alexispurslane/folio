//! End-to-end specification verifying that typographic Liang auto-hyphenation never mutates
//! document text and that auto-hyphenated words spellcheck as one single word.

use folio_core::{BlockData, DocumentBuffer, project_block_data};
use folio_spell::{
    CheckContext, SharedSpellCache, SpellDictionary, SpellJob, SpellWorker, check_block_spelling,
};
use folio_typo::{AlignmentMode, FontLibrary, ParagraphLayoutEngine, TypographyConfig};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn wait_for_spell_settle(worker: &SpellWorker) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while worker.has_pending_work() {
        assert!(Instant::now() < deadline, "SpellWorker timed out");
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn typographic_auto_hyphenation_never_mutates_text_and_spellchecks_as_one_word() {
    let raw = "Extraordinary phenomenology demonstrates justification alongside phenomenolgy.";
    let doc = DocumentBuffer::from_blocks(vec![BlockData::text(raw)]);

    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let proj = project_block_data(&doc.block(0).data, None, |_| None);
    let cfg = TypographyConfig {
        measure_px: 150.0,
        alignment: AlignmentMode::Justified,
        enable_hyphenation: true,
        ..TypographyConfig::default()
    };
    let laid = engine.layout_projection(&proj, &cfg);
    assert!(
        laid.lines.iter().any(|l| l.ends_with_hyphen),
        "narrow justified measure must trigger at least one Liang auto-hyphenation break"
    );

    // Visual Liang hyphenation must never leak into DocumentBuffer text or saved Markdown.
    assert_eq!(doc.block_text(0), raw);
    assert_eq!(doc.to_markdown().trim(), raw);

    let dict = Arc::new(SpellDictionary::from_entries([
        ("extraordinary", 1),
        ("phenomenology", 2),
        ("demonstrates", 1),
        ("justification", 1),
        ("alongside", 1),
    ]));
    let empty = CheckContext::empty();
    let (spans, _) = check_block_spelling(&doc.block(0).data, &dict, &empty);
    assert_eq!(
        spans.len(),
        1,
        "valid auto-hyphenated words must spellcheck as one word; got {spans:?}"
    );
    assert_eq!(spans[0].word, "phenomenolgy");
    assert_eq!(&raw[spans[0].raw_range.clone()], "phenomenolgy");

    // SpellWorker must match `check_block_spelling` identically.
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..1,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    wait_for_spell_settle(&worker);
    let issues = cache.doc_issues();
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].word, "phenomenolgy");
    assert_eq!(issues[0].raw_range, spans[0].raw_range);
}
