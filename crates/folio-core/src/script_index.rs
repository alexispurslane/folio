//! Background incremental screenplay roster & scene index (`ScriptIndexWorker`),
//! wait-free `SharedScriptIndexCache`, pure canonicalizers, next-speaker prediction,
//! and semantic character rename planner.

use crate::block_eval::{BlockEvalCache, EvalCancelToken};
use crate::doc_hub::{DocIndexSubscriber, DocumentEvent};
use crate::document::{Block, BlockData, ComposedBlockDelta, DocumentSnapshot, ScriptElementKind};
use crate::search::adapt_replacement_case;
use arc_swap::ArcSwap;
use crossbeam_channel::{Receiver, Sender, unbounded};
use regex::RegexBuilder;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};

/// Upper bound on composed dirty blocks handled via block-local incremental splice before
/// falling back to a full parallel `BlockEvalPool` sweep.
const INCREMENTAL_PATCH_MAX_BLOCKS: usize = 256;

/// Minimum capacity floor for the generation-keyed screenplay fact cache.
const MIN_FACT_CACHE_CAPACITY: usize = 4_096;

/// Constant cache epoch for `BlockEvalCache` (block generations are process-wide unique).
const FACT_CACHE_EPOCH: u64 = 0;

/// Maximum backward facts walked by `predict_next_character` within one scene so worst-case
/// lookup remains strictly O(log F) + O(1) even in giant single-scene drafts.
const MAX_SCENE_SPEAKER_WALK_FACTS: usize = 64;

/// Recognized scene-heading intro prefixes ordered longest-first for unambiguous matching.
const SCENE_HEADING_INTROS: &[&str] = &[
    "INT./EXT.",
    "EXT./INT.",
    "INT/EXT.",
    "EXT/INT.",
    "INT./EXT",
    "EXT./INT",
    "INT/EXT",
    "EXT/INT",
    "I/E.",
    "I/E",
    "INT.",
    "EXT.",
    "INT",
    "EXT",
];

/// One tuple `(block_idx, byte_range, replacement)` ready for `DocumentBuffer::apply_text_replacements`.
pub type TextReplacement = (usize, Range<usize>, String);

/// Push callback notified with `(doc_id, revision)` after `SharedScriptIndexCache` stores a snapshot.
type PublishedCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Compact per-block fact extracted from screenplay blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScriptBlockFact {
    SceneHeading {
        intro: String,
        normalized_location: String,
        time_of_day: Option<String>,
    },
    Character {
        canonical_name: String,
        extension: Option<String>,
    },
    Dialogue {
        word_count: usize,
    },
    Other,
}

/// Aggregated roster statistics for one canonical screenplay character.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterStats {
    pub canonical_name: String,
    pub line_count: usize,
    pub word_count: usize,
    pub scene_count: usize,
    pub first_block_idx: usize,
    pub last_block_idx: usize,
    pub character_block_indices: Vec<usize>,
}

/// Aggregated roster statistics for one normalized scene location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationStats {
    pub name: String,
    pub int_count: usize,
    pub ext_count: usize,
    pub scene_indices: Vec<usize>,
}

/// Opt-in whole-word character mention inside an `Action` block for semantic rename preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionRenameMatch {
    pub block_idx: usize,
    pub range: Range<usize>,
    pub snippet: String,
}

/// Immutable wait-free screenplay roster and scene-fact snapshot published by `ScriptIndexWorker`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScriptIndexSnapshot {
    pub doc_id: u64,
    pub revision: u64,
    pub characters: Vec<CharacterStats>,
    pub locations: Vec<LocationStats>,
    facts: Vec<(usize, ScriptBlockFact)>,
}

