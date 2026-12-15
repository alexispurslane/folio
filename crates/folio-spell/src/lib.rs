//! High-speed off-UI-thread spellchecking, Damerau-Levenshtein DFA suggestions,
//! document n-gram completion, and zoomed-out spelling minimap support for Folio.

pub mod builder;
pub mod dict;
pub mod ngram;
pub mod personal;
pub mod script_lints;
pub mod tokenize;
pub mod worker;
mod worker_patch;

pub use builder::{BuildStats, build_dictionary_fst, parse_wiktionary_entry};
pub use dict::{
    CheckContext, PROPER_NOUN_ONLY, SpellDictionary, TIER_MASK, candidate_system_dict_paths,
    normalize_word_entry,
};
pub use ngram::{
    ActiveWordGhost, DEFAULT_GHOST_MIN_CHARS, DocNgramModel, GhostKind, MAX_GHOST_MIN_CHARS,
    MIN_GHOST_MIN_CHARS, WordGhostInput, predict_word_ghost,
};
pub use personal::{PersonalDictionary, default_personal_dict_path};
pub use script_lints::{ScriptLintKind, SpellIssueKind, compute_script_lints_uncached};
pub use tokenize::{
    MiniWord, SpellSpan, TokenizedWord, check_block_spelling, is_prose_block, tokenize_prose_block,
    tokenize_prose_str, word_ending_at,
};
pub use worker::{
    DocSpellIssue, DocumentMinimap, FixAllRequest, MiniBlock, SharedSpellCache, SpellFixAllEvent,
    SpellFixAllReplacement, SpellJob, SpellWorker,
};
