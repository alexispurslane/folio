use folio_core::{BlockData, DocumentBuffer};
use folio_spell::{
    CheckContext, DEFAULT_GHOST_MIN_CHARS, DocNgramModel, GhostKind, PROPER_NOUN_ONLY,
    PersonalDictionary, SharedSpellCache, SpellDictionary, SpellJob, SpellWorker, WordGhostInput,
    check_block_spelling, predict_word_ghost, tokenize_prose_block, word_ending_at,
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
        dict.suggest("recieve", 5, &empty)
            .first()
            .map(String::as_str),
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
        dict.suggest("alot", 5, &empty).iter().any(|s| s == "a lot"),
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
    assert_eq!(
        &para.editable_text()[spans[0].raw_range.clone()],
        "philosohy"
    );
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
    let g1 = predict_word_ghost(
        WordGhostInput {
            block: 0,
            prev_word: prev1.as_deref(),
            typed_word: &cur1,
            min_chars: DEFAULT_GHOST_MIN_CHARS,
        },
        &dict,
        &ngrams,
        &empty,
    )
    .expect("bigram ghost");
    assert_eq!(g1.kind, GhostKind::Completion);
    assert_eq!(g1.replacement, "deduction");

    // 2. Unfinished technical word prefix predicts FST completion ("phenomenol|" -> "phenomenology").
    let para2 = BlockData::text("The phenomenol");
    let (prev2, cur2) = word_ending_at(&para2, para2.editable_text().len()).expect("active word");
    let g2 = predict_word_ghost(
        WordGhostInput {
            block: 0,
            prev_word: prev2.as_deref(),
            typed_word: &cur2,
            min_chars: DEFAULT_GHOST_MIN_CHARS,
        },
        &dict,
        &ngrams,
        &empty,
    )
    .expect("prefix completion ghost");
    assert_eq!(g2.kind, GhostKind::Completion);
    assert_eq!(g2.replacement, "phenomenology");

    // 3. Misspelled word at end of typing shows Autocorrect ghost ("hylomoprhism|" -> "hylomorphism").
    let para3 = BlockData::text("About hylomoprhism");
    let (prev3, cur3) = word_ending_at(&para3, para3.editable_text().len()).expect("active word");
    let g3 = predict_word_ghost(
        WordGhostInput {
            block: 0,
            prev_word: prev3.as_deref(),
            typed_word: &cur3,
            min_chars: DEFAULT_GHOST_MIN_CHARS,
        },
        &dict,
        &ngrams,
        &empty,
    )
    .expect("autocorrect ghost");
    assert_eq!(g3.kind, GhostKind::Autocorrect);
    assert_eq!(g3.replacement, "hylomorphism");

    // 4. Already-valid common word does not flicker a spurious ghost.
    let para4 = BlockData::text("about the");
    let (prev4, cur4) = word_ending_at(&para4, para4.editable_text().len()).expect("active word");
    assert!(
        predict_word_ghost(
            WordGhostInput {
                block: 0,
                prev_word: prev4.as_deref(),
                typed_word: &cur4,
                min_chars: DEFAULT_GHOST_MIN_CHARS,
            },
            &dict,
            &ngrams,
            &empty,
        )
        .is_none()
    );
}

#[test]
fn predict_word_ghost_respects_configured_min_chars_threshold() {
    let dict = test_dict();
    let empty = CheckContext::empty();
    let mut ngrams = DocNgramModel::default();
    ngrams.record_tokens(&["transcendental", "deduction", "transcendental", "deduction"]);

    // 2-character prefix "de" is suppressed at default min_chars = 3, but completes at min_chars = 2.
    let para_short = BlockData::text("transcendental de");
    let (prev_s, cur_s) =
        word_ending_at(&para_short, para_short.editable_text().len()).expect("active word");
    assert!(
        predict_word_ghost(
            WordGhostInput {
                block: 0,
                prev_word: prev_s.as_deref(),
                typed_word: &cur_s,
                min_chars: 3,
            },
            &dict,
            &ngrams,
            &empty,
        )
        .is_none(),
        "2-char prefix must stay hidden when min_chars is 3"
    );
    let g_two = predict_word_ghost(
        WordGhostInput {
            block: 0,
            prev_word: prev_s.as_deref(),
            typed_word: &cur_s,
            min_chars: 2,
        },
        &dict,
        &ngrams,
        &empty,
    )
    .expect("2-char prefix must complete when min_chars is 2");
    assert_eq!(g_two.kind, GhostKind::Completion);
    assert_eq!(g_two.replacement, "deduction");

    // Raising min_chars to 6 hides a 5-char prefix ("haecc") and reveals a 6-char prefix ("haecce").
    let para_five = BlockData::text("About haecc");
    let (prev_5, cur_5) =
        word_ending_at(&para_five, para_five.editable_text().len()).expect("active word");
    assert!(
        predict_word_ghost(
            WordGhostInput {
                block: 0,
                prev_word: prev_5.as_deref(),
                typed_word: &cur_5,
                min_chars: 6,
            },
            &dict,
            &ngrams,
            &empty,
        )
        .is_none(),
        "5-char prefix must stay hidden when min_chars is 6"
    );
    let para_six = BlockData::text("About haecce");
    let (prev_6, cur_6) =
        word_ending_at(&para_six, para_six.editable_text().len()).expect("active word");
    let g_six = predict_word_ghost(
        WordGhostInput {
            block: 0,
            prev_word: prev_6.as_deref(),
            typed_word: &cur_6,
            min_chars: 6,
        },
        &dict,
        &ngrams,
        &empty,
    )
    .expect("6-char prefix must complete when min_chars is 6");
    assert_eq!(g_six.kind, GhostKind::Completion);
    assert_eq!(g_six.replacement, "haecceity");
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

    let spans5 = cache.block_spans(gen5, 1).expect("block 5 must be cached");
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
    assert!(
        ngrams
            .bigram_followers("transcendental")
            .contains(&"deduction")
    );
}

const CURATED_PHILOSOPHY_WORDS: &[&str] = &[
    "haecceity",
    "quiddity",
    "apophatic",
    "kataphatic",
    "cataphatic",
    "hylomorphism",
    "mereology",
    "mereological",
    "epiphenomenalism",
    "supervenience",
    "sublation",
    "aufhebung",
    "dasein",
    "noumenal",
    "noumenon",
    "phenomenal",
    "phronesis",
    "eudaimonia",
    "aporia",
    "praxis",
    "episteme",
    "anamnesis",
    "akrasia",
    "ataraxia",
    "noema",
    "noesis",
    "epoche",
    "epoché",
    "deontic",
    "paraconsistent",
    "panpsychism",
    "eliminativism",
    "fideism",
    "occasionalism",
    "compatibilism",
    "incompatibilism",
    "nomological",
    "indexical",
    "extensionality",
    "intensionality",
    "soteriology",
    "theodicy",
    "eschatology",
    "hermeneutics",
    "teleological",
    "solipsism",
    "immanence",
    "transcendence",
    "deterritorialization",
    "rhizomatic",
    "différance",
    "differance",
    "pharmakon",
    "jouissance",
    "sinthome",
    "lebenswelt",
    "zuhandenheit",
    "vorhandenheit",
    "mitsein",
    "paralogism",
    "antinomy",
    "syllogism",
    "enthymeme",
    "elenchus",
    "henology",
    "monadology",
    "perspectivism",
    "foundationalism",
    "coherentism",
    "reliabilism",
    "internalism",
    "externalism",
    "qualia",
    "quale",
    "intentionality",
    "alterity",
    "ipseity",
    "aseity",
    "conatus",
    "telos",
    "techne",
    "poiesis",
    "oikos",
    "polis",
    "nomos",
    "physis",
    "logos",
    "mythos",
    "kairos",
];