impl ScriptIndexSnapshot {
    /// Returns `true` when this snapshot holds zero indexed screenplay facts.
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty() && self.characters.is_empty() && self.locations.is_empty()
    }

    /// Predicts the next speaker at `block_idx` in `O(log F) + O(1)` local walk within the
    /// current scene: alternating speaker (2nd-most-recent) first, then most recent speaker,
    /// then any other recent scene speakers, then the remaining cast sorted by frequency/name.
    pub fn predict_next_character(&self, block_idx: usize) -> Vec<String> {
        let pos = self.facts.partition_point(|(idx, _)| *idx < block_idx);
        let mut recent_scene: Vec<&str> = Vec::new();
        let mut walked = 0usize;

        for (_, fact) in self.facts[..pos].iter().rev() {
            walked += 1;
            if walked > MAX_SCENE_SPEAKER_WALK_FACTS {
                break;
            }
            match fact {
                ScriptBlockFact::SceneHeading { .. } => break,
                ScriptBlockFact::Character { canonical_name, .. } => {
                    if !recent_scene.contains(&canonical_name.as_str()) {
                        recent_scene.push(canonical_name.as_str());
                    }
                }
                ScriptBlockFact::Dialogue { .. } | ScriptBlockFact::Other => {}
            }
        }

        let mut ranked: Vec<String> = Vec::with_capacity(self.characters.len());
        let mut seen: HashSet<&str> = HashSet::with_capacity(self.characters.len());

        if recent_scene.len() >= 2 {
            let alternating = recent_scene[1];
            let latest = recent_scene[0];
            ranked.push(alternating.to_owned());
            seen.insert(alternating);
            ranked.push(latest.to_owned());
            seen.insert(latest);
            for &name in &recent_scene[2..] {
                if seen.insert(name) {
                    ranked.push(name.to_owned());
                }
            }
        } else if let Some(&latest) = recent_scene.first() {
            ranked.push(latest.to_owned());
            seen.insert(latest);
        }

        let mut rest: Vec<&CharacterStats> = self
            .characters
            .iter()
            .filter(|c| !seen.contains(c.canonical_name.as_str()))
            .collect();
        rest.sort_by(|a, b| {
            Reverse(a.line_count)
                .cmp(&Reverse(b.line_count))
                .then_with(|| a.canonical_name.cmp(&b.canonical_name))
        });
        for c in rest {
            ranked.push(c.canonical_name.clone());
        }

        ranked
    }
}

fn normalize_uppercase_words(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for word in raw.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in word.chars() {
            for up in ch.to_uppercase() {
                out.push(up);
            }
        }
    }
    out
}

/// Strips parenthetical extensions such as `(V.O.)`, `(O.S.)`, `(O.C.)`, `(CONT'D)`, or
/// `(PRE-LAP)`, returning `(canonical_name, extension)` with canonical name trimmed and uppercased.
pub fn canonical_character_name(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), None);
    }
    let (name_part, ext_part) = match trimmed.find('(') {
        Some(idx) => (&trimmed[..idx], Some(&trimmed[idx..])),
        None => (trimmed, None),
    };
    let canonical = normalize_uppercase_words(name_part);
    let extension = ext_part
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_uppercase);
    (canonical, extension)
}

fn match_scene_intro(trimmed: &str) -> Option<(&'static str, &str)> {
    for &prefix in SCENE_HEADING_INTROS {
        if trimmed.len() < prefix.len() {
            continue;
        }
        let Some(head) = trimmed.get(..prefix.len()) else {
            continue;
        };
        if !head.eq_ignore_ascii_case(prefix) {
            continue;
        }
        let rest = &trimmed[prefix.len()..];
        if rest.is_empty() || rest.starts_with(char::is_whitespace) {
            return Some((prefix, rest.trim_start()));
        }
    }
    None
}

fn split_scene_time_of_day(rest: &str) -> (&str, Option<&str>) {
    const SEPARATORS: [&str; 3] = [" - ", " \u{2013} ", " \u{2014} "];
    let best = SEPARATORS
        .iter()
        .filter_map(|sep| rest.rfind(sep).map(|idx| (idx, sep.len())))
        .max_by_key(|&(idx, _)| idx);
    match best {
        Some((idx, sep_len)) => (&rest[..idx], Some(&rest[idx + sep_len..])),
        None => (rest, None),
    }
}

