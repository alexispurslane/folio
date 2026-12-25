//! Multi-threaded Wiktionary + SCOWL tiered FST dictionary builder.
//!
//! Reads `wiktionary-en.dict.dz` (RFC 1952 dictzip random-access chunks) across all available
//! CPU cores, filters out non-English, misspelling, eye-dialect, archaic, and slang senses while
//! preserving academic/philosophical vocabulary and proper-noun capitalization metadata, merges
//! SCOWL American English tiers (50 / 70 / 80 / 95), and emits a compact `fst::Map` file.

use crate::dict::{PROPER_NOUN_ONLY, TIER_MASK, normalize_key};
#[cfg(not(target_arch = "wasm32"))]
use flate2::{Decompress, FlushDecompress};
#[cfg(not(target_arch = "wasm32"))]
use fst::MapBuilder;
use std::collections::HashMap;
#[cfg(not(target_arch = "wasm32"))]
use std::fs::{self, File};
#[cfg(not(target_arch = "wasm32"))]
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom};
use std::path::Path;

/// Summary metrics returned after compiling a dictionary FST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildStats {
    pub total_words: usize,
    pub scowl_words: usize,
    pub wiktionary_entries: usize,
    pub fst_bytes: usize,
}

const VALID_POS: &[&str] = &[
    "Adjective",
    "Adverb",
    "Article",
    "Conjunction",
    "Contraction",
    "Determiner",
    "Interjection",
    "Noun",
    "Numeral",
    "Participle",
    "Particle",
    "Postposition",
    "Predicative",
    "Preposition",
    "Pronoun",
    "Proper noun",
    "Verb",
];

const BAD_SENSE_SUBSTRINGS: &[&str] = &[
    "misspelling of",
    "intentional misspelling",
    "deliberate misspelling",
    "common misspelling",
    "eye dialect",
    "pronunciation spelling",
    "eggcorn",
    "malapropism",
    "nonstandard form",
    "nonstandard spelling",
    "non-standard",
    "obsolete spelling",
    "obsolete form",
    "obs form",
    "obs sp",
    "obs_form",
    "archaic spelling",
    "archaic form",
    "dated spelling",
    "superseded spelling",
    "rare spelling",
    "informal spelling",
    "slang spelling",
    "censored spelling",
    "euphemistic spelling",
    "filter-avoidance",
    "abbreviation of",
    "initialism of",
    "acronym of",
    "clipping of",
    "spelling of|",
    "alt sp|",
    "alternative spelling of|en|",
    "misconstruction of",
    "typo of",
];

const BAD_LABEL_TOKENS: &[&str] = &[
    "obsolete",
    "archaic",
    "dated",
    "rare",
    "slang",
    "eye dialect",
    "nonstandard",
    "non-standard",
    "misspelling",
    "internet slang",
    "text messaging",
    "dialectal",
    "regional",
    "scotland",
    "scots",
    "geordie",
    "cockney",
    "yorkshire",
    "lancashire",
    "ulster",
    "mle",
    "aave",
    "pronunciation spelling",
    "humorous",
];

const ACADEMIC_DOMAINS: &[&str] = &[
    "philosophy",
    "logic",
    "epistemology",
    "ontology",
    "metaphysics",
    "ethics",
    "aesthetics",
    "phenomenology",
    "hermeneutics",
    "theology",
    "religion",
    "biblical",
    "ecclesiastical",
    "psychoanalysis",
    "psychology",
    "sociology",
    "linguistics",
    "semantics",
    "pragmatics",
    "semiotics",
    "rhetoric",
    "literary theory",
    "critical theory",
    "political science",
    "economics",
    "mathematics",
    "geometry",
    "algebra",
    "topology",
    "calculus",
    "statistics",
    "physics",
    "chemistry",
    "biology",
    "anatomy",
    "medicine",
    "neuroscience",
    "genetics",
    "astronomy",
    "geology",
    "computer science",
    "computing",
    "law",
    "legal",
    "historiography",
    "history",
    "antiquity",
    "classical",
    "architecture",
    "music",
];

