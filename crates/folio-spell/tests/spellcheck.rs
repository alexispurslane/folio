use folio_core::{BlockData, DocumentBuffer};
use folio_spell::{
    CheckContext, DocNgramModel, GhostKind, PROPER_NOUN_ONLY, PersonalDictionary,
    SharedSpellCache, SpellDictionary, SpellJob, SpellWorker, check_block_spelling,
    predict_word_ghost, tokenize_prose_block, word_ending_at,
};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn test_dict() -> SpellDictionary {
    let entries: Vec<(&str, u64)> = vec![
        ("a", 1),
        ("about", 1),
        ("actual", 1),
        ("analysis", 1),
        ("and", 1),
        ("another", 1),
        ("apophatic", 3),
        ("aufhebung", 3),
        ("being", 1),
        ("coherentism", 3),
        ("compatibilism", 3),
        ("dasein", 3),
        ("deduction", 1),
        ("deterritorialization", 3),
        ("différance", 3),
        ("differance", 3),
        ("document", 1),
        ("down", 1),
        ("eliminativism", 3),
        ("epistemology", 2),
        ("epoché", 3),
        ("epoche", 3),
        ("error", 1),
        ("eudaimonia", 3),
        ("far", 1),
        ("for", 1),
        ("foundationalism", 3),
        ("haecceity", 3),
        ("heidegger", 3 | PROPER_NOUN_ONLY),
        ("hylomorphism", 3),
        ("in", 1),
        ("is", 1),
        ("kant", 2 | PROPER_NOUN_ONLY),
        ("lot", 1),
        ("mereological", 3),
        ("mereology", 3),
        ("noema", 3),
        ("non", 1),
        ("of", 1),
        ("ontology", 2),
        ("paraconsistent", 3),
        ("phenomenology", 2),
        ("philosophy", 1),
        ("phronesis", 3),
        ("quiddity", 3),
        ("receive", 1),
        ("reductive", 2),
        ("see", 1),
        ("separate", 1),
        ("sublation", 3),
        ("supervenience", 3),
        ("the", 1),
        ("theology", 2),
        ("transcendental", 2),
        ("with", 1),
        ("world", 1),
    ];
    SpellDictionary::from_entries(entries)
}

#[test]
fn dictionary_checks_obscure_philosophy_compounds_possessives_proper_nouns_and_cited_authors() {
    let dict = test_dict();
    let empty = CheckContext::empty();

    assert!(dict.check_word("haecceity", &empty));
    assert!(dict.check_word("mereological", &empty));
    assert!(dict.check_word("différance", &empty));
    assert!(dict.check_word("differance", &empty));
    assert!(dict.check_word("non-reductive", &empty));
    assert!(dict.check_word("being-in-the-world", &empty));
    assert!(dict.check_word("Kant's", &empty));
    assert!(dict.check_word("Kant\u{2019}s", &empty));
    assert!(dict.check_word("Heidegger", &empty));

    // Proper-noun-only entries reject lowercase and suggest capitalized form first.
    assert!(!dict.check_word("heidegger", &empty));
    let case_sugg = dict.suggest("heidegger", 5, &empty);
    assert_eq!(case_sugg.first().map(String::as_str), Some("Heidegger"));

    // Cited scholar surnames are automatically accepted when capitalized.
    let mut authors = HashSet::new();
    authors.insert("brandom".to_owned());
    authors.insert("merleau-ponty".to_owned());
    let empty_set = HashSet::new();
    let ctx = CheckContext {
        personal: &empty_set,
        session_ignore: &empty_set,
        cited_authors: &authors,
    };
    assert!(dict.check_word("Brandom", &ctx));
    assert!(dict.check_word("Brandom's", &ctx));
    assert!(dict.check_word("Merleau-Ponty", &ctx));
    assert!(!dict.check_word("brandom", &ctx));
}

#[test]
fn suggestions_rank_common_transpositions_splits_and_technical_terms_accurately() {
    let dict = test_dict();
    let empty = CheckContext::empty();

    // Transposition (Damerau-Levenshtein distance 1) ranks Tier-1 "the" first.
    assert_eq!(
        dict.suggest("teh", 5, &empty).first().map(String::as_str),
        Some("the")
    );
    assert_eq!(
        dict.suggest("recieve", 5, &empty).first().map(String::as_str),
        Some("receive")
    );

    // Long technical philosophy typos (20+ chars) succeed without automaton memory failure.
    assert_eq!(
        dict.suggest("hylomoprhism", 5, &empty)
            .first()
            .map(String::as_str),
        Some("hylomorphism")
    );
    assert_eq!(
        dict.suggest("deterritorializaton", 5, &empty)
            .first()
            .map(String::as_str),
        Some("deterritorialization")
    );

    // Preserves Title Case on corrections.
    assert_eq!(
        dict.suggest("Philosohy", 5, &empty)
            .first()
            .map(String::as_str),
        Some("Philosophy")
    );

    // Split-word suggestion for missing space between common words.
    assert!(
        dict.suggest("alot", 5, &empty)
            .iter()
            .any(|s| s == "a lot"),
        "expected 'a lot' suggestion for 'alot'"
    );
}