// 61 UNCURATED obscure academic/theological/mathematical/rhetorical terms from Wiktionary/SCOWL.
const UNCURATED_OBSCURE_WORDS: &[&str] = &[
    "synderesis",
    "synechism",
    "tychism",
    "agapism",
    "panentheism",
    "henotheism",
    "monolatry",
    "docetism",
    "Pelagianism",
    "Semi-Pelagianism",
    "Jansenism",
    "Molinism",
    "Socinianism",
    "antinomianism",
    "supralapsarianism",
    "infralapsarianism",
    "latitudinarianism",
    "ultramontanism",
    "Gallicanism",
    "Erastianism",
    "psychologism",
    "logicism",
    "formalism",
    "finitism",
    "ultrafinitism",
    "predicativism",
    "impredicativity",
    "mereotopology",
    "endofunctor",
    "homomorphism",
    "diffeomorphism",
    "homeomorphism",
    "catamorphism",
    "anamorphism",
    "isomorphism",
    "epimorphism",
    "monomorphism",
    "automorphism",
    "bijection",
    "prolegomena",
    "prolegomenon",
    "florilegium",
    "vademecum",
    "zeitgeist",
    "bildungsroman",
    "künstlerroman",
    "ekphrasis",
    "synecdoche",
    "metonymy",
    "catachresis",
    "anacoluthon",
    "chiasmus",
    "zeugma",
    "aposiopesis",
    "paraleipsis",
    "epanalepsis",
    "anadiplosis",
    "polyptoton",
    "hendiadys",
    "litotes",
    "enallage",
];

const COMMON_AND_TECHNICAL_TYPOS: &[&str] = &[
    "teh",
    "adn",
    "recieve",
    "seperate",
    "definately",
    "occured",
    "philosohy",
    "epistmology",
    "hylomoprhism",
    "mereologcal",
    "phenomenolgy",
    "accomodate",
    "untill",
    "wierd",
    "thier",
    "becuase",
    "arguement",
    "independant",
    "neccessary",
    "existance",
    "knowlege",
    "langauge",
    "managment",
    "realy",
    "sence",
    "tommorow",
    "truely",
    "writting",
    "heideger",
    "spinozza",
    "kierkegard",
    "wittgenstien",
    "derrrida",
    "foucualt",
    "nietzche",
    "schopenhuer",
    "apophtic",
    "supervenince",
    "subaltion",
    "compatablism",
    "eliminatvism",
    "paraconsistant",
    "deontik",
    "eudamonia",
    "phronessis",
    "akrazia",
    "ataraxya",
    "noemma",
    "solipism",
    "teleologcal",
    "hte",
    "taht",
    "wiht",
];

#[test]
fn compiled_wiktionary_scowl_fst_hits_obscure_philosophy_rejects_typos_and_stays_fast() {
    let Some(dict) = SpellDictionary::load_default() else {
        // Only runs when FOLIO_DICT_DIR (or bundled en.fst) is available.
        return;
    };
    let empty = CheckContext::empty();
    assert!(
        dict.len() > 800_000,
        "expected >800k words, got {}",
        dict.len()
    );

    let phil_missing: Vec<&str> = CURATED_PHILOSOPHY_WORDS
        .iter()
        .copied()
        .filter(|w| !dict.check_word(w, &empty))
        .collect();
    assert!(
        phil_missing.is_empty(),
        "missing curated philosophy terms: {phil_missing:?}"
    );

    let unc_missing: Vec<&str> = UNCURATED_OBSCURE_WORDS
        .iter()
        .copied()
        .filter(|w| !dict.check_word(w, &empty))
        .collect();
    assert!(
        unc_missing.len() <= 3,
        "too many uncurated obscure terms missed ({}/{}): {unc_missing:?}",
        unc_missing.len(),
        UNCURATED_OBSCURE_WORDS.len()
    );

    let leaked: Vec<&str> = COMMON_AND_TECHNICAL_TYPOS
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
        dict.suggest("heidegger", 5, &empty)
            .first()
            .map(String::as_str),
        Some("Heidegger")
    );
    assert_eq!(
        dict.suggest("teh", 5, &empty).first().map(String::as_str),
        Some("the")
    );
    assert_eq!(
        dict.suggest("recieve", 5, &empty)
            .first()
            .map(String::as_str),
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
    let sugg_budget_ms = if cfg!(debug_assertions) { 250.0 } else { 50.0 };
    assert!(
        sugg_ms < sugg_budget_ms,
        "single suggestion took {sugg_ms:.2} ms (budget {sugg_budget_ms} ms)"
    );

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
    let check_budget_ms = if cfg!(debug_assertions) {
        3000.0
    } else {
        300.0
    };
    assert!(
        elapsed_ms < check_budget_ms,
        "200k-word spellcheck took {elapsed_ms:.1} ms (budget {check_budget_ms} ms)"
    );
}

fn wait_for_worker_settle(worker: &SpellWorker, msg: &str) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while worker.has_pending_work() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!worker.has_pending_work(), "{msg}");
}