/// Curated safety net of canonical philosophical & critical-theory terms and notable thinkers,
/// especially German/French/Greek/Latin loanwords used verbatim in English academic prose.
#[cfg(not(target_arch = "wasm32"))]
const CURATED_PHILOSOPHY_TERMS: &[(&str, bool)] = &[
    ("apophatic", false),
    ("kataphatic", false),
    ("cataphatic", false),
    ("haecceity", false),
    ("haecceities", false),
    ("haecceitism", false),
    ("antihaecceitism", false),
    ("quiddity", false),
    ("quiddities", false),
    ("quidditism", false),
    ("aseity", false),
    ("ipseity", false),
    ("alterity", false),
    ("hylomorphism", false),
    ("hylomorphic", false),
    ("mereology", false),
    ("mereological", false),
    ("mereologically", false),
    ("mereotopology", false),
    ("epiphenomenalism", false),
    ("epiphenomenalist", false),
    ("epiphenomenal", false),
    ("supervenience", false),
    ("supervenient", false),
    ("sublation", false),
    ("sublate", false),
    ("sublated", false),
    ("sublating", false),
    ("aufhebung", false),
    ("dasein", false),
    ("mitsein", false),
    ("lebenswelt", false),
    ("zuhandenheit", false),
    ("vorhandenheit", false),
    ("weltanschauung", false),
    ("sittlichkeit", false),
    ("lichtung", false),
    ("ereignis", false),
    ("gestell", false),
    ("befindlichkeit", false),
    ("ressentiment", false),
    ("noumenal", false),
    ("noumenon", false),
    ("noumena", false),
    ("phronesis", false),
    ("eudaimonia", false),
    ("eudaimonism", false),
    ("eudaimonistic", false),
    ("aporia", false),
    ("aporias", false),
    ("aporiae", false),
    ("aporetic", false),
    ("praxis", false),
    ("episteme", false),
    ("epistemes", false),
    ("anamnesis", false),
    ("akrasia", false),
    ("akratic", false),
    ("ataraxia", false),
    ("noema", false),
    ("noemata", false),
    ("noematic", false),
    ("noesis", false),
    ("noetic", false),
    ("epoche", false),
    ("epoch\u{00e9}", false),
    ("aletheia", false),
    ("ousia", false),
    ("energeia", false),
    ("entelecheia", false),
    ("entelechy", false),
    ("hexis", false),
    ("arete", false),
    ("doxa", false),
    ("nous", false),
    ("telos", false),
    ("techne", false),
    ("poiesis", false),
    ("oikos", false),
    ("polis", false),
    ("nomos", false),
    ("physis", false),
    ("logos", false),
    ("mythos", false),
    ("kairos", false),
    ("chronos", false),
    ("pharmakon", false),
    ("deontic", false),
    ("deontological", false),
    ("deontology", false),
    ("paraconsistent", false),
    ("paraconsistency", false),
    ("panpsychism", false),
    ("panpsychist", false),
    ("panprotopsychism", false),
    ("cosmopsychism", false),
    ("eliminativism", false),
    ("eliminativist", false),
    ("fideism", false),
    ("fideist", false),
    ("fideistic", false),
    ("occasionalism", false),
    ("occasionalist", false),
    ("compatibilism", false),
    ("compatibilist", false),
    ("incompatibilism", false),
    ("incompatibilist", false),
    ("nomological", false),
    ("nomologically", false),
    ("indexical", false),
    ("indexicals", false),
    ("indexicality", false),
    ("extensionality", false),
    ("intensionality", false),
    ("intensional", false),
    ("hyperintensional", false),
    ("hyperintensionality", false),
    ("soteriology", false),
    ("soteriological", false),
    ("theodicy", false),
    ("theodicies", false),
    ("eschatology", false),
    ("eschatological", false),
    ("hermeneutics", false),
    ("hermeneutic", false),
    ("hermeneutical", false),
    ("teleology", false),
    ("teleological", false),
    ("solipsism", false),
    ("solipsist", false),
    ("solipsistic", false),
    ("immanence", false),
    ("immanent", false),
    ("deterritorialization", false),
    ("deterritorialize", false),
    ("deterritorialized", false),
    ("reterritorialization", false),
    ("reterritorialize", false),
    ("rhizomatic", false),
    ("rhizome", false),
    ("diff\u{00e9}rance", false),
    ("differance", false),
    ("diff\u{00e9}rend", false),
    ("differend", false),
    ("jouissance", false),
    ("sinthome", false),
    ("paralogism", false),
    ("paralogisms", false),
    ("antinomy", false),
    ("antinomies", false),
    ("syllogism", false),
    ("enthymeme", false),
    ("elenchus", false),
    ("elenctic", false),
    ("henology", false),
    ("henological", false),
    ("monadology", false),
    ("monadological", false),
    ("perspectivism", false),
    ("foundationalism", false),
    ("foundationalist", false),
    ("antifoundationalism", false),
    ("coherentism", false),
    ("coherentist", false),
    ("reliabilism", false),
    ("reliabilist", false),
    ("internalism", false),
    ("internalist", false),
    ("externalism", false),
    ("externalist", false),
    ("qualia", false),
    ("quale", false),
    ("intentionality", false),
    ("conatus", false),
    ("esse", false),
    ("ens", false),
    ("qua", false),
    ("ergo", false),
    ("ceteris", false),
    ("paribus", false),
    ("mutatis", false),
    ("mutandis", false),
    ("priori", false),
    ("posteriori", false),
    ("dicto", false),
    ("specie", false),
    ("aeternitatis", false),
    ("cogitans", false),
    ("extensa", false),
    ("natura", false),
    ("naturans", false),
    ("naturata", false),
    ("amor", false),
    ("fati", false),
    ("geist", false),
    ("umwelt", false),
    ("eigenwelt", false),
    ("mitwelt", false),
    ("\u{00fc}bermensch", false),
    ("ubermensch", false),
    ("apriorism", false),
    ("aprioristic", false),
    ("presentism", false),
    ("eternalism", false),
    ("endurantism", false),
    ("perdurantism", false),
    ("perdurance", false),
    ("endurance", false),
    ("exdurantism", false),
    ("nominalism", false),
    ("nominalist", false),
    ("physicalism", false),
    ("physicalist", false),
    ("functionalism", false),
    ("functionalist", false),
    ("illusionism", false),
    ("phenomenalism", false),
    ("verificationism", false),
    ("falsificationism", false),
    ("instrumentalism", false),
    ("fallibilism", false),
    ("infallibilism", false),
    ("contextualism", false),
    ("invariantism", false),
    ("expressivism", false),
    ("emotivism", false),
    ("prescriptivism", false),
    ("cognitivism", false),
    ("noncognitivism", false),
    ("consequentialism", false),
    ("contractualism", false),
    ("contractarianism", false),
    ("particularism", false),
    ("intuitionism", false),
    ("constructivism", false),
    ("deflationism", false),
    ("disquotationalism", false),
    ("inferentialism", false),
    ("quietism", false),
    ("dialetheism", false),
    ("dialetheist", false),
    ("dialetheia", false),
    ("substructural", false),
    ("actualism", false),
    ("possibilism", false),
    ("meinongian", false),
    ("meinongianism", false),
    ("fictionalism", false),
    ("poststructuralism", false),
    ("poststructuralist", false),
    ("deconstruction", false),
    ("deconstructionist", false),
    ("deconstructive", false),
    ("logocentrism", false),
    ("logocentric", false),
    ("phallogocentrism", false),
    ("phonocentrism", false),
    ("biopolitics", false),
    ("biopolitical", false),
    ("biopower", false),
    ("necropolitics", false),
    ("governmentality", false),
    ("panopticism", false),
    ("interpellation", false),
    ("interpellate", false),
    ("interpellated", false),
    ("reification", false),
    ("simulacrum", false),
    ("simulacra", false),
    ("hyperreality", false),
    ("hyperreal", false),
    ("epistemic", false),
    ("epistemically", false),
    ("doxastic", false),
    ("alethic", false),
    ("boulomaic", false),
    ("veridical", false),
    ("veridicality", false),
    ("falsidical", false),
    ("factive", false),
    ("factivity", false),
    ("nonfactive", false),
    ("counterfactual", false),
    ("counterfactuals", false),
    ("counterpossible", false),
    ("counterpossibles", false),
    ("truthmaker", false),
    ("truthmakers", false),
    ("truthmaking", false),
    ("metaphilosophy", false),
    ("metaphilosophical", false),
    ("metaethics", false),
    ("metaethical", false),
    ("metaontology", false),
    ("metaontological", false),
    ("metaepistemology", false),
    ("normativity", false),
    ("supererogation", false),
    ("supererogatory", false),
    ("suberogatory", false),
    ("protreptic", false),
    ("propaedeutic", false),
    ("apodeictic", false),
    ("apodictic", false),
    ("assertoric", false),
    ("amphiboly", false),
    ("schematism", false),
    ("apperception", false),
    ("intersubjectivity", false),
    ("intersubjective", false),
    ("facticity", false),
    ("thrownness", false),
    ("presencing", false),
    ("unconcealment", false),
    ("unconcealedness", false),
    ("ontotheology", false),
    ("ontotheological", false),
    ("ontic", false),
    ("chora", false),
    ("khora", false),
    ("kh\u{00f4}ra", false),
    ("supplementarity", false),
    ("iterability", false),
    ("undecidability", false),
    ("hauntology", false),
    ("hauntological", false),
    ("schizoanalysis", false),
    ("conceptualism", false),
    ("nonconceptual", false),
    ("nonconceptualism", false),
    ("disjunctivism", false),
    ("disjunctivist", false),
    ("representationalism", false),
    ("intentionalism", false),
    ("enactivism", false),
    ("enactivist", false),
    ("enactive", false),
    ("autopoiesis", false),
    ("autopoietic", false),
    ("affordance", false),
    ("affordances", false),
    // Notable philosophers (proper nouns)
    ("Heidegger", true),
    ("Heideggerian", true),
    ("Derrida", true),
    ("Derridean", true),
    ("Deleuze", true),
    ("Deleuzian", true),
    ("Guattari", true),
    ("Husserl", true),
    ("Husserlian", true),
    ("Kierkegaard", true),
    ("Kierkegaardian", true),
    ("Wittgenstein", true),
    ("Wittgensteinian", true),
    ("Spinoza", true),
    ("Spinozist", true),
    ("Spinozism", true),
    ("Spinozan", true),
    ("Leibniz", true),
    ("Leibnizian", true),
    ("Merleau-Ponty", true),
    ("Foucault", true),
    ("Foucauldian", true),
    ("Habermas", true),
    ("Habermasian", true),
    ("Quine", true),
    ("Quinean", true),
    ("Kripke", true),
    ("Kripkean", true),
    ("Sellars", true),
    ("Sellarsian", true),
    ("Brandom", true),
    ("Brandomian", true),
    ("Parfit", true),
    ("Parfitian", true),
    ("Chalmers", true),
    ("Anscombe", true),
    ("Nussbaum", true),
    ("Agamben", true),
    ("Badiou", true),
    ("\u{017d}i\u{017e}ek", true),
    ("Zizek", true),
    ("Levinas", true),
    ("Levinasian", true),
    ("Schelling", true),
    ("Schellingian", true),
    ("Fichte", true),
    ("Fichtean", true),
    ("Schopenhauer", true),
    ("Schopenhauerian", true),
    ("Nietzsche", true),
    ("Nietzschean", true),
    ("Plotinus", true),
    ("Proclus", true),
    ("Parmenides", true),
    ("Parmenidean", true),
    ("Heraclitus", true),
    ("Heraclitean", true),
    ("N\u{0101}g\u{0101}rjuna", true),
    ("Nagarjuna", true),
    ("\u{015a}a\u{1e45}kara", true),
    ("Sankara", true),
    ("Madhyamaka", true),
    ("Advaita", true),
    ("Vedanta", true),
    ("Aristotle", true),
    ("Aristotelian", true),
    ("Aristotelianism", true),
    ("Plato", true),
    ("Platonic", true),
    ("Platonism", true),
    ("Platonist", true),
    ("Neoplatonism", true),
    ("Neoplatonic", true),
    ("Kant", true),
    ("Kantian", true),
    ("Kantianism", true),
    ("Hegel", true),
    ("Hegelian", true),
    ("Hegelianism", true),
    ("Descartes", true),
    ("Cartesian", true),
    ("Cartesianism", true),
    ("Aquinas", true),
    ("Thomism", true),
    ("Thomist", true),
    ("Thomistic", true),
    ("Scotus", true),
    ("Scotism", true),
    ("Scotist", true),
    ("Ockham", true),
    ("Occam", true),
    ("Frege", true),
    ("Fregean", true),
    ("Carnap", true),
    ("Carnapian", true),
    ("Tarski", true),
    ("Tarskian", true),
    ("G\u{00f6}del", true),
    ("Godel", true),
    ("G\u{00f6}delian", true),
    ("Rawls", true),
    ("Rawlsian", true),
    ("Nozick", true),
    ("Adorno", true),
    ("Horkheimer", true),
    ("Marcuse", true),
    ("Althusser", true),
    ("Althusserian", true),
    ("Lacan", true),
    ("Lacanian", true),
    ("Baudrillard", true),
    ("Lyotard", true),
    ("Ricoeur", true),
    ("Ric\u{0153}ur", true),
    ("Gadamer", true),
    ("Gadamerian", true),
    ("Arendt", true),
    ("Arendtian", true),
    ("Bergson", true),
    ("Bergsonian", true),
    ("Whitehead", true),
    ("Whiteheadian", true),
    ("Peirce", true),
    ("Peircean", true),
    ("Dewey", true),
    ("Deweyan", true),
    ("Rorty", true),
    ("Rortyan", true),
    ("Putnam", true),
    ("Davidson", true),
    ("Davidsonian", true),
    ("McDowell", true),
    ("Dennett", true),
    ("Fodor", true),
    ("Fodorian", true),
    ("Strawson", true),
    ("Dummett", true),
    ("Williamson", true),
    ("Stalnaker", true),
    ("Plantinga", true),
    ("Swinburne", true),
    ("MacIntyre", true),
    ("Korsgaard", true),
    ("Scanlon", true),
    ("Spivak", true),
    ("Butler", true),
    ("Irigaray", true),
    ("Kristeva", true),
    ("Cixous", true),
    ("Stiegler", true),
    ("Simondon", true),
    ("Meillassoux", true),
    ("Laruelle", true),
    ("Ranci\u{00e8}re", true),
    ("Ranciere", true),
    ("Negri", true),
    ("Gramsci", true),
    ("Gramscian", true),
    ("Luk\u{00e1}cs", true),
    ("Lukacs", true),
    ("Koj\u{00e8}ve", true),
    ("Kojeve", true),
    ("Hyppolite", true),
    ("Canguilhem", true),
    ("Bachelard", true),
    ("Bataille", true),
    ("Blanchot", true),
    ("Weil", true),
    ("Beauvoir", true),
    ("Sartre", true),
    ("Sartrean", true),
    ("Camus", true),
    ("Camusian", true),
    ("Maimonides", true),
    ("Avicenna", true),
    ("Averroes", true),
];