#[test]
fn tokenizer_skips_code_math_citations_urls_dois_acronyms_roman_numerals_and_non_prose_blocks() {
    let dict = test_dict();
    let empty = CheckContext::empty();

    let para = BlockData::text(
        "Kant's `foo_bar_baz` analysis $x + y = z$ in [@heidegger1927, p. 42] \
         see https://example.org/xyzzy and 10.48550/arXiv.2305.10403 for HTTP XIV \
         with [mereological](https://notaword.example/blarg) and philosohy.",
    );
    let tokens = tokenize_prose_block(&para);
    let words: Vec<&str> = tokens.iter().map(|t| t.text.as_str()).collect();
    assert!(words.contains(&"Kant's"));
    assert!(words.contains(&"mereological"));
    assert!(words.contains(&"philosohy"));
    assert!(!words.iter().any(|w| w.contains("foo_bar")));
    assert!(!words.iter().any(|w| w.contains("heidegger1927")));
    assert!(!words.iter().any(|w| w.contains("xyzzy")));
    assert!(!words.iter().any(|w| w.contains("blarg")));
    assert!(!words.iter().any(|w| w.contains("arXiv")));
    assert!(!words.contains(&"HTTP"));
    assert!(!words.contains(&"XIV"));

    let (spans, minimap) = check_block_spelling(&para, &dict, &empty);
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].word, "philosohy");
    assert_eq!(&para.editable_text()[spans[0].raw_range.clone()], "philosohy");
    assert_eq!(minimap.iter().filter(|w| w.is_error).count(), 1);

    // Non-prose blocks produce zero spelling errors.
    let code = BlockData::code("rust", "fn xyzzy_blarg() {}");
    assert!(check_block_spelling(&code, &dict, &empty).0.is_empty());
    let latex = BlockData::latex(r"\frac{\xyzzy}{\blarg}");
    assert!(check_block_spelling(&latex, &dict, &empty).0.is_empty());
}

#[test]
fn ghost_prediction_uses_document_bigrams_prefix_completion_and_end_of_word_autocorrect() {
    let dict = test_dict();
    let empty = CheckContext::empty();

    let mut ngrams = DocNgramModel::default();
    ngrams.record_tokens(&["transcendental", "deduction", "transcendental", "deduction"]);

    // 1. Document bigram predicts "deduction" after "transcendental ded|".
    let para1 = BlockData::text("transcendental ded");
    let (prev1, cur1) = word_ending_at(&para1, para1.editable_text().len()).expect("active word");
    assert_eq!(prev1.as_deref(), Some("transcendental"));
    let g1 = predict_word_ghost(0, prev1.as_deref(), &cur1, &dict, &ngrams, &empty)
        .expect("bigram ghost");
    assert_eq!(g1.kind, GhostKind::Completion);
    assert_eq!(g1.replacement, "deduction");

    // 2. Unfinished technical word prefix predicts FST completion ("phenomenol|" -> "phenomenology").
    let para2 = BlockData::text("The phenomenol");
    let (prev2, cur2) = word_ending_at(&para2, para2.editable_text().len()).expect("active word");
    let g2 = predict_word_ghost(0, prev2.as_deref(), &cur2, &dict, &ngrams, &empty)
        .expect("prefix completion ghost");
    assert_eq!(g2.kind, GhostKind::Completion);
    assert_eq!(g2.replacement, "phenomenology");

    // 3. Misspelled word at end of typing shows Autocorrect ghost ("hylomoprhism|" -> "hylomorphism").
    let para3 = BlockData::text("About hylomoprhism");
    let (prev3, cur3) = word_ending_at(&para3, para3.editable_text().len()).expect("active word");
    let g3 = predict_word_ghost(0, prev3.as_deref(), &cur3, &dict, &ngrams, &empty)
        .expect("autocorrect ghost");
    assert_eq!(g3.kind, GhostKind::Autocorrect);
    assert_eq!(g3.replacement, "hylomorphism");

    // 4. Already-valid common word does not flicker a spurious ghost.
    let para4 = BlockData::text("about the");
    let (prev4, cur4) = word_ending_at(&para4, para4.editable_text().len()).expect("active word");
    assert!(predict_word_ghost(0, prev4.as_deref(), &cur4, &dict, &ngrams, &empty).is_none());
}