/// Parses a screenplay scene heading into `(intro, normalized_location, time_of_day)`.
pub fn parse_scene_heading(raw: &str) -> (String, String, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new(), None);
    }
    let (intro, remainder) = match match_scene_intro(trimmed) {
        Some((prefix, rest)) => (prefix.to_owned(), rest),
        None => (String::new(), trimmed),
    };
    let (loc_raw, tod_raw) = split_scene_time_of_day(remainder);
    let normalized_location = normalize_uppercase_words(loc_raw);
    let time_of_day = tod_raw
        .map(normalize_uppercase_words)
        .filter(|s| !s.is_empty());
    (intro, normalized_location, time_of_day)
}

fn classify_scene_intro(intro: &str) -> (bool, bool) {
    if intro.starts_with("INT./EXT")
        || intro.starts_with("EXT./INT")
        || intro.starts_with("INT/EXT")
        || intro.starts_with("EXT/INT")
        || intro.starts_with("I/E")
    {
        (true, true)
    } else if intro.starts_with("INT") {
        (true, false)
    } else if intro.starts_with("EXT") {
        (false, true)
    } else {
        (false, false)
    }
}

fn eval_script_block(block: &Block) -> Option<ScriptBlockFact> {
    let BlockData::Script { kind, text, .. } = &block.data else {
        return None;
    };
    match kind {
        ScriptElementKind::SceneHeading => {
            let cow = text.as_cow();
            let (intro, normalized_location, time_of_day) = parse_scene_heading(&cow);
            Some(ScriptBlockFact::SceneHeading {
                intro,
                normalized_location,
                time_of_day,
            })
        }
        ScriptElementKind::Character => {
            let cow = text.as_cow();
            let (canonical_name, extension) = canonical_character_name(&cow);
            (!canonical_name.is_empty()).then_some(ScriptBlockFact::Character {
                canonical_name,
                extension,
            })
        }
        ScriptElementKind::Dialogue => Some(ScriptBlockFact::Dialogue {
            word_count: block.word_count,
        }),
        ScriptElementKind::Action
        | ScriptElementKind::Parenthetical
        | ScriptElementKind::Transition
        | ScriptElementKind::Shot => None,
    }
}

struct CharacterAcc {
    stats: CharacterStats,
    last_scene_id: usize,
}