/// Builds the compiled tiered `en.fst` dictionary from SCOWL wordlists and `wiktionary-en.dict.dz`.
#[cfg(target_arch = "wasm32")]
pub fn build_dictionary_fst(
    _scowl_dir: &Path,
    _wiktionary_dz: &Path,
    _output_fst: &Path,
) -> Result<BuildStats, String> {
    Err("folio dictionary builder is only supported on native targets".to_owned())
}

/// Builds the compiled tiered `en.fst` dictionary from SCOWL wordlists and `wiktionary-en.dict.dz`.
#[cfg(not(target_arch = "wasm32"))]
pub fn build_dictionary_fst(
    scowl_dir: &Path,
    wiktionary_dz: &Path,
    output_fst: &Path,
) -> Result<BuildStats, String> {
    let mut entries: HashMap<String, u64> = HashMap::with_capacity(1_100_000);

    load_scowl_tiers(scowl_dir, &mut entries)?;
    let scowl_words = entries.len();

    let (wiktionary_entries, wiki_map) = load_wiktionary_parallel(wiktionary_dz)?;
    merge_map(&mut entries, wiki_map);

    for &(term, proper_only) in CURATED_PHILOSOPHY_TERMS {
        insert_word(&mut entries, term, 5, proper_only);
    }

    let mut sorted: Vec<(String, u64)> = entries.into_iter().collect();
    sorted.sort_unstable_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let total_words = sorted.len();

    if let Some(parent) = output_fst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let tmp_path = output_fst.with_extension(format!("fst.tmp.{}", std::process::id()));
    {
        let file = File::create(&tmp_path).map_err(|e| format!("create temp fst failed: {e}"))?;
        let writer = BufWriter::new(file);
        let mut builder = MapBuilder::new(writer).map_err(|e| format!("fst init failed: {e}"))?;
        for (k, v) in sorted {
            builder
                .insert(k.as_bytes(), v)
                .map_err(|e| format!("fst insert failed: {e}"))?;
        }
        builder
            .finish()
            .map_err(|e| format!("fst finish failed: {e}"))?;
    }
    let fst_bytes = fs::metadata(&tmp_path)
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    fs::rename(&tmp_path, output_fst).map_err(|e| format!("rename fst failed: {e}"))?;

    Ok(BuildStats {
        total_words,
        scowl_words,
        wiktionary_entries,
        fst_bytes,
    })
}