fn assert_ngram_ghost_boundaries(dict: &SpellDictionary, empty: &CheckContext<'_>) {
    use folio_spell::ActiveWordGhost;

    // ActiveWordGhost::display_ghost_text renders exact suffix for Completion and arrow for Autocorrect.
    let g_comp = ActiveWordGhost {
        block: 0,
        word_raw_range: 0..10,
        typed: "phenomenol".into(),
        replacement: "phenomenology".into(),
        kind: GhostKind::Completion,
    };
    assert_eq!(g_comp.display_ghost_text(), "ogy");
    let g_fix = ActiveWordGhost {
        block: 0,
        word_raw_range: 0..12,
        typed: "hylomoprhism".into(),
        replacement: "hylomorphism".into(),
        kind: GhostKind::Autocorrect,
    };
    assert_eq!(g_fix.display_ghost_text(), " \u{2192} hylomorphism");

    // N-gram single-char tokens break bigram chains; exact word never self-completes;
    // unigram threshold requires count >= 2 for short words or len >= 7 for singletons.
    let mut ngrams = DocNgramModel::default();
    ngrams.record_tokens(&[
        "transcendental",
        "a",
        "world",
        "transcendental",
        "deduction",
        "transcendental",
        "deduction",
        "transcendental",
        "dialectic",
        "haecceity",
        "about",
        "being",
        "being",
        "world",
        "world",
        "world",
    ]);
    assert!(!ngrams.bigram_followers("transcendental").contains(&"world"));
    assert_eq!(
        ngrams.best_bigram_completion("transcendental", "ded"),
        Some("deduction")
    );
    assert_eq!(
        ngrams.best_bigram_completion("transcendental", "deduction"),
        None,
        "exact bigram match must not self-complete"
    );
    assert_eq!(
        ngrams.best_unigram_completion("haecc"),
        Some("haecceity"),
        "long 7+ char singleton unigram completes"
    );
    assert_eq!(
        ngrams.best_unigram_completion("abou"),
        None,
        "short singleton unigram below count 2 must not complete"
    );
    assert_eq!(
        ngrams.best_unigram_completion("bei"),
        Some("being"),
        "short unigram with count >= 2 completes"
    );
    assert_eq!(
        ngrams.best_unigram_completion("being"),
        None,
        "exact unigram must not self-complete"
    );
    // Unfinished document unigram completion wins before FST fallback.
    let para_u = BlockData::text("About haecc");
    let (_, cur_u) = word_ending_at(&para_u, para_u.editable_text().len()).expect("word");
    let gu = predict_word_ghost(
        WordGhostInput {
            block: 0,
            prev_word: Some("About"),
            typed_word: &cur_u,
            min_chars: DEFAULT_GHOST_MIN_CHARS,
        },
        dict,
        &ngrams,
        empty,
    )
    .expect("unigram ghost");
    assert_eq!(gu.kind, GhostKind::Completion);
    assert_eq!(gu.replacement, "haecceity");

    // Tier-1 valid word does not fire bigram completion, whereas non-Tier-1 prefix can.
    let mut ngrams2 = DocNgramModel::default();
    ngrams2.record_tokens(&["about", "there", "about", "there", "about", "theology"]);
    let para_t1 = BlockData::text("about the");
    let (p_t1, c_t1) = word_ending_at(&para_t1, para_t1.editable_text().len()).expect("word");
    assert!(
        predict_word_ghost(
            WordGhostInput {
                block: 0,
                prev_word: p_t1.as_deref(),
                typed_word: &c_t1,
                min_chars: DEFAULT_GHOST_MIN_CHARS,
            },
            dict,
            &ngrams2,
            empty,
        )
        .is_none(),
        "valid Tier-1 word must not fire bigram ghost"
    );
}

fn assert_tokenizer_and_personal_dict_edge_cases(dir: &std::path::Path) {
    use folio_spell::{default_personal_dict_path, tokenize_prose_str};

    // PersonalDictionary comments, blank lines, whitespace-only reject, negative contains, and XDG path.
    let pd_path = dir.join("dictionary.txt");
    std::fs::write(&pd_path, "# comment line\n\n  CustomWord  \n").expect("write");
    let mut pd = PersonalDictionary::load_from_path(&pd_path);
    assert!(pd.contains("CustomWord"));
    assert!(!pd.contains("absentword"));
    assert!(!pd.add_word("   "));
    let xdg_pd = default_personal_dict_path().expect("xdg personal dict path");
    assert!(xdg_pd.ends_with("folio/dictionary.txt"));

    // Tokenizer edge cases: all URL/DOI/email protocols, invalid short DOIs, CamelCase vs hyphenated,
    // leading/trailing quotes/hyphens, word_ending_at offset 0 and code blocks.
    let edge = tokenize_prose_str(
        "Visit http://a.b www.example.org ftp://files.example/x doi:10.1000/xyz \
         mailto:test@example.org alexis@example.org @handle SharedSpellCache \
         --mereology-- 'haecceity' foo_bar v2 10.1/short Merleau-Ponty Kant's",
    );
    let edge_words: Vec<&str> = edge.iter().map(|t| t.text.as_str()).collect();
    assert!(edge_words.contains(&"Visit"));
    assert!(edge_words.contains(&"mereology"));
    assert!(edge_words.contains(&"haecceity"));
    assert!(edge_words.contains(&"handle"));
    assert!(edge_words.contains(&"short"));
    assert!(edge_words.contains(&"Merleau-Ponty"));
    assert!(edge_words.contains(&"Kant's"));
    assert!(!edge_words.contains(&"SharedSpellCache"));
    assert!(!edge_words.iter().any(|w| w.contains("example")));
    assert!(!edge_words.iter().any(|w| w.contains("foo_bar")));
    assert!(!edge_words.contains(&"v2"));

    // Check exact raw_range for hyphen-wrapped word.
    let raw_sample = "--mereology--";
    let t_wrap = tokenize_prose_str(raw_sample);
    assert_eq!(t_wrap.len(), 1);
    assert_eq!(&raw_sample[t_wrap[0].raw_range.clone()], "mereology");

    assert!(word_ending_at(&BlockData::text("hello"), 0).is_none());
    assert!(word_ending_at(&BlockData::code("rust", "hello"), 5).is_none());
}

fn assert_dict_errors_and_worker_disable(
    dict: SpellDictionary,
    empty: &CheckContext<'_>,
    dir: &std::path::Path,
) {
    // Dictionary error paths, empty dictionary, plural possessives, ALL-CAPS suggestions,
    // personal + cited author fuzzy suggestions, and SpellWorker disabled mode.
    let empty_dict = SpellDictionary::empty();
    assert!(empty_dict.is_empty());
    assert!(empty_dict.suggest("teh", 5, empty).is_empty());
    assert!(empty_dict.best_prefix_completion("phen", 3).is_none());
    assert!(SpellDictionary::load_from_file(&dir.join("missing.fst")).is_err());
    let bad_fst = dir.join("bad.fst");
    std::fs::write(&bad_fst, b"not an fst").expect("write bad fst");
    assert!(SpellDictionary::load_from_file(&bad_fst).is_err());
    assert!(dict.check_word("", empty));
    assert!(dict.check_word("analysis'", empty));
    assert_eq!(
        dict.suggest("PHILOSOHY", 3, empty)
            .first()
            .map(String::as_str),
        Some("PHILOSOPHY")
    );

    let mut personal = HashSet::new();
    personal.insert("Xenophenomenology".to_owned());
    let mut authors = HashSet::new();
    authors.insert("brandom".to_owned());
    let empty_ignore = HashSet::new();
    let rich_ctx = CheckContext {
        personal: &personal,
        session_ignore: &empty_ignore,
        cited_authors: &authors,
    };
    assert!(dict.check_word("Xenophenomenology", &rich_ctx));
    assert!(
        dict.suggest("Brandoom", 5, &rich_ctx)
            .iter()
            .any(|s| s == "Brandom")
    );
    assert!(
        dict.suggest("Xenophenomenolgy", 5, &rich_ctx)
            .iter()
            .any(|s| s == "Xenophenomenology")
    );

    // SpellWorker with enabled = false clears doc_issues and minimap.
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::new(dict), Arc::clone(&cache));
    let doc = DocumentBuffer::from_markdown("The philosohy of ontology.");
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..1,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    wait_for_worker_settle(&worker, "worker must settle after enabled job");
    let rev1 = cache.revision();
    assert!(rev1 >= 1);
    assert_eq!(cache.doc_issues().len(), 1);
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..1,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: false,
    });
    wait_for_worker_settle(&worker, "worker must settle after disabled job");
    assert!(
        cache.revision() > rev1,
        "disabling spellcheck must bump cache revision"
    );
    assert!(cache.doc_issues().is_empty());
    assert!(cache.minimap().blocks.is_empty());
}