fn fold_facts_into_snapshot(
    doc_id: u64,
    revision: u64,
    facts: Vec<(usize, ScriptBlockFact)>,
) -> ScriptIndexSnapshot {
    let mut char_map: HashMap<String, CharacterAcc> = HashMap::new();
    let mut loc_map: HashMap<String, LocationStats> = HashMap::new();
    let mut current_scene_id = 0usize;
    let mut current_speaker: Option<String> = None;

    for &(block_idx, ref fact) in &facts {
        match fact {
            ScriptBlockFact::SceneHeading {
                intro,
                normalized_location,
                ..
            } => {
                current_scene_id += 1;
                current_speaker = None;
                if !normalized_location.is_empty() {
                    let (is_int, is_ext) = classify_scene_intro(intro);
                    let entry = loc_map
                        .entry(normalized_location.clone())
                        .or_insert_with(|| LocationStats {
                            name: normalized_location.clone(),
                            int_count: 0,
                            ext_count: 0,
                            scene_indices: Vec::new(),
                        });
                    if is_int {
                        entry.int_count += 1;
                    }
                    if is_ext {
                        entry.ext_count += 1;
                    }
                    entry.scene_indices.push(block_idx);
                }
            }
            ScriptBlockFact::Character { canonical_name, .. } => {
                current_speaker = Some(canonical_name.clone());
                char_map
                    .entry(canonical_name.clone())
                    .and_modify(|acc| {
                        acc.stats.last_block_idx = block_idx;
                        acc.stats.character_block_indices.push(block_idx);
                        if acc.last_scene_id != current_scene_id {
                            acc.stats.scene_count += 1;
                            acc.last_scene_id = current_scene_id;
                        }
                    })
                    .or_insert_with(|| CharacterAcc {
                        stats: CharacterStats {
                            canonical_name: canonical_name.clone(),
                            line_count: 0,
                            word_count: 0,
                            scene_count: 1,
                            first_block_idx: block_idx,
                            last_block_idx: block_idx,
                            character_block_indices: vec![block_idx],
                        },
                        last_scene_id: current_scene_id,
                    });
            }
            ScriptBlockFact::Dialogue { word_count } => {
                if let Some(speaker) = current_speaker.as_deref()
                    && let Some(acc) = char_map.get_mut(speaker)
                {
                    acc.stats.line_count += 1;
                    acc.stats.word_count += *word_count;
                    acc.stats.last_block_idx = block_idx;
                }
            }
            ScriptBlockFact::Other => {}
        }
    }

    let mut characters: Vec<CharacterStats> = char_map.into_values().map(|a| a.stats).collect();
    characters.sort_by(|a, b| a.canonical_name.cmp(&b.canonical_name));

    let mut locations: Vec<LocationStats> = loc_map.into_values().collect();
    locations.sort_by(|a, b| a.name.cmp(&b.name));

    ScriptIndexSnapshot {
        doc_id,
        revision,
        characters,
        locations,
        facts,
    }
}

fn splice_script_facts(
    prev: &[(usize, ScriptBlockFact)],
    delta: ComposedBlockDelta,
    dirty: Vec<(usize, ScriptBlockFact)>,
) -> Vec<(usize, ScriptBlockFact)> {
    let old_start = delta.start_block;
    let old_end = delta.old_end();
    let shift = delta.block_shift();

    let prefix_end = prev.partition_point(|(idx, _)| *idx < old_start);
    let suffix_start = prev.partition_point(|(idx, _)| *idx < old_end);

    let mut next = Vec::with_capacity(prefix_end + dirty.len() + (prev.len() - suffix_start));
    next.extend_from_slice(&prev[..prefix_end]);
    next.extend(dirty);
    for (idx, fact) in &prev[suffix_start..] {
        let shifted = (*idx as isize + shift) as usize;
        next.push((shifted, fact.clone()));
    }
    next
}

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn find_whole_word_matches(text: &str, canonical_name: &str) -> Vec<Range<usize>> {
    let Ok(re) = RegexBuilder::new(&regex::escape(canonical_name))
        .case_insensitive(true)
        .build()
    else {
        return Vec::new();
    };
    let first_is_word = canonical_name.chars().next().is_some_and(is_word_char);
    let last_is_word = canonical_name.chars().next_back().is_some_and(is_word_char);

    let mut out = Vec::new();
    for m in re.find_iter(text) {
        let prev_ok = !first_is_word
            || text[..m.start()]
                .chars()
                .next_back()
                .is_none_or(|c| !is_word_char(c));
        let next_ok = !last_is_word
            || text[m.end()..]
                .chars()
                .next()
                .is_none_or(|c| !is_word_char(c));
        if prev_ok && next_ok {
            out.push(m.start()..m.end());
        }
    }
    out
}

fn build_action_snippet(text: &str, range: &Range<usize>) -> String {
    const WINDOW_CHARS: usize = 36;
    let prefix_chars: Vec<(usize, char)> = text[..range.start].char_indices().collect();
    let snippet_start = if prefix_chars.len() > WINDOW_CHARS {
        prefix_chars[prefix_chars.len() - WINDOW_CHARS].0
    } else {
        0
    };
    let suffix_chars: Vec<(usize, char)> = text[range.end..].char_indices().collect();
    let snippet_end = if suffix_chars.len() > WINDOW_CHARS {
        range.end + suffix_chars[WINDOW_CHARS].0
    } else {
        text.len()
    };
    let mut out = String::new();
    if snippet_start > 0 {
        out.push_str("...");
    }
    out.push_str(text[snippet_start..snippet_end].trim());
    if snippet_end < text.len() {
        out.push_str("...");
    }
    out
}