fn is_valid_lexicon_token(word: &str) -> bool {
    let char_count = word.chars().count();
    if !(2..=45).contains(&char_count) {
        return false;
    }
    let mut has_letter = false;
    for (i, ch) in word.chars().enumerate() {
        if ch.is_alphabetic() {
            has_letter = true;
        } else if matches!(ch, '\'' | '-' | '\u{2019}') {
            if i == 0 || i + 1 == char_count {
                return false;
            }
        } else {
            return false;
        }
    }
    has_letter
}

fn insert_word(entries: &mut HashMap<String, u64>, word: &str, tier: u64, proper_only: bool) {
    if !is_valid_lexicon_token(word) {
        return;
    }
    let key = normalize_key(word);
    if key.is_empty() {
        return;
    }
    let val = (tier & TIER_MASK) | if proper_only { PROPER_NOUN_ONLY } else { 0 };
    entries
        .entry(key)
        .and_modify(|prev| {
            let prev_tier = *prev & TIER_MASK;
            let next_tier = val & TIER_MASK;
            let proper = (*prev & PROPER_NOUN_ONLY) & (val & PROPER_NOUN_ONLY);
            *prev = prev_tier.min(next_tier) | proper;
        })
        .or_insert(val);
}

#[cfg(not(target_arch = "wasm32"))]
fn merge_map(dst: &mut HashMap<String, u64>, src: HashMap<String, u64>) {
    for (key, val) in src {
        dst.entry(key)
            .and_modify(|prev| {
                let prev_tier = *prev & TIER_MASK;
                let next_tier = val & TIER_MASK;
                let proper = (*prev & PROPER_NOUN_ONLY) & (val & PROPER_NOUN_ONLY);
                *prev = prev_tier.min(next_tier) | proper;
            })
            .or_insert(val);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn load_scowl_tiers(scowl_dir: &Path, entries: &mut HashMap<String, u64>) -> Result<(), String> {
    // Distinct frequency tiers (1..=5) so suggestions strongly rank everyday English words
    // (`the`, `receive`, `separate`) above rare/proper-noun entries (`Tex`, `Ted`), while
    // avoiding SCOWL 95 ("insane") OCR noise in favor of filtered Wiktionary.
    let tiers = [
        ("wamerican.10", 1u64),
        ("wamerican.35", 2u64),
        ("wamerican.50", 3u64),
        ("wamerican.70", 4u64),
        ("wamerican.80", 5u64),
    ];
    for (filename, tier) in tiers {
        let path = scowl_dir.join(filename);
        if !path.is_file() {
            continue;
        }
        let f = File::open(&path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
        let mut reader = BufReader::new(f);
        let mut buf = Vec::new();
        while reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?
            > 0
        {
            let line = String::from_utf8_lossy(&buf);
            let w = line.trim();
            if !w.is_empty() && !w.ends_with("'s") {
                let is_all_upper = w.chars().count() > 1
                    && w.chars().all(|c| !c.is_alphabetic() || c.is_uppercase());
                if !is_all_upper {
                    let proper_only = w.chars().next().is_some_and(char::is_uppercase);
                    insert_word(entries, w, tier, proper_only);
                }
            }
            buf.clear();
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
struct DictZipIndex {
    chunk_offsets: Vec<u64>,
    chunk_sizes: Vec<u16>,
    uncompressed_chunk_len: usize,
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_dictzip_header(path: &Path) -> Result<DictZipIndex, String> {
    let mut f = File::open(path).map_err(|e| format!("open dictzip {}: {e}", path.display()))?;
    let mut hdr = [0u8; 10];
    f.read_exact(&mut hdr)
        .map_err(|e| format!("read gzip header: {e}"))?;
    if hdr[0] != 0x1f || hdr[1] != 0x8b || (hdr[3] & 4) == 0 {
        return Err("file is not an RFC 1952 dictzip archive with RA extra field".into());
    }
    let flg = hdr[3];
    let mut xlen_b = [0u8; 2];
    f.read_exact(&mut xlen_b)
        .map_err(|e| format!("read xlen: {e}"))?;
    let xlen = u16::from_le_bytes(xlen_b) as usize;
    let mut extra = vec![0u8; xlen];
    f.read_exact(&mut extra)
        .map_err(|e| format!("read extra: {e}"))?;

    let mut pos = 0usize;
    let mut chlen = 0usize;
    let mut chunk_sizes = Vec::new();
    while pos + 4 <= extra.len() {
        let si1 = extra[pos];
        let si2 = extra[pos + 1];
        let slen = u16::from_le_bytes([extra[pos + 2], extra[pos + 3]]) as usize;
        if si1 == b'R' && si2 == b'A' && pos + 10 <= extra.len() {
            chlen = u16::from_le_bytes([extra[pos + 6], extra[pos + 7]]) as usize;
            let chcnt = u16::from_le_bytes([extra[pos + 8], extra[pos + 9]]) as usize;
            chunk_sizes.reserve(chcnt);
            for i in 0..chcnt {
                let off = pos + 10 + i * 2;
                chunk_sizes.push(u16::from_le_bytes([extra[off], extra[off + 1]]));
            }
            break;
        }
        pos += 4 + slen;
    }
    if chunk_sizes.is_empty() || chlen == 0 {
        return Err("dictzip RA chunk table not found".into());
    }

    // Skip optional FNAME, FCOMMENT, FHCRC fields.
    let mut b = [0u8; 1];
    if flg & 8 != 0 {
        loop {
            f.read_exact(&mut b).map_err(|e| e.to_string())?;
            if b[0] == 0 {
                break;
            }
        }
    }
    if flg & 16 != 0 {
        loop {
            f.read_exact(&mut b).map_err(|e| e.to_string())?;
            if b[0] == 0 {
                break;
            }
        }
    }
    if flg & 2 != 0 {
        let mut crc = [0u8; 2];
        f.read_exact(&mut crc).map_err(|e| e.to_string())?;
    }

    let data_start = f.stream_position().map_err(|e| e.to_string())?;
    let mut chunk_offsets = Vec::with_capacity(chunk_sizes.len());
    let mut cur = data_start;
    for &sz in &chunk_sizes {
        chunk_offsets.push(cur);
        cur += sz as u64;
    }

    Ok(DictZipIndex {
        chunk_offsets,
        chunk_sizes,
        uncompressed_chunk_len: chlen,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn load_wiktionary_parallel(dz_path: &Path) -> Result<(usize, HashMap<String, u64>), String> {
    let idx = parse_dictzip_header(dz_path)?;
    let num_chunks = idx.chunk_sizes.len();
    let num_threads = std::env::var("NIX_BUILD_CORES")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .or_else(|| std::thread::available_parallelism().ok().map(|n| n.get()))
        .unwrap_or(4)
        .min(num_chunks.max(1));

    let chunks_per_thread = num_chunks.div_ceil(num_threads);

    type SliceResult = (usize, HashMap<String, u64>);
    let results: Result<Vec<SliceResult>, String> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(num_threads);
        for tid in 0..num_threads {
            let start_chunk = tid * chunks_per_thread;
            if start_chunk >= num_chunks {
                break;
            }
            let end_chunk = ((tid + 1) * chunks_per_thread).min(num_chunks);
            let idx_ref = &idx;
            handles.push(
                s.spawn(move || process_dictzip_slice(dz_path, idx_ref, start_chunk, end_chunk)),
            );
        }
        let mut out = Vec::with_capacity(handles.len());
        for h in handles {
            out.push(h.join().map_err(|_| "worker panicked".to_owned())??);
        }
        Ok(out)
    });

    let mut total_entries = 0usize;
    let mut merged = HashMap::with_capacity(800_000);
    for (count, map) in results? {
        total_entries += count;
        merge_map(&mut merged, map);
    }
    Ok((total_entries, merged))
}

#[cfg(not(target_arch = "wasm32"))]
struct DictSliceParser {
    synced: bool,
    headword: Option<String>,
    body_lines: Vec<String>,
    count: usize,
    local_map: HashMap<String, u64>,
}

#[cfg(not(target_arch = "wasm32"))]
impl DictSliceParser {
    fn new(synced: bool) -> Self {
        Self {
            synced,
            headword: None,
            body_lines: Vec::with_capacity(64),
            count: 0,
            local_map: HashMap::with_capacity(96_000),
        }
    }

    fn is_idle(&self) -> bool {
        self.headword.is_none() && self.synced
    }

    /// Feeds one uncompressed line into the parser. Returns `true` once the slice has
    /// finished its trailing boundary entry past `end_chunk`.
    fn feed_line(&mut self, line: &str, in_owned_range: bool) -> bool {
        if !self.synced {
            if line.starts_with("Ref: ") {
                self.synced = true;
            }
            return false;
        }
        if line.is_empty() || line.starts_with(char::is_whitespace) {
            if self.headword.is_some() {
                self.body_lines.push(line.to_owned());
            }
            return false;
        }
        if let Some(hw) = self.headword.take() {
            parse_wiktionary_entry(&hw, &self.body_lines, &mut self.local_map);
            self.body_lines.clear();
            self.count += 1;
        }
        if !in_owned_range {
            // Next headword belongs to the next thread's slice.
            return true;
        }
        if !line.starts_with("00-database-")
            && !line.starts_with("http://")
            && !line.starts_with("Ref: ")
        {
            self.headword = Some(line.to_owned());
        }
        false
    }

    fn finish(mut self) -> (usize, HashMap<String, u64>) {
        if let Some(hw) = self.headword.take() {
            parse_wiktionary_entry(&hw, &self.body_lines, &mut self.local_map);
            self.count += 1;
        }
        (self.count, self.local_map)
    }
}

/// Processes all Wiktionary entries whose headword starts inside `[start_chunk, end_chunk)`.
/// Non-zero slices skip past the first `Ref: ` boundary line so split entries are parsed once.
#[cfg(not(target_arch = "wasm32"))]
fn process_dictzip_slice(
    dz_path: &Path,
    idx: &DictZipIndex,
    start_chunk: usize,
    end_chunk: usize,
) -> Result<(usize, HashMap<String, u64>), String> {
    let mut f = File::open(dz_path).map_err(|e| e.to_string())?;
    let mut parser = DictSliceParser::new(start_chunk == 0);

    let mut comp_buf = Vec::with_capacity(65_536);
    let mut out_buf = Vec::with_capacity(idx.uncompressed_chunk_len + 4096);
    let mut line_carry = Vec::<u8>::new();
    let mut scratch = vec![0u8; 32_768];

    let total_chunks = idx.chunk_sizes.len();
    let mut chunk_idx = start_chunk;

    while chunk_idx < total_chunks {
        let in_owned_range = chunk_idx < end_chunk;
        // Once past owned range and we finished the trailing boundary entry, stop.
        if !in_owned_range && parser.is_idle() {
            break;
        }

        let sz = idx.chunk_sizes[chunk_idx] as usize;
        comp_buf.resize(sz, 0);
        f.seek(SeekFrom::Start(idx.chunk_offsets[chunk_idx]))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut comp_buf).map_err(|e| e.to_string())?;

        out_buf.clear();
        let mut decomp = Decompress::new(false);
        let mut in_pos = 0usize;
        loop {
            let before_in = decomp.total_in() as usize;
            let before_out = decomp.total_out() as usize;
            let status = decomp
                .decompress(&comp_buf[in_pos..], &mut scratch, FlushDecompress::Sync)
                .map_err(|e| format!("dictzip inflate chunk {chunk_idx}: {e}"))?;
            let read_now = (decomp.total_in() as usize) - before_in;
            let wrote_now = (decomp.total_out() as usize) - before_out;
            in_pos += read_now;
            if wrote_now > 0 {
                out_buf.extend_from_slice(&scratch[..wrote_now]);
            }
            if matches!(status, flate2::Status::StreamEnd) || (read_now == 0 && wrote_now == 0) {
                break;
            }
        }

        let mut start = 0usize;
        for (i, &b) in out_buf.iter().enumerate() {
            if b != b'\n' {
                continue;
            }
            let raw_line = if line_carry.is_empty() {
                &out_buf[start..i]
            } else {
                line_carry.extend_from_slice(&out_buf[start..i]);
                line_carry.as_slice()
            };
            let line = String::from_utf8_lossy(raw_line);
            let line = line.strip_suffix('\r').unwrap_or(&line);

            if parser.feed_line(line, in_owned_range) {
                line_carry.clear();
                return Ok((parser.count, parser.local_map));
            }

            line_carry.clear();
            start = i + 1;
        }
        if start < out_buf.len() {
            line_carry.extend_from_slice(&out_buf[start..]);
        }

        chunk_idx += 1;
    }

    Ok(parser.finish())
}

/// Parses one Wiktionary DICT entry and inserts valid English / academic-loanword entries.
pub fn parse_wiktionary_entry(
    headword: &str,
    body_lines: &[String],
    entries: &mut HashMap<String, u64>,
) {
    if !is_valid_lexicon_token(headword) {
        return;
    }
    let char_count = headword.chars().count();
    let is_all_upper = char_count > 1
        && headword
            .chars()
            .all(|c| !c.is_alphabetic() || c.is_uppercase());
    if is_all_upper {
        return;
    }

    let mut cur_lang: Option<&str> = None;
    let mut cur_pos: Option<&str> = None;
    let mut sense_buf = String::new();

    let mut en_clean_common = false;
    let mut en_clean_proper = false;
    let mut en_academic = false;
    let mut loan_academic = false;
    let mut loan_from_german = false;

    let flush_sense = |cur_lang: Option<&str>,
                       cur_pos: Option<&str>,
                       sense_buf: &str,
                       en_clean_common: &mut bool,
                       en_clean_proper: &mut bool,
                       en_academic: &mut bool,
                       loan_academic: &mut bool,
                       loan_from_german: &mut bool| {
        if sense_buf.is_empty() {
            return;
        }
        let Some(pos) = cur_pos else { return };
        if VALID_POS.binary_search(&pos).is_err() {
            return;
        }
        let lower_sense = sense_buf.to_ascii_lowercase();
        if BAD_SENSE_SUBSTRINGS
            .iter()
            .any(|pat| lower_sense.contains(pat))
            || has_bad_label(&lower_sense)
        {
            return;
        }
        let is_academic = has_academic_label(&lower_sense);
        match cur_lang {
            Some("English") => {
                if pos == "Proper noun" {
                    *en_clean_proper = true;
                } else {
                    *en_clean_common = true;
                }
                if is_academic {
                    *en_academic = true;
                }
            }
            Some(lang @ ("German" | "French" | "Latin" | "Ancient Greek" | "Greek"))
                if is_academic =>
            {
                *loan_academic = true;
                if lang == "German" {
                    *loan_from_german = true;
                }
            }
            _ => {}
        }
    };

    for line in body_lines {
        if line.starts_with("Ref: ") {
            break;
        }
        if line.starts_with("  ") && !line.starts_with("   ") {
            flush_sense(
                cur_lang,
                cur_pos,
                &sense_buf,
                &mut en_clean_common,
                &mut en_clean_proper,
                &mut en_academic,
                &mut loan_academic,
                &mut loan_from_german,
            );
            sense_buf.clear();
            cur_lang = Some(line.trim());
            cur_pos = None;
        } else if line.starts_with("    ") && !line.starts_with("     ") {
            flush_sense(
                cur_lang,
                cur_pos,
                &sense_buf,
                &mut en_clean_common,
                &mut en_clean_proper,
                &mut en_academic,
                &mut loan_academic,
                &mut loan_from_german,
            );
            sense_buf.clear();
            cur_pos = Some(line.trim());
        } else if line.starts_with("      ") && !line.starts_with("       ") {
            let trimmed = line.trim();
            let starts_numbered = trimmed.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && trimmed.get(..6).is_some_and(|p| p.contains(". "));
            if starts_numbered {
                flush_sense(
                    cur_lang,
                    cur_pos,
                    &sense_buf,
                    &mut en_clean_common,
                    &mut en_clean_proper,
                    &mut en_academic,
                    &mut loan_academic,
                    &mut loan_from_german,
                );
                sense_buf.clear();
                sense_buf.push_str(trimmed);
            } else if !sense_buf.is_empty() {
                sense_buf.push(' ');
                sense_buf.push_str(trimmed);
            }
        } else if !sense_buf.is_empty() && line.starts_with("         ") {
            sense_buf.push(' ');
            sense_buf.push_str(line.trim());
        }
    }

    flush_sense(
        cur_lang,
        cur_pos,
        &sense_buf,
        &mut en_clean_common,
        &mut en_clean_proper,
        &mut en_academic,
        &mut loan_academic,
        &mut loan_from_german,
    );

    let starts_upper = headword.chars().next().is_some_and(char::is_uppercase);
    if en_clean_common {
        if en_academic {
            insert_word(entries, headword, 5, false);
        } else if char_count >= 6 {
            insert_word(entries, headword, 6, false);
        }
    } else if en_clean_proper && starts_upper && char_count >= 4 {
        insert_word(entries, headword, if en_academic { 5 } else { 6 }, true);
    } else if loan_academic && char_count >= 4 {
        let proper_only = starts_upper && !loan_from_german;
        insert_word(entries, headword, 5, proper_only);
    }
}

fn has_bad_label(lower_sense: &str) -> bool {
    let mut rest = lower_sense;
    while let Some(pos) = rest.find("{{") {
        rest = &rest[pos + 2..];
        let Some(end) = rest.find("}}") else { break };
        let tmpl = &rest[..end];
        if tmpl.starts_with("lb|")
            || tmpl.starts_with("label|")
            || tmpl.starts_with("tlb|")
            || tmpl.starts_with("context|")
        {
            for part in tmpl.split('|').skip(2) {
                let tok = part.trim();
                if BAD_LABEL_TOKENS.contains(&tok) {
                    return true;
                }
            }
        }
        rest = &rest[end + 2..];
    }
    false
}

fn has_academic_label(lower_sense: &str) -> bool {
    let mut rest = lower_sense;
    while let Some(pos) = rest.find("{{") {
        rest = &rest[pos + 2..];
        let Some(end) = rest.find("}}") else { break };
        let tmpl = &rest[..end];
        if (tmpl.starts_with("lb|")
            || tmpl.starts_with("label|")
            || tmpl.starts_with("tlb|")
            || tmpl.starts_with("context|"))
            && ACADEMIC_DOMAINS.iter().any(|dom| tmpl.contains(dom))
        {
            return true;
        }
        rest = &rest[end + 2..];
    }
    false
}