#[test]
fn hardening_locks_in_ngram_boundaries_personal_dict_errors_and_tokenizer_edge_cases() {
    let dict = test_dict();
    let empty = CheckContext::empty();
    let dir = tempdir().expect("tempdir");

    assert_ngram_ghost_boundaries(&dict, &empty);
    assert_tokenizer_and_personal_dict_edge_cases(dir.path());
    assert_dict_errors_and_worker_disable(dict, &empty, dir.path());
}

fn assert_merged_dict_and_prefixes(merged: &SpellDictionary, empty: &CheckContext<'_>) {
    use folio_spell::{PROPER_NOUN_ONLY, TIER_MASK};

    let kant_val = merged.raw_value("kant").expect("kant present");
    assert_eq!(kant_val & TIER_MASK, 2);
    assert_eq!(kant_val & PROPER_NOUN_ONLY, 0);
    let hegel_val = merged.raw_value("hegel").expect("hegel present");
    assert_eq!(hegel_val & TIER_MASK, 1);
    assert_eq!(hegel_val & PROPER_NOUN_ONLY, PROPER_NOUN_ONLY);
    assert!(merged.raw_value("absent_xyz").is_none());

    // Proper noun check respects merged flags; hyphen prefixes validate prefix AND root.
    assert!(merged.check_word("kant", empty));
    assert!(!merged.check_word("hegel", empty));
    assert!(merged.check_word("Hegel", empty));
    assert!(merged.check_word("meta-ontology", empty));
    assert!(!merged.check_word("blarg-ontology", empty));
    assert!(!merged.check_word("meta-blarg", empty));

    // ASCII diacritic stripping fallback + both left and right curly apostrophes.
    assert!(merged.check_word("na\u{00EF}ve", empty));
    assert!(merged.check_word("caf\u{00E9}", empty));
    assert!(merged.check_word("can\u{2019}t", empty));
    assert!(merged.check_word("can\u{2018}t", empty));

    // Prefix completion obeys minimum prefix length and tier priority.
    assert_eq!(merged.best_prefix_completion("ph", 3), None);
    assert_eq!(
        merged.best_prefix_completion("phen", 3).as_deref(),
        Some("phenomena"),
        "Tier-1 phenomena must outrank Tier-2 phenomenology and Tier-4 phenomenalism"
    );
    assert_eq!(
        merged.best_prefix_completion("phenomeno", 3).as_deref(),
        Some("phenomenology")
    );
    assert_eq!(
        merged.best_prefix_completion("phenomenology", 3),
        None,
        "exact word must not return itself as a completion"
    );

    // Transposition ranking on small deterministic FST kills damerau_levenshtein mutants.
    assert_eq!(
        merged.suggest("teh", 3, empty).first().map(String::as_str),
        Some("the")
    );
    assert_eq!(
        merged
            .suggest("recieve", 3, empty)
            .first()
            .map(String::as_str),
        Some("receive")
    );
    assert_eq!(
        merged
            .suggest("hylomoprhism", 3, empty)
            .first()
            .map(String::as_str),
        Some("hylomorphism")
    );
}

fn assert_worker_epoch_invalidation(merged: SpellDictionary) {
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::new(merged), Arc::clone(&cache));
    let doc = DocumentBuffer::from_markdown("The neologismx of ontology.");
    let blk_gen = doc.block(0).generation;
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..1,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    wait_for_worker_settle(&worker, "worker must settle after epoch 1 job");
    assert_eq!(
        cache.block_spans(blk_gen, 1).expect("epoch 1 cached").len(),
        1
    );
    assert!(
        cache.block_spans(blk_gen, 2).is_none(),
        "stale epoch must miss cache"
    );
    let rev_e1 = cache.revision();

    let mut personal = HashSet::new();
    personal.insert("neologismx".to_owned());
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..1,
        dict_epoch: 2,
        personal: Arc::new(personal),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    wait_for_worker_settle(&worker, "worker must settle after epoch 2 job");
    assert!(cache.revision() > rev_e1);
    assert!(
        cache
            .block_spans(blk_gen, 2)
            .expect("epoch 2 cached")
            .is_empty()
    );
    assert!(cache.doc_issues().is_empty());
}

#[test]
fn hardening_locks_in_dict_merging_diacritics_hyphen_prefixes_prefixes_and_worker_epochs() {
    use folio_spell::{PROPER_NOUN_ONLY, tokenize_prose_str};

    let empty = CheckContext::empty();

    // Duplicate-key merging keeps minimum frequency tier and drops PROPER_NOUN_ONLY
    // when a lowercase entry exists alongside a proper-noun entry.
    let merged = SpellDictionary::from_entries([
        ("kant", 5 | PROPER_NOUN_ONLY),
        ("kant", 2),
        ("hegel", 3 | PROPER_NOUN_ONLY),
        ("hegel", 1 | PROPER_NOUN_ONLY),
        ("ontology", 2),
        ("naive", 1),
        ("cafe", 1),
        ("cant", 1),
        ("can't", 1),
        ("phenomena", 1),
        ("phenomenalism", 4),
        ("phenomenology", 2),
        ("receive", 1),
        ("the", 1),
        ("of", 1),
        ("hylomorphism", 2),
    ]);
    assert_merged_dict_and_prefixes(&merged, &empty);

    // PersonalDictionary ignores comment lines starting with `#` even when non-empty.
    let dir = tempdir().expect("tempdir");
    let pd_path = dir.path().join("dict_comments.txt");
    std::fs::write(&pd_path, "#ignored\n# another comment\nvalidterm\n").expect("write");
    let pd = PersonalDictionary::load_from_path(&pd_path);
    assert!(pd.contains("validterm"));
    assert!(!pd.contains("#ignored"));
    assert!(!pd.contains("ignored"));

    // Individual URL/DOI/email protocol checks ensure each branch is covered independently.
    for skipped in [
        "http://x.y",
        "https://x.y",
        "ftp://x.y",
        "www.x.y",
        "doi:10.1234/a",
        "mailto:a@b.c",
        "custom://host/path",
        "10.1234/abcd",
        "alice@uni.edu",
    ] {
        assert!(
            tokenize_prose_str(skipped).is_empty(),
            "expected tokenizer to skip {skipped:?}"
        );
    }

    // SpellWorker cache invalidation on dict_epoch bump (recomputes block when personal dict adds word).
    assert_worker_epoch_invalidation(merged);
}