#[test]
fn personal_dictionary_persists_atomically_and_deduplicates() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("folio").join("dictionary.txt");

    let mut pd = PersonalDictionary::load_from_path(&path);
    assert!(pd.words().is_empty());
    assert!(pd.add_word("MyNeologism"));
    assert!(!pd.add_word("MyNeologism"));
    pd.add_word("xenophenomenology");
    pd.save_to_path(&path).expect("save personal dictionary");

    let reloaded = PersonalDictionary::load_from_path(&path);
    assert!(reloaded.contains("MyNeologism"));
    assert!(reloaded.contains("xenophenomenology"));
    assert_eq!(reloaded.words().len(), 2);
}

#[test]
fn spell_worker_populates_cache_minimap_and_ngrams_viewport_first_off_ui_thread() {
    let dict = Arc::new(test_dict());
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));

    let mut md = String::new();
    for i in 0..200 {
        if i == 5 {
            md.push_str("Transcendental deduction and philosohy in ontology.\n\n");
        } else if i == 150 {
            md.push_str("Another hylomoprhism error far down the document.\n\n");
        } else {
            md.push_str("Transcendental deduction is mereological philosophy.\n\n");
        }
    }
    let doc = DocumentBuffer::from_markdown(&md);
    let snap = doc.snapshot();
    let gen5 = snap.block(5).generation;

    worker.submit(SpellJob {
        snapshot: snap,
        viewport_blocks: 0..20,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });

    let deadline = Instant::now() + Duration::from_secs(3);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }

    let spans5 = cache
        .block_spans(gen5, 1)
        .expect("block 5 must be cached");
    assert_eq!(spans5.len(), 1);
    assert_eq!(spans5[0].word, "philosohy");

    let issues = cache.doc_issues();
    assert_eq!(issues.len(), 2);
    assert_eq!(issues[0].block, 5);
    assert_eq!(issues[0].word, "philosohy");
    assert_eq!(issues[1].block, 150);
    assert_eq!(issues[1].word, "hylomoprhism");

    let minimap = cache.minimap();
    assert_eq!(minimap.blocks.len(), doc.block_count());
    assert!(minimap.blocks[5].words.iter().any(|w| w.is_error));

    let ngrams = cache.ngrams();
    assert!(ngrams.bigram_followers("transcendental").contains(&"deduction"));
}