/// Finds whole-word case-insensitive occurrences of `canonical_name` inside `Action` blocks
/// for the opt-in semantic rename preview list.
pub fn find_action_character_mentions(
    snapshot: &DocumentSnapshot,
    canonical_name: &str,
) -> Vec<ActionRenameMatch> {
    let (canonical, _) = canonical_character_name(canonical_name);
    if canonical.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (block_idx, block) in snapshot.iter_blocks(0..snapshot.block_count()).enumerate() {
        let BlockData::Script {
            kind: ScriptElementKind::Action,
            text,
            ..
        } = &block.data
        else {
            continue;
        };
        let cow = text.as_cow();
        for range in find_whole_word_matches(&cow, &canonical) {
            let snippet = build_action_snippet(&cow, &range);
            out.push(ActionRenameMatch {
                block_idx,
                range,
                snippet,
            });
        }
    }
    out
}

fn character_name_byte_range(text: &str) -> Option<Range<usize>> {
    let prefix_end = text.find('(').unwrap_or(text.len());
    let prefix = &text[..prefix_end];
    let trimmed_start = prefix.len() - prefix.trim_start().len();
    let trimmed_end = prefix.trim_end().len();
    (trimmed_start < trimmed_end).then_some(trimmed_start..trimmed_end)
}

fn adapt_action_character_replacement(matched: &str, new_name: &str) -> String {
    let has_mixed_case =
        new_name.chars().any(char::is_uppercase) && new_name.chars().any(char::is_lowercase);
    if has_mixed_case {
        if matched.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase)
            && matched.chars().filter(|c| c.is_alphabetic()).count() >= 2
        {
            return new_name.to_uppercase();
        }
        return new_name.to_owned();
    }
    let lower = new_name.to_lowercase();
    adapt_replacement_case(matched, &lower, &lower, true)
}

/// Plans exact byte replacements for every `Character` block matching `old_canonical`
/// (preserving parenthetical extensions such as `(V.O.)` and `(CONT'D)`) plus whole-word
/// mentions inside `included_action_blocks`.
///
/// Output tuples are sorted in descending `(block_idx, range.start)` order so they can be
/// passed directly into [`crate::DocumentBuffer::apply_text_replacements`].
pub fn plan_character_rename(
    snapshot: &DocumentSnapshot,
    old_canonical: &str,
    new_name: &str,
    included_action_blocks: &HashSet<usize>,
) -> Vec<TextReplacement> {
    let (old_canon, _) = canonical_character_name(old_canonical);
    let trimmed_new = new_name.trim();
    if old_canon.is_empty() || trimmed_new.is_empty() {
        return Vec::new();
    }
    let new_upper = normalize_uppercase_words(trimmed_new);
    if new_upper.is_empty() {
        return Vec::new();
    }

    let mut replacements: Vec<TextReplacement> = Vec::new();
    for (block_idx, block) in snapshot.iter_blocks(0..snapshot.block_count()).enumerate() {
        let BlockData::Script { kind, text, .. } = &block.data else {
            continue;
        };
        match kind {
            ScriptElementKind::Character => {
                let cow = text.as_cow();
                let (canon, _) = canonical_character_name(&cow);
                if canon == old_canon
                    && let Some(range) = character_name_byte_range(&cow)
                {
                    replacements.push((block_idx, range, new_upper.clone()));
                }
            }
            ScriptElementKind::Action if included_action_blocks.contains(&block_idx) => {
                let cow = text.as_cow();
                for range in find_whole_word_matches(&cow, &old_canon) {
                    let matched = &cow[range.clone()];
                    let repl = adapt_action_character_replacement(matched, trimmed_new);
                    replacements.push((block_idx, range, repl));
                }
            }
            _ => {}
        }
    }

    replacements.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.start.cmp(&a.1.start)));
    replacements
}