#[test]
fn accepts_novel_stuttering_hyphenation_while_flagging_real_typos() {
    let dict = SpellDictionary::from_entries([
        ("i", 1 | PROPER_NOUN_ONLY),
        ("i'm", 1 | PROPER_NOUN_ONLY),
        ("it's", 1),
        ("what", 1),
        ("that", 1),
        ("sorry", 1),
        ("she's", 1),
        ("baby", 1),
        ("heidegger", 2 | PROPER_NOUN_ONLY),
        ("philosophy", 1),
    ]);
    let empty = CheckContext::empty();

    for stutter in [
        "i-it's",
        "i-it\u{2019}s",
        "I-it's",
        "I-I'm",
        "I-i'm",
        "I-I",
        "w-what",
        "W-what",
        "w-w-what",
        "th-that",
        "Th-that",
        "s-s-sorry",
        "sh-she's",
        "b-ba-baby",
        "H-heidegger",
    ] {
        assert!(
            dict.check_word(stutter, &empty),
            "expected novel stutter {stutter:?} to be accepted"
        );
    }

    for typo in [
        "x-what",
        "x-it's",
        "i-itss",
        "ph-philosohy",
        "th-teh",
        "mispel-sorry",
        "b-blarg",
    ] {
        assert!(
            !dict.check_word(typo, &empty),
            "expected invalid hyphenated typo {typo:?} to still be flagged"
        );
    }
}

#[test]
fn personal_dictionary_and_session_ignore_match_curly_and_straight_apostrophes() {
    let dict = SpellDictionary::from_entries([("the", 1), ("lookin", 1)]);
    let dir = tempdir().expect("tempdir");
    let pd_path = dir.path().join("dictionary.txt");

    let mut pd = PersonalDictionary::default();
    assert!(pd.add_word("hippie\u{2019}d"));
    assert!(pd.contains("hippie\u{2019}d"));
    assert!(pd.contains("hippie'd"));
    pd.save_to_path(&pd_path).expect("save personal dict");
    let reloaded = PersonalDictionary::load_from_path(&pd_path);

    let mut raw_ignore = HashSet::new();
    raw_ignore.insert("y\u{2019}all".to_owned());
    let empty_authors = HashSet::new();
    let ctx = CheckContext {
        personal: reloaded.words(),
        session_ignore: &raw_ignore,
        cited_authors: &empty_authors,
    };

    assert!(
        dict.check_word("hippie\u{2019}d", &ctx),
        "curly-apostrophe word added to PersonalDictionary must check valid"
    );
    assert!(
        dict.check_word("hippie'd", &ctx),
        "straight-apostrophe equivalent must also check valid"
    );
    assert!(
        dict.check_word("y\u{2019}all", &ctx),
        "curly-apostrophe word in session_ignore must check valid"
    );
    assert!(
        dict.check_word("y'all", &ctx),
        "straight-apostrophe equivalent of ignored word must also check valid"
    );
}

#[test]
fn large_document_parallel_spell_worker_keeps_cache_intact_past_16k_blocks() {
    use folio_core::{BlockData, DocPos};

    let dict = Arc::new(SpellDictionary::from_entries([
        ("the", 1),
        ("of", 1),
        ("philosophy", 1),
        ("ontology", 1),
        ("phenomenology", 1),
        ("hylomorphism", 1),
        ("formal", 1),
        ("persists", 1),
        ("here", 1),
        ("late", 1),
        ("closing", 1),
        ("note", 1),
        ("perception", 1),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));

    let mut blocks = Vec::with_capacity(20_000);
    for i in 0..20_000usize {
        let text = match i {
            10 => "The philosohy of perception.",
            10_000 => "Formal ontolgy persists here.",
            19_990 => "Late hylomoprhism closing note.",
            _ => "The phenomenology of perception.",
        };
        blocks.push(BlockData::text(text));
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    let gen10 = doc.block(10).generation;
    let gen_tail = doc.block(19_990).generation;

    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..25,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    wait_for_worker_settle(&worker, "20k-block parallel spellcheck must settle");

    let issues = cache.doc_issues();
    let summary: Vec<(usize, &str)> = issues
        .iter()
        .map(|it| (it.block, it.word.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (10, "philosohy"),
            (10_000, "ontolgy"),
            (19_990, "hylomoprhism"),
        ]
    );
    assert!(
        cache.block_spans(gen10, 1).is_some(),
        "block 10 must stay cached across a 20,000-block sweep without 16k cache-clear thrashing"
    );
    assert!(
        cache.block_spans(gen_tail, 1).is_some(),
        "tail block 19,990 must be cached"
    );
    assert!(
        cache.minimap().blocks.is_empty(),
        "above 8,192 blocks, SpellWorker must not allocate a dead legacy DocumentMinimap"
    );

    // Editing one block in the middle must keep early and tail blocks cached and update issues.
    doc.replace_range(
        DocPos::new(10_000, 7)..DocPos::new(10_000, 14),
        "ontology",
        DocPos::new(10_000, 14),
    );
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 9_990..10_010,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(HashSet::new()),
        enabled: true,
    });
    wait_for_worker_settle(&worker, "single-block edit re-sweep must settle");

    let issues2 = cache.doc_issues();
    let summary2: Vec<(usize, &str)> = issues2
        .iter()
        .map(|it| (it.block, it.word.as_str()))
        .collect();
    assert_eq!(summary2, vec![(10, "philosohy"), (19_990, "hylomoprhism")]);
    assert!(cache.block_spans(gen10, 1).is_some());
    assert!(cache.block_spans(gen_tail, 1).is_some());
}