#[test]
fn compiled_wiktionary_scowl_fst_hits_obscure_philosophy_rejects_typos_and_stays_fast() {
    let Some(dict) = SpellDictionary::load_default() else {
        // Only runs when FOLIO_DICT_DIR (or bundled en.fst) is available.
        return;
    };
    let empty = CheckContext::empty();
    assert!(dict.len() > 800_000, "expected >800k words, got {}", dict.len());

    let phil_words = [
        "haecceity", "quiddity", "apophatic", "kataphatic", "cataphatic",
        "hylomorphism", "mereology", "mereological", "epiphenomenalism", "supervenience",
        "sublation", "aufhebung", "dasein", "noumenal", "noumenon", "phenomenal",
        "phronesis", "eudaimonia", "aporia", "praxis", "episteme", "anamnesis",
        "akrasia", "ataraxia", "noema", "noesis", "epoche", "epoché",
        "deontic", "paraconsistent", "panpsychism", "eliminativism", "fideism",
        "occasionalism", "compatibilism", "incompatibilism", "nomological", "indexical",
        "extensionality", "intensionality", "soteriology", "theodicy", "eschatology",
        "hermeneutics", "teleological", "solipsism", "immanence", "transcendence",
        "deterritorialization", "rhizomatic", "différance", "differance", "pharmakon",
        "jouissance", "sinthome", "lebenswelt", "zuhandenheit", "vorhandenheit",
        "mitsein", "paralogism", "antinomy", "syllogism", "enthymeme", "elenchus",
        "henology", "monadology", "perspectivism", "foundationalism", "coherentism",
        "reliabilism", "internalism", "externalism", "qualia", "quale", "intentionality",
        "alterity", "ipseity", "aseity", "conatus", "telos", "techne", "poiesis",
        "oikos", "polis", "nomos", "physis", "logos", "mythos", "kairos",
    ];
    let phil_missing: Vec<&str> = phil_words
        .iter()
        .copied()
        .filter(|w| !dict.check_word(w, &empty))
        .collect();
    assert!(
        phil_missing.is_empty(),
        "missing curated philosophy terms: {phil_missing:?}"
    );

    // 61 UNCURATED obscure academic/theological/mathematical/rhetorical terms from Wiktionary/SCOWL.
    let uncurated_obscure = [
        "synderesis", "synechism", "tychism", "agapism", "panentheism", "henotheism",
        "monolatry", "docetism", "Pelagianism", "Semi-Pelagianism", "Jansenism", "Molinism",
        "Socinianism", "antinomianism", "supralapsarianism", "infralapsarianism",
        "latitudinarianism", "ultramontanism", "Gallicanism", "Erastianism",
        "psychologism", "logicism", "formalism", "finitism", "ultrafinitism",
        "predicativism", "impredicativity", "mereotopology", "endofunctor",
        "homomorphism", "diffeomorphism", "homeomorphism", "catamorphism", "anamorphism",
        "isomorphism", "epimorphism", "monomorphism", "automorphism", "bijection",
        "prolegomena", "prolegomenon", "florilegium", "vademecum", "zeitgeist",
        "bildungsroman", "künstlerroman", "ekphrasis", "synecdoche", "metonymy",
        "catachresis", "anacoluthon", "chiasmus", "zeugma", "aposiopesis", "paraleipsis",
        "epanalepsis", "anadiplosis", "polyptoton", "hendiadys", "litotes", "enallage",
    ];
    let unc_missing: Vec<&str> = uncurated_obscure
        .iter()
        .copied()
        .filter(|w| !dict.check_word(w, &empty))
        .collect();
    assert!(
        unc_missing.len() <= 3,
        "too many uncurated obscure terms missed ({}/{}): {unc_missing:?}",
        unc_missing.len(),
        uncurated_obscure.len()
    );

    // Common and technical typos must be rejected.
    let typos = [
        "teh", "adn", "recieve", "seperate", "definately", "occured", "philosohy",
        "epistmology", "hylomoprhism", "mereologcal", "phenomenolgy", "accomodate",
        "untill", "wierd", "thier", "becuase", "arguement", "independant",
        "neccessary", "existance", "knowlege", "langauge", "managment", "realy",
        "sence", "tommorow", "truely", "writting", "heideger", "spinozza",
        "kierkegard", "wittgenstien", "derrrida", "foucualt", "nietzche",
        "schopenhuer", "apophtic", "supervenince", "subaltion", "compatablism",
        "eliminatvism", "paraconsistant", "deontik", "eudamonia", "phronessis",
        "akrazia", "ataraxya", "noemma", "solipism", "teleologcal", "hte", "taht", "wiht",
    ];
    let leaked: Vec<&str> = typos
        .iter()
        .copied()
        .filter(|w| dict.check_word(w, &empty))
        .collect();
    assert!(
        leaked.is_empty(),
        "typos leaked through dictionary: {leaked:?}"
    );

    // Proper-noun capitalization guard & suggestions on the full 1M-word FST.
    assert!(dict.check_word("Heidegger", &empty));
    assert!(!dict.check_word("heidegger", &empty));
    assert_eq!(
        dict.suggest("heidegger", 5, &empty).first().map(String::as_str),
        Some("Heidegger")
    );
    assert_eq!(
        dict.suggest("teh", 5, &empty).first().map(String::as_str),
        Some("the")
    );
    assert_eq!(
        dict.suggest("recieve", 5, &empty).first().map(String::as_str),
        Some("receive")
    );
    assert_eq!(
        dict.suggest("hylomoprhism", 5, &empty)
            .first()
            .map(String::as_str),
        Some("hylomorphism")
    );

    let t_sugg = Instant::now();
    let _ = dict.suggest("epistmology", 5, &empty);
    let sugg_ms = t_sugg.elapsed().as_secs_f64() * 1000.0;
    assert!(sugg_ms < 25.0, "single suggestion took {sugg_ms:.2} ms");

    // 200,000-word manuscript lookup speed test.
    let sample_para = BlockData::text(
        "Transcendental phenomenology investigates the intentionality of consciousness, \
         supervenience, mereological paraconsistent logic, hylomorphism, and apophatic theology \
         across Heidegger's Dasein and Kant's deduction in everyday writing.",
    );
    let tokens = tokenize_prose_block(&sample_para);
    let reps = 200_000 / tokens.len().max(1);
    let t0 = Instant::now();
    let mut checked = 0usize;
    for _ in 0..reps {
        for tok in &tokens {
            assert!(dict.check_word(&tok.text, &empty));
            checked += 1;
        }
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "Full 1M-word FST: checked {checked} words in {elapsed_ms:.1} ms ({:.0} ns/word), suggestion={sugg_ms:.2} ms, uncurated_miss={unc_missing:?}",
        (elapsed_ms * 1_000_000.0) / checked as f64
    );
    assert!(
        elapsed_ms < 300.0,
        "200k-word spellcheck took {elapsed_ms:.1} ms"
    );
}