/// Uncached sequential differential oracle computing a full `ScriptIndexSnapshot` directly
/// from `snapshot`.
pub fn compute_script_index_uncached(
    doc_id: u64,
    snapshot: &DocumentSnapshot,
) -> ScriptIndexSnapshot {
    if snapshot.script_block_count() == 0 {
        return ScriptIndexSnapshot {
            doc_id,
            ..ScriptIndexSnapshot::default()
        };
    }
    let mut facts = Vec::new();
    for (idx, block) in snapshot.iter_blocks(0..snapshot.block_count()).enumerate() {
        if let Some(fact) = eval_script_block(block) {
            facts.push((idx, fact));
        }
    }
    fold_facts_into_snapshot(doc_id, 0, facts)
}

/// Lock-free readable screenplay index cache shared between `ScriptIndexWorker` and UI readers.
pub struct SharedScriptIndexCache {
    snapshot: ArcSwap<ScriptIndexSnapshot>,
    fact_cache: Arc<BlockEvalCache<u64, Option<ScriptBlockFact>>>,
    revision: AtomicU64,
    full_sweep_count: AtomicU64,
    incremental_patch_count: AtomicU64,
}

impl Default for SharedScriptIndexCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedScriptIndexCache {
    pub fn new() -> Self {
        let fact_cache = Arc::new(BlockEvalCache::new(MIN_FACT_CACHE_CAPACITY));
        fact_cache.prepare_epoch(FACT_CACHE_EPOCH, MIN_FACT_CACHE_CAPACITY);
        Self {
            snapshot: ArcSwap::from_pointee(ScriptIndexSnapshot::default()),
            fact_cache,
            revision: AtomicU64::new(0),
            full_sweep_count: AtomicU64::new(0),
            incremental_patch_count: AtomicU64::new(0),
        }
    }

    /// Wait-free read of the latest published immutable `ScriptIndexSnapshot`.
    pub fn snapshot(&self) -> Arc<ScriptIndexSnapshot> {
        self.snapshot.load_full()
    }

    /// Verifies lock-free cache and snapshot sorting invariants on demand.
    pub fn check_invariants(&self) {
        self.fact_cache.check_invariants();
        let snap = self.snapshot.load();
        assert!(
            snap.characters
                .windows(2)
                .all(|w| w[0].canonical_name < w[1].canonical_name),
            "ScriptIndexSnapshot characters must be strictly sorted by canonical_name"
        );
        assert!(
            snap.locations.windows(2).all(|w| w[0].name < w[1].name),
            "ScriptIndexSnapshot locations must be strictly sorted by name"
        );
        assert!(
            snap.facts.windows(2).all(|w| w[0].0 < w[1].0),
            "ScriptIndexSnapshot facts must be strictly sorted by block_idx"
        );
    }

    fn store_snapshot(&self, mut next: ScriptIndexSnapshot) -> u64 {
        let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        next.revision = rev;
        self.snapshot.store(Arc::new(next));
        rev
    }

    /// Monotonic revision counter bumped on every snapshot publish.
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Number of full parallel `BlockEvalPool` sweeps completed by `ScriptIndexWorker`.
    pub fn full_sweep_count(&self) -> u64 {
        self.full_sweep_count.load(Ordering::Acquire)
    }

    /// Number of block-local incremental patches applied without a full sweep.
    pub fn incremental_patch_count(&self) -> u64 {
        self.incremental_patch_count.load(Ordering::Acquire)
    }
}

struct WorkerDocState {
    doc_id: u64,
    buffer_id: u64,
    doc_version: u64,
    facts: Vec<(usize, ScriptBlockFact)>,
}