#[test]
fn spell_worker_patches_edits_splits_and_merges_incrementally_without_full_resweep() {
    use folio_core::{BlockData, DocPos};

    let dict = Arc::new(SpellDictionary::from_entries([
        ("the", 1),
        ("of", 1),
        ("mind", 1),
        ("haecceity", 1),
        ("philosophy", 1),
        ("ontology", 1),
        ("phenomenology", 1),
        ("hylomorphism", 1),
        ("late", 1),
        ("closing", 1),
        ("note", 1),
        ("perception", 1),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));

    let mut blocks = Vec::with_capacity(2_500);
    for i in 0..2_500usize {
        let text = match i {
            5 => "The philosohy of mind.",
            501 => "The ontolgy of mind.",
            2_000 => "Late hylomoprhism closing note.",
            _ => "The phenomenology of perception.",
        };
        blocks.push(BlockData::text(text));
    }
    let mut doc = DocumentBuffer::from_blocks(blocks);
    let submit = |doc: &DocumentBuffer, epoch: u64| {
        worker.submit(SpellJob {
            snapshot: doc.snapshot(),
            viewport_blocks: 490..515,
            dict_epoch: epoch,
            personal: Arc::new(HashSet::new()),
            session_ignore: Arc::new(HashSet::new()),
            cited_authors: Arc::new(HashSet::new()),
            enabled: true,
        });
        wait_for_worker_settle(&worker, "spell job must settle");
    };

    // 1. Initial cold sweep performs 1 full sweep, 0 incremental patches.
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 0);
    let summary = || -> Vec<(usize, String)> {
        cache
            .doc_issues()
            .iter()
            .map(|it| (it.block, it.word.clone()))
            .collect()
    };
    assert_eq!(
        summary(),
        vec![
            (5, "philosohy".into()),
            (501, "ontolgy".into()),
            (2_000, "hylomoprhism".into()),
        ]
    );
    assert!(cache.minimap().blocks.is_empty());

    // 1b. Redundant same-version submit completes without resweeping or incrementing patch count.
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 0);

    // 1c. Editing an already-clean block with a valid word reuses doc_issues Arc and updates ngrams.
    let issues_before_clean = cache.doc_issues();
    let end500_clean = doc.block_text_len(500);
    doc.insert_text(DocPos::new(500, end500_clean), " haecceity");
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 1);
    assert!(
        Arc::ptr_eq(&issues_before_clean, &cache.doc_issues()),
        "clean in-block edit must keep doc_issues Arc unchanged"
    );
    assert!(cache.minimap().blocks.is_empty());
    assert_eq!(
        cache.ngrams().best_unigram_completion("haecc"),
        Some("haecceity")
    );

    // 2. Single-block edit adds a misspelling at block 500 without losing adjacent block 501's issue.
    let end500 = doc.block_text_len(500);
    doc.insert_text(DocPos::new(500, end500), " ontolgy");
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 2);
    assert_eq!(
        summary(),
        vec![
            (5, "philosohy".into()),
            (500, "ontolgy".into()),
            (501, "ontolgy".into()),
            (2_000, "hylomoprhism".into()),
        ]
    );

    // 3. smart_enter split at block 500 shifts blocks 501 -> 502 and 2_000 -> 2_001 incrementally.
    let split_off = doc.block_text_len(500) - 8;
    doc.smart_enter(DocPos::new(500, split_off), None);
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 3);
    assert_eq!(
        summary(),
        vec![
            (5, "philosohy".into()),
            (501, "ontolgy".into()),
            (502, "ontolgy".into()),
            (2_001, "hylomoprhism".into()),
        ]
    );

    // 4. smart_backspace merge at block 501 shifts downstream issues back by -1 incrementally.
    doc.smart_backspace(DocPos::new(501, 0), None);
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 4);
    assert_eq!(
        summary(),
        vec![
            (5, "philosohy".into()),
            (500, "ontolgy".into()),
            (501, "ontolgy".into()),
            (2_000, "hylomoprhism".into()),
        ]
    );
}

#[test]
fn spell_worker_incremental_patch_respects_256_block_cap_epoch_and_small_minimap() {
    use folio_core::{BlockData, DocPos};

    let dict = Arc::new(SpellDictionary::from_entries([
        ("the", 1),
        ("of", 1),
        ("mind", 1),
        ("ontology", 1),
        ("phenomenology", 1),
        ("perception", 1),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));
    let submit = |doc: &DocumentBuffer, epoch: u64| {
        worker.submit(SpellJob {
            snapshot: doc.snapshot(),
            viewport_blocks: 0..20,
            dict_epoch: epoch,
            personal: Arc::new(HashSet::new()),
            session_ignore: Arc::new(HashSet::new()),
            cited_authors: Arc::new(HashSet::new()),
            enabled: true,
        });
        wait_for_worker_settle(&worker, "spell job must settle");
    };

    let mut doc =
        DocumentBuffer::from_blocks(vec![
            BlockData::text("The phenomenology of perception.");
            2_000
        ]);
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 0);

    // 256-block splice stays incremental; 257-block splice falls back to a full sweep.
    let insert_256 = vec![BlockData::text("The phenomenology of perception."); 256];
    doc.replace_blocks_without_undo(100, 0, &insert_256);
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 1);
    assert_eq!(cache.incremental_patch_count(), 1);

    let insert_257 = vec![BlockData::text("The phenomenology of perception."); 257];
    doc.replace_blocks_without_undo(100, 0, &insert_257);
    submit(&doc, 1);
    assert_eq!(cache.full_sweep_count(), 2);
    assert_eq!(cache.incremental_patch_count(), 1);

    // Bumping dict_epoch forces a full parallel sweep on BlockEvalPool.
    submit(&doc, 2);
    assert_eq!(cache.full_sweep_count(), 3);
    assert_eq!(cache.incremental_patch_count(), 1);

    // Small document (<= 1,024 blocks) updates legacy DocumentMinimap incrementally on edit.
    let mut small_doc = DocumentBuffer::from_blocks(vec![
        BlockData::text("The phenomenology of perception."),
        BlockData::text("The mind of perception."),
    ]);
    submit(&small_doc, 2);
    assert_eq!(cache.minimap().blocks.len(), 2);
    let end_s0 = small_doc.block_text_len(0);
    small_doc.insert_text(DocPos::new(0, end_s0), " ontolgy");
    submit(&small_doc, 2);
    assert_eq!(cache.incremental_patch_count(), 2);
    assert_eq!(cache.minimap().blocks.len(), 2);
    assert!(
        cache.minimap().blocks[0].words.iter().any(|w| w.is_error),
        "small-doc incremental patch must update legacy DocumentMinimap error flags"
    );
}

#[test]
fn superseded_incremental_spell_patch_never_double_shifts_doc_issues() {
    use folio_core::{BlockData, DocPos};

    let dict = Arc::new(SpellDictionary::from_entries([
        ("the", 1),
        ("of", 1),
        ("and", 1),
        ("in", 1),
        ("mind", 1),
        ("ontology", 1),
        ("phenomenology", 1),
        ("perception", 1),
        ("structure", 1),
        ("reflection", 1),
    ]));
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));
    let submit_async = |doc: &DocumentBuffer| {
        worker.submit(SpellJob {
            snapshot: doc.snapshot(),
            viewport_blocks: 0..20,
            dict_epoch: 1,
            personal: Arc::new(HashSet::new()),
            session_ignore: Arc::new(HashSet::new()),
            cited_authors: Arc::new(HashSet::new()),
            enabled: true,
        });
    };

    // Small document (<= MAX_LEGACY_MINIMAP_BLOCKS) with enough words per block so
    // build_bounded_ngrams takes longer than the splice step, exposing any
    // commit-before-supersession bug when a follow-up edit arrives mid-patch.
    let mut blocks = vec![
        BlockData::text(
            "The phenomenology of perception and the structure of mind in reflection."
        );
        250
    ];
    blocks.push(BlockData::text("The ontolgy of perception."));
    let mut doc = DocumentBuffer::from_blocks(blocks);
    submit_async(&doc);
    wait_for_worker_settle(&worker, "initial sweep must settle");
    assert_eq!(cache.doc_issues().len(), 1);
    assert_eq!(cache.doc_issues()[0].block, 250);

    for round in 0..40 {
        let prev_rev = cache.revision();
        doc.replace_blocks_without_undo(0, 0, &[BlockData::text("The mind of perception.")]);
        submit_async(&doc);
        // Spin briefly until worker picks up job 1 (or finishes), then supersede it mid-patch.
        for _ in 0..(round * 32) {
            std::hint::spin_loop();
            if cache.revision() != prev_rev {
                break;
            }
        }
        let end = doc.block_text_len(0);
        doc.insert_text(DocPos::new(0, end), " mind");
        submit_async(&doc);
        wait_for_worker_settle(&worker, "burst must settle");

        let expected_block = doc.block_count() - 1;
        let issues = cache.doc_issues();
        assert_eq!(
            issues.len(),
            1,
            "round {round}: expected 1 issue, got {issues:?}"
        );
        assert_eq!(
            issues[0].block, expected_block,
            "round {round}: superseded incremental patch shifted issue to {} instead of {expected_block}",
            issues[0].block
        );
        assert_eq!(
            cache.minimap().blocks.len(),
            doc.block_count(),
            "round {round}: minimap block count drifted from DocumentBuffer"
        );
    }
}