struct ScriptWorkerLoop {
    cache: Arc<SharedScriptIndexCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    idle_sync: Arc<(Mutex<u64>, Condvar)>,
    on_published: Arc<RwLock<Option<PublishedCallback>>>,
    state: Option<WorkerDocState>,
}

impl ScriptWorkerLoop {
    fn run(&mut self, rx: &Receiver<(u64, DocumentEvent)>) {
        while let Ok((mut seq, mut event)) = rx.recv() {
            // Coalesce burst edits to the latest queued event.
            while let Ok((newer_seq, newer_event)) = rx.try_recv() {
                seq = newer_seq;
                event = newer_event;
            }
            let published = self.process_event(seq, event);
            if published {
                self.mark_completed(seq);
            }
        }
    }

    fn process_event(&mut self, seq: u64, event: DocumentEvent) -> bool {
        if event.snapshot.script_block_count() == 0 {
            let empty = ScriptIndexSnapshot {
                doc_id: event.doc_id,
                ..ScriptIndexSnapshot::default()
            };
            let rev = self.cache.store_snapshot(empty);
            self.state = Some(WorkerDocState {
                doc_id: event.doc_id,
                buffer_id: event.snapshot.buffer_id(),
                doc_version: event.snapshot.version(),
                facts: Vec::new(),
            });
            self.notify_published(event.doc_id, rev);
            return true;
        }

        if let Some(prev) = &self.state
            && prev.doc_id == event.doc_id
            && prev.buffer_id == event.snapshot.buffer_id()
            && let Some(maybe_delta) = event.snapshot.composed_delta_since(prev.doc_version)
        {
            match maybe_delta {
                None => {
                    if self.cache.snapshot.load().doc_id != event.doc_id {
                        let restored =
                            fold_facts_into_snapshot(event.doc_id, 0, prev.facts.clone());
                        let rev = self.cache.store_snapshot(restored);
                        self.notify_published(event.doc_id, rev);
                    }
                    return true;
                }
                Some(delta) if delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS => {
                    let total = event.snapshot.block_count();
                    let dirty_range = delta.start_block..delta.new_end().min(total);
                    let dirty = self.cache.fact_cache.eval_range_sparse_inline(
                        &event.snapshot,
                        dirty_range,
                        &FACT_CACHE_EPOCH,
                        eval_script_block,
                    );
                    let next_facts = splice_script_facts(&prev.facts, delta, dirty);
                    let next_snap =
                        fold_facts_into_snapshot(event.doc_id, 0, next_facts.clone());
                    self.cache
                        .incremental_patch_count
                        .fetch_add(1, Ordering::Release);
                    let rev = self.cache.store_snapshot(next_snap);
                    self.state = Some(WorkerDocState {
                        doc_id: event.doc_id,
                        buffer_id: event.snapshot.buffer_id(),
                        doc_version: event.snapshot.version(),
                        facts: next_facts,
                    });
                    self.notify_published(event.doc_id, rev);
                    return true;
                }
                Some(_) => {}
            }
        }

        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), seq);
        let Some(facts) = self.cache.fact_cache.eval_all_sparse(
            event.snapshot.clone(),
            FACT_CACHE_EPOCH,
            cancel,
            eval_script_block,
        ) else {
            return false;
        };

        let next_snap = fold_facts_into_snapshot(event.doc_id, 0, facts.clone());
        self.cache.full_sweep_count.fetch_add(1, Ordering::Release);
        let rev = self.cache.store_snapshot(next_snap);
        self.state = Some(WorkerDocState {
            doc_id: event.doc_id,
            buffer_id: event.snapshot.buffer_id(),
            doc_version: event.snapshot.version(),
            facts,
        });
        self.notify_published(event.doc_id, rev);
        true
    }

    fn notify_published(&self, doc_id: u64, rev: u64) {
        let cb = self.on_published.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(doc_id, rev);
        }
    }

    fn mark_completed(&self, seq: u64) {
        let (lock, cvar) = &*self.idle_sync;
        let mut guard = lock.lock().expect("script index idle lock");
        self.completed_seq.store(seq, Ordering::Release);
        *guard = seq;
        cvar.notify_all();
    }
}

/// Dedicated background `DocIndexSubscriber` maintaining live screenplay rosters incrementally
/// on `BlockEvalPool::global()` into `BlockEvalCache`.
pub struct ScriptIndexWorker {
    cmd_tx: Option<Sender<(u64, DocumentEvent)>>,
    cache: Arc<SharedScriptIndexCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    idle_sync: Arc<(Mutex<u64>, Condvar)>,
    on_published: Arc<RwLock<Option<PublishedCallback>>>,
    handle: Option<JoinHandle<()>>,
}

impl ScriptIndexWorker {
    /// Spawns the background screenplay index worker thread connected to `cache`.
    pub fn spawn(cache: Arc<SharedScriptIndexCache>) -> Self {
        let (cmd_tx, cmd_rx) = unbounded::<(u64, DocumentEvent)>();
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let idle_sync = Arc::new((Mutex::new(0u64), Condvar::new()));
        let on_published: Arc<RwLock<Option<PublishedCallback>>> = Arc::new(RwLock::new(None));

        let mut worker_loop = ScriptWorkerLoop {
            cache: Arc::clone(&cache),
            submitted_seq: Arc::clone(&submitted_seq),
            completed_seq: Arc::clone(&completed_seq),
            idle_sync: Arc::clone(&idle_sync),
            on_published: Arc::clone(&on_published),
            state: None,
        };
        let handle = thread::Builder::new()
            .name("folio-script-index".into())
            .spawn(move || worker_loop.run(&cmd_rx))
            .expect("failed to spawn folio-script-index worker");

        Self {
            cmd_tx: Some(cmd_tx),
            cache,
            submitted_seq,
            completed_seq,
            idle_sync,
            on_published,
            handle: Some(handle),
        }
    }

    /// Returns the lock-free `SharedScriptIndexCache` updated by this worker.
    pub fn cache(&self) -> &Arc<SharedScriptIndexCache> {
        &self.cache
    }

    /// Registers a push callback fired with `(doc_id, revision)` strictly after cache store
    /// and strictly before `completed_seq` advances.
    pub fn set_on_published(&self, cb: Arc<dyn Fn(u64, u64) + Send + Sync>) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    /// Returns `true` while any submitted document event has not yet completed indexing.
    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }

    /// Blocks until every event submitted before this call has finished indexing.
    pub fn wait_idle(&self) {
        let target = self.submitted_seq.load(Ordering::Acquire);
        if self.completed_seq.load(Ordering::Acquire) >= target {
            return;
        }
        let (lock, cvar) = &*self.idle_sync;
        let mut guard = lock.lock().expect("script index idle lock");
        while *guard < target && self.completed_seq.load(Ordering::Acquire) < target {
            guard = cvar.wait(guard).expect("script index idle wait");
        }
    }
}

impl DocIndexSubscriber for ScriptIndexWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.is_active {
            return;
        }
        // O(1) zero-wakeup fast path for pure prose documents.
        if event.snapshot.script_block_count() == 0 && !self.has_pending_work() {
            let cur = self.cache.snapshot.load();
            if cur.is_empty() {
                if cur.doc_id != event.doc_id {
                    self.cache.snapshot.store(Arc::new(ScriptIndexSnapshot {
                        doc_id: event.doc_id,
                        revision: cur.revision,
                        ..ScriptIndexSnapshot::default()
                    }));
                }
                return;
            }
        }
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send((seq, event.clone()));
        }
    }
}

impl Drop for ScriptIndexWorker {
    fn drop(&mut self) {
        self.cmd_tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}