#[test]
fn manually_hyphenated_words_check_each_component_independently_with_exact_spans_and_suggestions() {
    let dict = SpellDictionary::from_entries([
        ("well", 1),
        ("known", 1),
        ("self", 1),
        ("aware", 1),
        ("powered", 1),
        ("based", 1),
        ("shirt", 1),
        ("axis", 1),
        ("gram", 1),
        ("native", 1),
        ("century", 1),
        ("ontology", 2),
        ("transcendental", 2),
        ("theology", 2),
        ("reductive", 2),
        ("that", 1),
        ("sorry", 1),
        ("specific", 1),
    ]);
    let mut authors = HashSet::new();
    authors.insert("merleau-ponty".to_owned());
    let empty_set = HashSet::new();
    let ctx = CheckContext {
        personal: &empty_set,
        session_ignore: &empty_set,
        cited_authors: &authors,
    };

    // Valid manually hyphenated compounds (plain words, acronyms, single letters, CamelCase,
    // digits, productive prefixes, Unicode/non-breaking hyphens, cited authors, stutters)
    // must all pass with zero spelling errors.
    let clean = BlockData::text(
        "well-known self-aware AI-powered HTTP-based non-ASCII T-shirt x-axis n-gram \
         macOS-native TypeScript-based 20th-century quasi-transcendental onto-theology \
         non-reductive well\u{2010}known Merleau-Ponty th-that s-s-sorry",
    );
    let (clean_spans, _) = check_block_spelling(&clean, &dict, &ctx);
    assert!(
        clean_spans.is_empty(),
        "expected zero errors for valid manually hyphenated words, got {clean_spans:?}"
    );

    // When one component in a manually hyphenated word is misspelled or unknown, ONLY that
    // component must be flagged with its exact byte range and individual suggestions.
    let raw = "well-knwon meta-ontolgy T-shrit 20th-centry Folio-specific well\u{2011}knwon";
    let block = BlockData::text(raw);
    let (spans, minimap) = check_block_spelling(&block, &dict, &ctx);
    let words: Vec<&str> = spans.iter().map(|s| s.word.as_str()).collect();
    assert_eq!(
        words,
        vec!["knwon", "ontolgy", "shrit", "centry", "Folio", "knwon"],
        "expected only offending hyphen components to be flagged, got {spans:?}"
    );
    for sp in &spans {
        assert_eq!(&raw[sp.raw_range.clone()], sp.word);
        assert!(
            !sp.word.contains('-') && !sp.word.contains('\u{2011}'),
            "flagged span must not include manual hyphen: {sp:?}"
        );
    }
    let mini_errors: Vec<usize> = minimap
        .iter()
        .filter(|m| m.is_error)
        .map(|m| usize::from(m.error_idx))
        .collect();
    assert_eq!(mini_errors, vec![0, 1, 2, 3, 4, 5]);

    assert_eq!(
        dict.suggest(&spans[0].word, 3, &ctx)
            .first()
            .map(String::as_str),
        Some("known")
    );
    assert_eq!(
        dict.suggest(&spans[1].word, 3, &ctx)
            .first()
            .map(String::as_str),
        Some("ontology")
    );
    assert_eq!(
        dict.suggest(&spans[2].word, 3, &ctx)
            .first()
            .map(String::as_str),
        Some("shirt")
    );
    assert_eq!(
        dict.suggest(&spans[3].word, 3, &ctx)
            .first()
            .map(String::as_str),
        Some("century")
    );

    // Inline active-word lookup at the end of a manually hyphenated word must target the trailing
    // component so ghost completion and autocorrect work without wiping the prefix.
    let active_block = BlockData::text("well-knwon");
    let (prev, cur) = word_ending_at(&active_block, "well-knwon".len()).expect("active word");
    assert_eq!(prev.as_deref(), Some("well"));
    assert_eq!(cur.text, "knwon");
    assert_eq!(cur.raw_range, 5..10);

    // SpellWorker (`check_block_spans_only`) must match `check_block_spelling` identically.
    let dict_arc = Arc::new(dict);
    let cache = Arc::new(SharedSpellCache::new());
    let worker = SpellWorker::spawn(dict_arc, Arc::clone(&cache));
    let doc = DocumentBuffer::from_blocks(vec![clean, block]);
    worker.submit(SpellJob {
        snapshot: doc.snapshot(),
        viewport_blocks: 0..2,
        dict_epoch: 1,
        personal: Arc::new(HashSet::new()),
        session_ignore: Arc::new(HashSet::new()),
        cited_authors: Arc::new(authors),
        enabled: true,
    });
    wait_for_worker_settle(&worker, "hyphenated worker check must settle");
    let worker_words: Vec<(usize, String)> = cache
        .doc_issues()
        .iter()
        .map(|i| (i.block, i.word.clone()))
        .collect();
    assert_eq!(
        worker_words,
        vec![
            (1, "knwon".to_owned()),
            (1, "ontolgy".to_owned()),
            (1, "shrit".to_owned()),
            (1, "centry".to_owned()),
            (1, "Folio".to_owned()),
            (1, "knwon".to_owned()),
        ]
    );
}

#[test]
fn soft_hyphenated_words_spellcheck_as_one_word_not_split_fragments() {
    let dict = SpellDictionary::from_entries([("phenomenology", 2), ("extraordinary", 1)]);
    let empty = CheckContext::empty();

    let clean = BlockData::text("phe\u{00AD}nom\u{00AD}e\u{00AD}nol\u{00AD}o\u{00AD}gy extra\u{00AD}or\u{00AD}di\u{00AD}nary");
    let (clean_spans, _) = check_block_spelling(&clean, &dict, &empty);
    assert!(
        clean_spans.is_empty(),
        "soft hyphens must not split valid words into fragments: {clean_spans:?}"
    );
    assert!(dict.check_word("phe\u{00AD}nom\u{00AD}e\u{00AD}nol\u{00AD}o\u{00AD}gy", &empty));

    let raw = "phe\u{00AD}nom\u{00AD}e\u{00AD}nol\u{00AD}gy";
    let typo_block = BlockData::text(raw);
    let (typo_spans, _) = check_block_spelling(&typo_block, &dict, &empty);
    assert_eq!(typo_spans.len(), 1, "expected one full-word span, got {typo_spans:?}");
    assert_eq!(typo_spans[0].raw_range, 0..raw.len());
    assert_eq!(
        dict.suggest(&typo_spans[0].word, 3, &empty)
            .first()
            .map(String::as_str),
        Some("phenomenology")
    );
}

#[derive(Debug, Clone)]
enum HyphenPart {
    Valid(&'static str),
    Typo(&'static str),
    Acronym(&'static str),
    SingleLetter(&'static str),
    CamelCase(&'static str),
    DigitToken(&'static str),
    Prefix(&'static str),
}

impl HyphenPart {
    fn text(&self) -> &'static str {
        match *self {
            Self::Valid(s)
            | Self::Typo(s)
            | Self::Acronym(s)
            | Self::SingleLetter(s)
            | Self::CamelCase(s)
            | Self::DigitToken(s)
            | Self::Prefix(s) => s,
        }
    }
}

fn hyphen_part_strategy() -> impl proptest::strategy::Strategy<Value = HyphenPart> {
    use proptest::prelude::*;
    prop_oneof![
        prop::sample::select(
            &["well", "known", "self", "aware", "powered", "native", "century"][..]
        )
        .prop_map(HyphenPart::Valid),
        prop::sample::select(&["knwon", "ontolgy", "shrit", "centry", "blarg"][..])
            .prop_map(HyphenPart::Typo),
        prop::sample::select(&["AI", "HTTP", "OLED", "WGSL"][..]).prop_map(HyphenPart::Acronym),
        prop::sample::select(&["T", "x", "n", "e"][..]).prop_map(HyphenPart::SingleLetter),
        prop::sample::select(&["macOS", "TypeScript", "iPhone"][..])
            .prop_map(HyphenPart::CamelCase),
        prop::sample::select(&["20th", "3", "v2"][..]).prop_map(HyphenPart::DigitToken),
        prop::sample::select(&["non", "meta", "quasi", "onto"][..]).prop_map(HyphenPart::Prefix),
    ]
}

fn manual_hyphen_strategy() -> impl proptest::strategy::Strategy<Value = &'static str> {
    proptest::sample::select(&["-", "\u{2010}", "\u{2011}"][..])
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config {
        cases: 96,
        failure_persistence: None,
        ..proptest::test_runner::Config::default()
    })]

    #[test]
    fn manually_hyphenated_compounds_flag_only_invalid_components(
        parts in proptest::collection::vec(hyphen_part_strategy(), 2..=4),
        joiners in proptest::collection::vec(manual_hyphen_strategy(), 3),
    ) {
        let dict = Arc::new(SpellDictionary::from_entries([
            ("well", 1),
            ("known", 1),
            ("self", 1),
            ("aware", 1),
            ("powered", 1),
            ("native", 1),
            ("century", 1),
        ]));
        let empty = CheckContext::empty();

        let mut raw = String::new();
        let mut expected_errors: Vec<(std::ops::Range<usize>, String)> = Vec::new();
        let last_idx = parts.len() - 1;
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                raw.push_str(joiners[i - 1]);
            }
            let start = raw.len();
            raw.push_str(part.text());
            let end = raw.len();
            let should_flag = match part {
                HyphenPart::Typo(_) => true,
                HyphenPart::Prefix(_) => i == last_idx,
                HyphenPart::Valid(_)
                | HyphenPart::Acronym(_)
                | HyphenPart::SingleLetter(_)
                | HyphenPart::CamelCase(_)
                | HyphenPart::DigitToken(_) => false,
            };
            if should_flag {
                expected_errors.push((start..end, part.text().to_owned()));
            }
        }

        let block = BlockData::text(&raw);
        let (spans, minimap) = check_block_spelling(&block, &dict, &empty);
        let actual: Vec<(std::ops::Range<usize>, String)> = spans
            .iter()
            .map(|s| (s.raw_range.clone(), s.word.clone()))
            .collect();
        proptest::prop_assert_eq!(&actual, &expected_errors, "raw = {:?}", raw);

        // Minimap error indices must correspond 1-to-1 with emitted spans.
        let mini_err_indices: Vec<usize> = minimap
            .iter()
            .filter(|m| m.is_error)
            .map(|m| usize::from(m.error_idx))
            .collect();
        let expected_indices: Vec<usize> = (0..spans.len()).collect();
        proptest::prop_assert_eq!(mini_err_indices, expected_indices);

        // SpellWorker (`check_block_spans_only`) must match `check_block_spelling` identically.
        let cache = Arc::new(SharedSpellCache::new());
        let worker = SpellWorker::spawn(Arc::clone(&dict), Arc::clone(&cache));
        let doc = DocumentBuffer::from_blocks(vec![block]);
        worker.submit(SpellJob {
            snapshot: doc.snapshot(),
            viewport_blocks: 0..1,
            dict_epoch: 1,
            personal: Arc::new(HashSet::new()),
            session_ignore: Arc::new(HashSet::new()),
            cited_authors: Arc::new(HashSet::new()),
            enabled: true,
        });
        wait_for_worker_settle(&worker, "proptest hyphenated worker check must settle");
        let worker_actual: Vec<(std::ops::Range<usize>, String)> = cache
            .doc_issues()
            .iter()
            .map(|i| (i.raw_range.clone(), i.word.clone()))
            .collect();
        proptest::prop_assert_eq!(worker_actual, expected_errors);
    }

    #[test]
    fn soft_hyphens_inside_valid_words_never_cause_false_positives(
        word in proptest::sample::select(&["phenomenology", "extraordinary", "transcendental"][..]),
        mask in 1u16..512u16,
    ) {
        let dict = SpellDictionary::from_entries([
            ("phenomenology", 2),
            ("extraordinary", 1),
            ("transcendental", 2),
        ]);
        let empty = CheckContext::empty();
        let chars: Vec<char> = word.chars().collect();
        let mut with_shy = String::new();
        for (i, &c) in chars.iter().enumerate() {
            with_shy.push(c);
            if i + 1 < chars.len() && ((mask >> (i % 15)) & 1) != 0 {
                with_shy.push('\u{00AD}');
            }
        }
        let (spans, _) = check_block_spelling(&BlockData::text(&with_shy), &dict, &empty);
        proptest::prop_assert!(
            spans.is_empty(),
            "soft-hyphenated valid word {:?} must produce zero spans, got {:?}",
            with_shy,
            spans
        );
    }
}
