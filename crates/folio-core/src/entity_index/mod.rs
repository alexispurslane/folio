//! Unified two-pass background entity indexer (`EntityIndexWorker`), wait-free
//! `SharedEntityIndexCache`, screenplay structural extractors, Aho-Corasick plain-prose
//! matching, and Semantic Rename planner.
//!
//! Replaces `ScriptIndexWorker` completely with zero parallel mechanisms: screenplay
//! characters and scene locations feed the exact same unified index as `[[Target]]` /
//! `[[Target|Display]]` tags and explicit `DocumentMetadata::entities` definitions.

mod matcher;
mod rename;
mod script;

pub use matcher::{EntityFocusMatcher, ProseHitRaw, speaker_turn_canonical_name};
pub use rename::{
    EntityRenameMatch, EntityRenamePlan, TextReplacement, find_entity_prose_mentions,
    plan_entity_rename, plan_entity_rename_from_index, prose_mentions_from_entity_stats,
    rename_entity_in_metadata, upsert_entity_in_metadata,
};
pub use script::{
    CharacterStats, LocationStats, ScriptBlockFact, canonical_character_name, parse_scene_heading,
};

use crate::block_eval::{BlockEvalCache, EvalCancelToken};
use crate::doc_hub::{DocIndexSubscriber, DocumentEvent};
use crate::document::{
    Block, ComposedBlockDelta, DocumentSnapshot, EntityCategory, EntityEntry,
};
use crate::markdown::parse_entity_tags;
use arc_swap::ArcSwap;
#[cfg(not(target_arch = "wasm32"))]
use crossbeam_channel::{Receiver, Sender, unbounded};
use matcher::{EntityDictSpec, EntityDictionary};
use script::{
    canonical_character_name as script_canonical_character_name, classify_scene_intro,
    eval_script_block, normalize_uppercase_words, predict_next_character_from_facts,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
#[cfg(target_arch = "wasm32")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Condvar;
use std::sync::{Arc, Mutex, RwLock};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};

/// Upper bound on composed dirty blocks handled via block-local incremental splice before
/// falling back to a full parallel `BlockEvalPool` sweep.
const INCREMENTAL_PATCH_MAX_BLOCKS: usize = 256;

/// Minimum capacity floor for the Pass A and Pass B generation-keyed caches.
const MIN_FACT_CACHE_CAPACITY: usize = 4_096;

/// Constant cache epoch for Pass A (`BlockEvalCache` keyed by `(block.generation, 0)`).
const PASS_A_CACHE_EPOCH: u64 = 0;

/// Push callback notified with `(doc_id, revision)` after `SharedEntityIndexCache` stores a snapshot.
type PublishedCallback = Arc<dyn Fn(u64, u64) + Send + Sync>;

/// Sparse per-block Pass B plain-prose Aho-Corasick hits.
type PassBHits = Vec<(usize, Vec<ProseHitRaw>)>;

/// One inline `[[Target]]` or `[[Target|Display]]` tag extracted in Pass A.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassATag {
    pub raw_range: Range<usize>,
    pub target_name: String,
}

/// Compact per-block structural facts extracted in Pass A (screenplay cues + `[[...]]` tags).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassAFact {
    pub script: Option<ScriptBlockFact>,
    pub tags: Vec<PassATag>,
}

/// Kind of declared entity occurrence (strictly separate from plain-prose Aho-Corasick hits).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntityOccurrenceKind {
    EntityTag { raw_range: Range<usize> },
    ScriptCharacter,
    ScriptSceneHeading,
}

/// One declared occurrence of an entity in the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityOccurrence {
    pub block_idx: usize,
    pub kind: EntityOccurrenceKind,
}

/// One plain-prose Aho-Corasick hit outside `[[...]]` tags and screenplay `Character`/`SceneHeading` cues.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityProseHit {
    pub block_idx: usize,
    pub range: Range<usize>,
}

/// Aggregated statistics and occurrences for one indexed entity across prose and screenplays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityStats {
    pub canonical_name: String,
    pub category: EntityCategory,
    pub aliases: Vec<String>,
    pub case_sensitive: bool,
    pub is_explicit: bool,
    pub declared_occurrences: Vec<EntityOccurrence>,
    pub prose_hits: Vec<EntityProseHit>,
    /// Precomputed sorted, deduplicated union of declared and prose block indices.
    pub turn_blocks: Arc<[usize]>,
    pub script_character: Option<CharacterStats>,
    pub script_location: Option<LocationStats>,
}

impl EntityStats {
    /// Total count of declared occurrences plus plain-prose Aho-Corasick hits.
    pub fn total_mentions(&self) -> usize {
        self.declared_occurrences.len() + self.prose_hits.len()
    }
}

/// Immutable wait-free entity & screenplay index snapshot published by `EntityIndexWorker`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EntityIndexSnapshot {
    pub doc_id: u64,
    pub doc_version: u64,
    pub revision: u64,
    pub dictionary_fingerprint: u64,
    pub entities: Vec<EntityStats>,
    pub characters: Vec<CharacterStats>,
    pub locations: Vec<LocationStats>,
    script_facts: Vec<(usize, ScriptBlockFact)>,
}

impl EntityIndexSnapshot {
    /// Returns `true` when this snapshot holds zero indexed entities or screenplay facts.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
            && self.characters.is_empty()
            && self.locations.is_empty()
            && self.script_facts.is_empty()
    }

    /// Looks up an entity by canonical name or alias (exact match first, then case-insensitive).
    pub fn find_entity(&self, name: &str) -> Option<&EntityStats> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(exact) = self
            .entities
            .iter()
            .find(|e| e.canonical_name == trimmed)
        {
            return Some(exact);
        }
        let needle = normalize_entity_key(trimmed);
        if let Some(ci) = self
            .entities
            .iter()
            .find(|e| !e.case_sensitive && normalize_entity_key(&e.canonical_name) == needle)
        {
            return Some(ci);
        }
        self.entities.iter().find(|e| {
            e.aliases.iter().any(|a| {
                if e.case_sensitive {
                    a == trimmed
                } else {
                    normalize_entity_key(a) == needle
                }
            })
        })
    }

    /// Returns every block index matching `canonical_name` for Entity Focus Pass:
    /// all declared occurrences (`[[...]]` tags, screenplay `Character`/`SceneHeading` cues),
    /// plain-prose Aho-Corasick hits, and any screenplay `Dialogue` blocks spoken by that character.
    pub fn matching_blocks_for_entity(&self, canonical_name: &str) -> HashSet<usize> {
        let mut blocks = HashSet::new();
        let Some(entity) = self.find_entity(canonical_name) else {
            return blocks;
        };
        for occ in &entity.declared_occurrences {
            blocks.insert(occ.block_idx);
        }
        for hit in &entity.prose_hits {
            blocks.insert(hit.block_idx);
        }
        if let Some(ch) = &entity.script_character {
            collect_script_speaker_blocks(
                &self.script_facts,
                &ch.character_block_indices,
                &mut blocks,
            );
        }
        blocks
    }

    /// Predicts the next speaker at `block_idx` in `O(log F) + O(1)` local walk within the
    /// current scene.
    pub fn predict_next_character(&self, block_idx: usize) -> Vec<String> {
        predict_next_character_from_facts(&self.script_facts, &self.characters, block_idx)
    }
}

fn collect_script_speaker_blocks(
    script_facts: &[(usize, ScriptBlockFact)],
    character_block_indices: &[usize],
    blocks: &mut HashSet<usize>,
) {
    let mut active = false;
    for (b_idx, fact) in script_facts {
        match fact {
            ScriptBlockFact::SceneHeading { .. } => active = false,
            ScriptBlockFact::Character { .. } => {
                active = character_block_indices.binary_search(b_idx).is_ok();
                if active {
                    blocks.insert(*b_idx);
                }
            }
            ScriptBlockFact::Dialogue { .. } if active => {
                blocks.insert(*b_idx);
            }
            ScriptBlockFact::Dialogue { .. } | ScriptBlockFact::Other => {}
        }
    }
}

/// Normalizes an entity name into a whitespace-collapsed lowercase lookup key.
pub(crate) fn normalize_entity_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for word in name.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        for ch in word.chars() {
            for low in ch.to_lowercase() {
                out.push(low);
            }
        }
    }
    out
}

fn has_no_entity_sources(snapshot: &DocumentSnapshot) -> bool {
    snapshot.script_block_count() == 0
        && snapshot.entity_tag_block_count() == 0
        && snapshot
            .document_metadata()
            .is_none_or(|m| m.entities.is_empty())
}

fn eval_pass_a_block(block: &Block) -> Option<PassAFact> {
    if block.transclusion_id.is_some() || !block.data.supports_inline_markdown() {
        return None;
    }
    let script = eval_script_block(block);
    let tags = if block.data.contains_entity_tag_start() {
        let cow = block.data.editable_text();
        parse_entity_tags(&cow)
            .into_iter()
            .map(|t| PassATag {
                raw_range: t.raw_range,
                target_name: cow[t.target_range].to_owned(),
            })
            .collect()
    } else {
        Vec::new()
    };
    if script.is_none() && tags.is_empty() {
        None
    } else {
        Some(PassAFact { script, tags })
    }
}

struct RegistryBuilder {
    entities: Vec<EntityStats>,
    exact_map: HashMap<String, usize>,
    ci_map: HashMap<String, usize>,
}

impl RegistryBuilder {
    fn new() -> Self {
        Self {
            entities: Vec::new(),
            exact_map: HashMap::new(),
            ci_map: HashMap::new(),
        }
    }

    fn resolve(&self, name: &str) -> Option<usize> {
        let trimmed = name.trim();
        if let Some(&idx) = self.exact_map.get(trimmed) {
            return Some(idx);
        }
        let key = normalize_entity_key(trimmed);
        self.ci_map.get(&key).copied()
    }

    fn add_explicit(&mut self, entry: &EntityEntry) {
        let canonical = entry.canonical_name.trim();
        if canonical.is_empty() {
            return;
        }
        if self.resolve(canonical).is_some() {
            return;
        }
        let idx = self.entities.len();
        let aliases: Vec<String> = entry
            .aliases
            .iter()
            .map(|a| a.trim().to_owned())
            .filter(|a| !a.is_empty())
            .collect();
        self.exact_map.entry(canonical.to_owned()).or_insert(idx);
        if !entry.case_sensitive {
            self.ci_map
                .entry(normalize_entity_key(canonical))
                .or_insert(idx);
        }
        for alias in &aliases {
            self.exact_map.entry(alias.clone()).or_insert(idx);
            if !entry.case_sensitive {
                self.ci_map
                    .entry(normalize_entity_key(alias))
                    .or_insert(idx);
            }
        }
        self.entities.push(EntityStats {
            canonical_name: canonical.to_owned(),
            category: entry.category,
            aliases,
            case_sensitive: entry.case_sensitive,
            is_explicit: true,
            declared_occurrences: Vec::new(),
            prose_hits: Vec::new(),
            turn_blocks: Arc::from([]),
            script_character: None,
            script_location: None,
        });
    }

    fn resolve_or_insert_implicit(&mut self, name: &str, default_cat: EntityCategory) -> Option<usize> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(idx) = self.resolve(trimmed) {
            return Some(idx);
        }
        let idx = self.entities.len();
        self.exact_map.entry(trimmed.to_owned()).or_insert(idx);
        self.ci_map
            .entry(normalize_entity_key(trimmed))
            .or_insert(idx);
        self.entities.push(EntityStats {
            canonical_name: trimmed.to_owned(),
            category: default_cat,
            aliases: Vec::new(),
            case_sensitive: false,
            is_explicit: false,
            declared_occurrences: Vec::new(),
            prose_hits: Vec::new(),
            turn_blocks: Arc::from([]),
            script_character: None,
            script_location: None,
        });
        Some(idx)
    }
}

struct PassAFold {
    entities: Vec<EntityStats>,
    characters: Vec<CharacterStats>,
    locations: Vec<LocationStats>,
    script_facts: Vec<(usize, ScriptBlockFact)>,
    dictionary: Arc<EntityDictionary>,
}

fn merge_sorted_turn_blocks(
    declared: &[EntityOccurrence],
    prose: &[EntityProseHit],
) -> Arc<[usize]> {
    let mut out = Vec::with_capacity(declared.len() + prose.len());
    let (mut i, mut j) = (0usize, 0usize);
    while i < declared.len() && j < prose.len() {
        let a = declared[i].block_idx;
        let b = prose[j].block_idx;
        let next = if a <= b {
            i += 1;
            a
        } else {
            j += 1;
            b
        };
        if out.last().copied() != Some(next) {
            out.push(next);
        }
    }
    for occ in &declared[i..] {
        if out.last().copied() != Some(occ.block_idx) {
            out.push(occ.block_idx);
        }
    }
    for hit in &prose[j..] {
        if out.last().copied() != Some(hit.block_idx) {
            out.push(hit.block_idx);
        }
    }
    Arc::from(out)
}

impl PassAFold {
    fn into_snapshot(
        mut self,
        doc_id: u64,
        doc_version: u64,
        revision: u64,
        pass_b_hits: &[(usize, Vec<ProseHitRaw>)],
    ) -> EntityIndexSnapshot {
        for (block_idx, hits) in pass_b_hits {
            for hit in hits {
                if let Some(entity) = self.entities.get_mut(hit.entity_idx) {
                    entity.prose_hits.push(EntityProseHit {
                        block_idx: *block_idx,
                        range: hit.range.clone(),
                    });
                }
            }
        }
        for entity in &mut self.entities {
            entity.turn_blocks =
                merge_sorted_turn_blocks(&entity.declared_occurrences, &entity.prose_hits);
        }
        EntityIndexSnapshot {
            doc_id,
            doc_version,
            revision,
            dictionary_fingerprint: self.dictionary.fingerprint(),
            entities: self.entities,
            characters: self.characters,
            locations: self.locations,
            script_facts: self.script_facts,
        }
    }
}

struct CharacterAcc {
    stats: CharacterStats,
    last_scene_id: usize,
}

fn non_empty_or(preferred: String, fallback: &str) -> String {
    if preferred.is_empty() {
        fallback.to_owned()
    } else {
        preferred
    }
}

fn record_location_heading<K: Ord>(
    map: &mut BTreeMap<K, LocationStats>,
    key: K,
    display_name: impl FnOnce() -> String,
    flags: (bool, bool),
    block_idx: usize,
) {
    let (is_int, is_ext) = flags;
    let entry = map.entry(key).or_insert_with(|| LocationStats {
        name: display_name(),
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

fn record_character_cue<K: Ord>(
    map: &mut BTreeMap<K, CharacterAcc>,
    key: K,
    display_name: impl FnOnce() -> String,
    block_idx: usize,
    current_scene_id: usize,
) {
    map.entry(key)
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
                canonical_name: display_name(),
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

fn record_dialogue_line<K>(
    map: &mut BTreeMap<K::Owned, CharacterAcc>,
    key: &K,
    word_count: usize,
    block_idx: usize,
) where
    K: Ord + ToOwned + ?Sized,
    K::Owned: Ord + std::borrow::Borrow<K>,
{
    if let Some(acc) = map.get_mut(key) {
        acc.stats.line_count += 1;
        acc.stats.word_count += word_count;
        acc.stats.last_block_idx = block_idx;
    }
}

fn fold_script_facts(
    reg: &mut RegistryBuilder,
    facts: &[(usize, PassAFact)],
) -> (
    Vec<CharacterStats>,
    Vec<LocationStats>,
    Vec<(usize, ScriptBlockFact)>,
) {
    let mut script_facts: Vec<(usize, ScriptBlockFact)> = Vec::new();
    let mut char_map: BTreeMap<String, CharacterAcc> = BTreeMap::new();
    let mut loc_map: BTreeMap<String, LocationStats> = BTreeMap::new();
    let mut entity_char_map: BTreeMap<usize, CharacterAcc> = BTreeMap::new();
    let mut entity_loc_map: BTreeMap<usize, LocationStats> = BTreeMap::new();
    let mut current_scene_id = 0usize;
    let mut current_speaker: Option<(String, Option<usize>)> = None;

    for (block_idx, fact) in facts {
        let Some(sf) = &fact.script else {
            continue;
        };
        script_facts.push((*block_idx, sf.clone()));
        match sf {
            ScriptBlockFact::SceneHeading {
                intro,
                normalized_location,
                ..
            } => {
                current_scene_id += 1;
                current_speaker = None;
                if normalized_location.is_empty() {
                    continue;
                }
                let e_idx =
                    reg.resolve_or_insert_implicit(normalized_location, EntityCategory::Location);
                let flags = classify_scene_intro(intro);
                record_location_heading(
                    &mut loc_map,
                    normalized_location.clone(),
                    || normalized_location.clone(),
                    flags,
                    *block_idx,
                );
                if let Some(idx) = e_idx {
                    reg.entities[idx]
                        .declared_occurrences
                        .push(EntityOccurrence {
                            block_idx: *block_idx,
                            kind: EntityOccurrenceKind::ScriptSceneHeading,
                        });
                    let canon_loc = normalize_uppercase_words(&reg.entities[idx].canonical_name);
                    record_location_heading(
                        &mut entity_loc_map,
                        idx,
                        || non_empty_or(canon_loc, normalized_location),
                        flags,
                        *block_idx,
                    );
                }
            }
            ScriptBlockFact::Character { canonical_name, .. } => {
                let e_idx =
                    reg.resolve_or_insert_implicit(canonical_name, EntityCategory::Character);
                current_speaker = Some((canonical_name.clone(), e_idx));
                record_character_cue(
                    &mut char_map,
                    canonical_name.clone(),
                    || canonical_name.clone(),
                    *block_idx,
                    current_scene_id,
                );
                if let Some(idx) = e_idx {
                    reg.entities[idx]
                        .declared_occurrences
                        .push(EntityOccurrence {
                            block_idx: *block_idx,
                            kind: EntityOccurrenceKind::ScriptCharacter,
                        });
                    let (canon_ch, _) =
                        script_canonical_character_name(&reg.entities[idx].canonical_name);
                    record_character_cue(
                        &mut entity_char_map,
                        idx,
                        || non_empty_or(canon_ch, canonical_name),
                        *block_idx,
                        current_scene_id,
                    );
                }
            }
            ScriptBlockFact::Dialogue { word_count } => {
                if let Some((speaker, e_idx)) = &current_speaker {
                    record_dialogue_line(&mut char_map, speaker.as_str(), *word_count, *block_idx);
                    if let Some(idx) = e_idx {
                        record_dialogue_line(&mut entity_char_map, idx, *word_count, *block_idx);
                    }
                }
            }
            ScriptBlockFact::Other => {}
        }
    }

    for (idx, acc) in entity_char_map {
        reg.entities[idx].script_character = Some(acc.stats);
    }
    for (idx, loc) in entity_loc_map {
        reg.entities[idx].script_location = Some(loc);
    }

    let characters: Vec<CharacterStats> = char_map.into_values().map(|a| a.stats).collect();
    let locations: Vec<LocationStats> = loc_map.into_values().collect();
    (characters, locations, script_facts)
}

fn fold_pass_a(explicit_entries: &[EntityEntry], facts: &[(usize, PassAFact)]) -> PassAFold {
    let mut reg = RegistryBuilder::new();
    for entry in explicit_entries {
        reg.add_explicit(entry);
    }

    // Register [[Target]] tags first so implicit tags preserve user casing before uppercase cues.
    for (block_idx, fact) in facts {
        for tag in &fact.tags {
            if let Some(e_idx) =
                reg.resolve_or_insert_implicit(&tag.target_name, EntityCategory::Character)
            {
                reg.entities[e_idx]
                    .declared_occurrences
                    .push(EntityOccurrence {
                        block_idx: *block_idx,
                        kind: EntityOccurrenceKind::EntityTag {
                            raw_range: tag.raw_range.clone(),
                        },
                    });
            }
        }
    }

    let (characters, locations, script_facts) = fold_script_facts(&mut reg, facts);

    // Derive implicit entity categories order-independently from structural screenplay roles
    // (Character cue > SceneHeading location > inline tag default), then sort occurrences and
    // entities deterministically so `entity_idx` and `dictionary_fingerprint` stay canonical.
    for e in &mut reg.entities {
        if !e.is_explicit {
            e.category = if e.script_character.is_some() {
                EntityCategory::Character
            } else if e.script_location.is_some() {
                EntityCategory::Location
            } else {
                EntityCategory::Character
            };
        }
        e.declared_occurrences.sort_by_key(|o| o.block_idx);
    }
    reg.entities.sort_by(|a, b| {
        normalize_entity_key(&a.canonical_name)
            .cmp(&normalize_entity_key(&b.canonical_name))
            .then_with(|| a.canonical_name.cmp(&b.canonical_name))
    });

    let specs: Vec<EntityDictSpec> = reg
        .entities
        .iter()
        .enumerate()
        .map(|(entity_idx, e)| EntityDictSpec {
            entity_idx,
            canonical_name: e.canonical_name.clone(),
            category: e.category,
            aliases: e.aliases.clone(),
            case_sensitive: e.case_sensitive,
        })
        .collect();
    let dictionary = Arc::new(EntityDictionary::build(&specs));

    PassAFold {
        entities: reg.entities,
        characters,
        locations,
        script_facts,
        dictionary,
    }
}

fn splice_sparse_by_block<T: Clone>(
    prev: &[(usize, T)],
    delta: ComposedBlockDelta,
    dirty: Vec<(usize, T)>,
) -> Vec<(usize, T)> {
    let old_start = delta.start_block;
    let old_end = delta.old_end();
    let shift = delta.block_shift();

    let prefix_end = prev.partition_point(|(idx, _)| *idx < old_start);
    let suffix_start = prev.partition_point(|(idx, _)| *idx < old_end);

    let mut next = Vec::with_capacity(prefix_end + dirty.len() + (prev.len() - suffix_start));
    next.extend_from_slice(&prev[..prefix_end]);
    next.extend(dirty);
    for (idx, val) in &prev[suffix_start..] {
        let shifted = (*idx as isize + shift) as usize;
        next.push((shifted, val.clone()));
    }
    next
}

/// Uncached sequential differential oracle computing a complete `EntityIndexSnapshot` directly
/// from `snapshot`.
pub fn compute_entity_index_uncached(
    doc_id: u64,
    snapshot: &DocumentSnapshot,
) -> EntityIndexSnapshot {
    if has_no_entity_sources(snapshot) {
        return EntityIndexSnapshot {
            doc_id,
            doc_version: snapshot.version(),
            ..EntityIndexSnapshot::default()
        };
    }

    let explicit = snapshot
        .document_metadata()
        .map_or(&[][..], |m| m.entities.as_slice());

    let mut pass_a = Vec::new();
    for (idx, block) in snapshot.iter_blocks(0..snapshot.block_count()).enumerate() {
        if let Some(fact) = eval_pass_a_block(block) {
            pass_a.push((idx, fact));
        }
    }

    let fold = fold_pass_a(explicit, &pass_a);
    let mut pass_b = Vec::new();
    if !fold.dictionary.is_empty() {
        for (idx, block) in snapshot.iter_blocks(0..snapshot.block_count()).enumerate() {
            let hits = fold.dictionary.eval_block(block);
            if !hits.is_empty() {
                pass_b.push((idx, hits));
            }
        }
    }
    fold.into_snapshot(doc_id, snapshot.version(), 0, &pass_b)
}

/// Lock-free readable entity index cache shared between `EntityIndexWorker` and UI readers.
pub struct SharedEntityIndexCache {
    snapshot: ArcSwap<EntityIndexSnapshot>,
    pass_a_cache: Arc<BlockEvalCache<u64, Option<PassAFact>>>,
    pass_b_cache: Arc<BlockEvalCache<u64, Option<Vec<ProseHitRaw>>>>,
    revision: AtomicU64,
    full_sweep_count: AtomicU64,
    pass_b_sweep_count: AtomicU64,
    incremental_patch_count: AtomicU64,
}

impl Default for SharedEntityIndexCache {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedEntityIndexCache {
    pub fn new() -> Self {
        let pass_a_cache = Arc::new(BlockEvalCache::new(MIN_FACT_CACHE_CAPACITY));
        pass_a_cache.prepare_epoch(PASS_A_CACHE_EPOCH, MIN_FACT_CACHE_CAPACITY);
        let pass_b_cache = Arc::new(BlockEvalCache::new(MIN_FACT_CACHE_CAPACITY));
        Self {
            snapshot: ArcSwap::from_pointee(EntityIndexSnapshot::default()),
            pass_a_cache,
            pass_b_cache,
            revision: AtomicU64::new(0),
            full_sweep_count: AtomicU64::new(0),
            pass_b_sweep_count: AtomicU64::new(0),
            incremental_patch_count: AtomicU64::new(0),
        }
    }

    /// Wait-free read of the latest published immutable `EntityIndexSnapshot`.
    pub fn snapshot(&self) -> Arc<EntityIndexSnapshot> {
        self.snapshot.load_full()
    }

    /// Verifies lock-free cache invariants, snapshot sorting, and zero declared/prose overlap.
    pub fn check_invariants(&self) {
        self.pass_a_cache.check_invariants();
        self.pass_b_cache.check_invariants();
        let snap = self.snapshot.load();
        assert!(
            snap.entities.windows(2).all(|w| {
                let ka = (normalize_entity_key(&w[0].canonical_name), &w[0].canonical_name);
                let kb = (normalize_entity_key(&w[1].canonical_name), &w[1].canonical_name);
                ka < kb
            }),
            "EntityIndexSnapshot entities must be strictly sorted"
        );
        assert!(
            snap.characters
                .windows(2)
                .all(|w| w[0].canonical_name < w[1].canonical_name),
            "EntityIndexSnapshot characters must be strictly sorted"
        );
        assert!(
            snap.locations.windows(2).all(|w| w[0].name < w[1].name),
            "EntityIndexSnapshot locations must be strictly sorted"
        );
        assert!(
            snap.script_facts.windows(2).all(|w| w[0].0 < w[1].0),
            "EntityIndexSnapshot script_facts must be strictly sorted"
        );
        for entity in &snap.entities {
            assert_no_declared_prose_overlap(entity);
        }
    }

    fn store_snapshot(&self, mut next: EntityIndexSnapshot) -> u64 {
        let rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        next.revision = rev;
        self.snapshot.store(Arc::new(next));
        rev
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn full_sweep_count(&self) -> u64 {
        self.full_sweep_count.load(Ordering::Acquire)
    }

    pub fn pass_b_sweep_count(&self) -> u64 {
        self.pass_b_sweep_count.load(Ordering::Acquire)
    }

    pub fn incremental_patch_count(&self) -> u64 {
        self.incremental_patch_count.load(Ordering::Acquire)
    }
}

fn assert_no_declared_prose_overlap(entity: &EntityStats) {
    for hit in &entity.prose_hits {
        for occ in &entity.declared_occurrences {
            if occ.block_idx != hit.block_idx {
                continue;
            }
            match &occ.kind {
                EntityOccurrenceKind::EntityTag { raw_range } => {
                    assert!(
                        !(hit.range.start < raw_range.end && raw_range.start < hit.range.end),
                        "EF2 violation: prose hit {:?} overlaps tag {:?} on block {}",
                        hit.range,
                        raw_range,
                        hit.block_idx
                    );
                }
                EntityOccurrenceKind::ScriptCharacter
                | EntityOccurrenceKind::ScriptSceneHeading => {
                    panic!(
                        "EF2 violation: prose hit on screenplay cue block {}",
                        hit.block_idx
                    );
                }
            }
        }
    }
}

struct WorkerDocState {
    doc_id: u64,
    buffer_id: u64,
    doc_version: u64,
    dictionary_fingerprint: u64,
    pass_a_facts: Vec<(usize, PassAFact)>,
    pass_b_hits: Vec<(usize, Vec<ProseHitRaw>)>,
}

struct EntityWorkerLoop {
    cache: Arc<SharedEntityIndexCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    #[cfg(not(target_arch = "wasm32"))]
    idle_sync: Arc<(Mutex<u64>, Condvar)>,
    on_published: Arc<RwLock<Option<PublishedCallback>>>,
    state: Option<WorkerDocState>,
}

impl EntityWorkerLoop {
    #[cfg(not(target_arch = "wasm32"))]
    fn run(&mut self, rx: &Receiver<(u64, DocumentEvent)>) {
        while let Ok((mut seq, mut event)) = rx.recv() {
            while let Ok((newer_seq, newer_event)) = rx.try_recv() {
                seq = newer_seq;
                event = newer_event;
            }
            if self.process_event(seq, event) {
                self.mark_completed(seq);
            }
        }
    }

    fn process_event(&mut self, seq: u64, event: DocumentEvent) -> bool {
        if has_no_entity_sources(&event.snapshot) {
            let empty = EntityIndexSnapshot {
                doc_id: event.doc_id,
                doc_version: event.snapshot.version(),
                ..EntityIndexSnapshot::default()
            };
            let rev = self.cache.store_snapshot(empty);
            self.state = Some(WorkerDocState {
                doc_id: event.doc_id,
                buffer_id: event.snapshot.buffer_id(),
                doc_version: event.snapshot.version(),
                dictionary_fingerprint: 0,
                pass_a_facts: Vec::new(),
                pass_b_hits: Vec::new(),
            });
            self.notify_published(event.doc_id, rev);
            return true;
        }

        let incremental_delta = self.state.as_ref().and_then(|prev| {
            if prev.doc_id == event.doc_id && prev.buffer_id == event.snapshot.buffer_id() {
                event.snapshot.composed_delta_since(prev.doc_version)
            } else {
                None
            }
        });

        let cancel = EvalCancelToken::when_neq(Arc::clone(&self.submitted_seq), seq);
        let Some((pass_a_facts, pass_a_inc)) =
            self.eval_pass_a(&event.snapshot, incremental_delta, &cancel)
        else {
            return false;
        };

        let explicit = event
            .snapshot
            .document_metadata()
            .map_or(&[][..], |m| m.entities.as_slice());
        let fold = fold_pass_a(explicit, &pass_a_facts);
        let new_fp = fold.dictionary.fingerprint();

        let Some((pass_b_hits, pass_b_inc)) = self.eval_pass_b(
            &event.snapshot,
            incremental_delta,
            &fold.dictionary,
            cancel,
        ) else {
            return false;
        };

        if pass_a_inc && pass_b_inc {
            self.cache
                .incremental_patch_count
                .fetch_add(1, Ordering::Release);
        }

        let snap = fold.into_snapshot(event.doc_id, event.snapshot.version(), 0, &pass_b_hits);
        let rev = self.cache.store_snapshot(snap);
        self.state = Some(WorkerDocState {
            doc_id: event.doc_id,
            buffer_id: event.snapshot.buffer_id(),
            doc_version: event.snapshot.version(),
            dictionary_fingerprint: new_fp,
            pass_a_facts,
            pass_b_hits,
        });
        self.notify_published(event.doc_id, rev);
        true
    }

    fn eval_pass_a(
        &self,
        snapshot: &DocumentSnapshot,
        incremental_delta: Option<Option<ComposedBlockDelta>>,
        cancel: &EvalCancelToken,
    ) -> Option<(Vec<(usize, PassAFact)>, bool)> {
        match incremental_delta {
            Some(None) => Some((self.state.as_ref()?.pass_a_facts.clone(), true)),
            Some(Some(delta)) if delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS => {
                let total = snapshot.block_count();
                let dirty_range = delta.start_block..delta.new_end().min(total);
                let dirty = self.cache.pass_a_cache.eval_range_sparse_inline(
                    snapshot,
                    dirty_range,
                    &PASS_A_CACHE_EPOCH,
                    eval_pass_a_block,
                );
                let spliced =
                    splice_sparse_by_block(&self.state.as_ref()?.pass_a_facts, delta, dirty);
                Some((spliced, true))
            }
            _ => {
                let facts = self.cache.pass_a_cache.eval_all_sparse(
                    snapshot.clone(),
                    PASS_A_CACHE_EPOCH,
                    cancel.clone(),
                    eval_pass_a_block,
                )?;
                self.cache.full_sweep_count.fetch_add(1, Ordering::Release);
                Some((facts, false))
            }
        }
    }

    fn eval_pass_b(
        &self,
        snapshot: &DocumentSnapshot,
        incremental_delta: Option<Option<ComposedBlockDelta>>,
        dictionary: &Arc<EntityDictionary>,
        cancel: EvalCancelToken,
    ) -> Option<(PassBHits, bool)> {
        if dictionary.is_empty() {
            return Some((Vec::new(), true));
        }
        let new_fp = dictionary.fingerprint();
        let fp_unchanged = self
            .state
            .as_ref()
            .is_some_and(|prev| prev.dictionary_fingerprint == new_fp);
        if fp_unchanged {
            match incremental_delta {
                Some(None) => return Some((self.state.as_ref()?.pass_b_hits.clone(), true)),
                Some(Some(delta)) if delta.new_len <= INCREMENTAL_PATCH_MAX_BLOCKS => {
                    let total = snapshot.block_count();
                    let dirty_range = delta.start_block..delta.new_end().min(total);
                    let dirty = self.cache.pass_b_cache.eval_range_sparse_inline(
                        snapshot,
                        dirty_range,
                        &new_fp,
                        |block| {
                            let hits = dictionary.eval_block(block);
                            (!hits.is_empty()).then_some(hits)
                        },
                    );
                    let spliced =
                        splice_sparse_by_block(&self.state.as_ref()?.pass_b_hits, delta, dirty);
                    return Some((spliced, true));
                }
                _ => {}
            }
        }
        let dict_for_sweep = Arc::clone(dictionary);
        let hits = self.cache.pass_b_cache.eval_all_sparse(
            snapshot.clone(),
            new_fp,
            cancel,
            move |block| {
                let h = dict_for_sweep.eval_block(block);
                (!h.is_empty()).then_some(h)
            },
        )?;
        self.cache.pass_b_sweep_count.fetch_add(1, Ordering::Release);
        Some((hits, false))
    }

    fn notify_published(&self, doc_id: u64, rev: u64) {
        let cb = self.on_published.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(doc_id, rev);
        }
    }

    fn mark_completed(&self, seq: u64) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (lock, cvar) = &*self.idle_sync;
            let mut guard = lock.lock().expect("entity index idle lock");
            self.completed_seq.store(seq, Ordering::Release);
            *guard = seq;
            cvar.notify_all();
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.completed_seq.fetch_max(seq, Ordering::AcqRel);
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn drain_wasm_entity_queue(
    pending: &Mutex<Option<(u64, DocumentEvent)>>,
    scheduled: &AtomicBool,
    worker_loop: &Mutex<EntityWorkerLoop>,
) {
    loop {
        let next = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((seq, event)) = next {
            let mut guard = worker_loop
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.process_event(seq, event) {
                guard.mark_completed(seq);
            }
            continue;
        }
        scheduled.store(false, Ordering::Release);
        let has_more = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if has_more && !scheduled.swap(true, Ordering::AcqRel) {
            continue;
        }
        break;
    }
}

/// Dedicated background `DocIndexSubscriber` maintaining unified live entity and screenplay
/// indexes incrementally on `BlockEvalPool::global()` via two `BlockEvalCache` passes.
pub struct EntityIndexWorker {
    #[cfg(not(target_arch = "wasm32"))]
    cmd_tx: Option<Sender<(u64, DocumentEvent)>>,
    cache: Arc<SharedEntityIndexCache>,
    submitted_seq: Arc<AtomicU64>,
    completed_seq: Arc<AtomicU64>,
    #[cfg(not(target_arch = "wasm32"))]
    idle_sync: Arc<(Mutex<u64>, Condvar)>,
    on_published: Arc<RwLock<Option<PublishedCallback>>>,
    #[cfg(not(target_arch = "wasm32"))]
    handle: Option<JoinHandle<()>>,
    #[cfg(target_arch = "wasm32")]
    pending: Arc<Mutex<Option<(u64, DocumentEvent)>>>,
    #[cfg(target_arch = "wasm32")]
    scheduled: Arc<AtomicBool>,
    #[cfg(target_arch = "wasm32")]
    worker_loop: Arc<Mutex<EntityWorkerLoop>>,
}

impl EntityIndexWorker {
    /// Spawns the background entity index worker connected to `cache` (OS thread on native,
    /// microtask-coalesced `spawn_local` driver on `wasm32`).
    pub fn spawn(cache: Arc<SharedEntityIndexCache>) -> Self {
        let submitted_seq = Arc::new(AtomicU64::new(0));
        let completed_seq = Arc::new(AtomicU64::new(0));
        let on_published: Arc<RwLock<Option<PublishedCallback>>> = Arc::new(RwLock::new(None));

        #[cfg(not(target_arch = "wasm32"))]
        {
            let (cmd_tx, cmd_rx) = unbounded::<(u64, DocumentEvent)>();
            let idle_sync = Arc::new((Mutex::new(0u64), Condvar::new()));

            let mut worker_loop = EntityWorkerLoop {
                cache: Arc::clone(&cache),
                submitted_seq: Arc::clone(&submitted_seq),
                completed_seq: Arc::clone(&completed_seq),
                idle_sync: Arc::clone(&idle_sync),
                on_published: Arc::clone(&on_published),
                state: None,
            };
            let handle = thread::Builder::new()
                .name("folio-entity-index".into())
                .spawn(move || worker_loop.run(&cmd_rx))
                .expect("failed to spawn folio-entity-index worker");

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
        #[cfg(target_arch = "wasm32")]
        {
            let worker_loop = Arc::new(Mutex::new(EntityWorkerLoop {
                cache: Arc::clone(&cache),
                submitted_seq: Arc::clone(&submitted_seq),
                completed_seq: Arc::clone(&completed_seq),
                on_published: Arc::clone(&on_published),
                state: None,
            }));
            Self {
                cache,
                submitted_seq,
                completed_seq,
                on_published,
                pending: Arc::new(Mutex::new(None)),
                scheduled: Arc::new(AtomicBool::new(false)),
                worker_loop,
            }
        }
    }

    pub fn cache(&self) -> &Arc<SharedEntityIndexCache> {
        &self.cache
    }

    /// Registers a push callback fired with `(doc_id, revision)` strictly after cache store
    /// and strictly before `completed_seq` advances.
    pub fn set_on_published(&self, cb: Arc<dyn Fn(u64, u64) + Send + Sync>) {
        if let Ok(mut guard) = self.on_published.write() {
            *guard = Some(cb);
        }
    }

    pub fn has_pending_work(&self) -> bool {
        self.completed_seq.load(Ordering::Acquire) < self.submitted_seq.load(Ordering::Acquire)
    }

    pub fn wait_idle(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let target = self.submitted_seq.load(Ordering::Acquire);
            if self.completed_seq.load(Ordering::Acquire) >= target {
                return;
            }
            let (lock, cvar) = &*self.idle_sync;
            let mut guard = lock.lock().expect("entity index idle lock");
            while *guard < target {
                guard = cvar.wait(guard).expect("entity index idle wait");
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            drain_wasm_entity_queue(&self.pending, &self.scheduled, &self.worker_loop);
        }
    }

    fn notify_published(&self, doc_id: u64, rev: u64) {
        let cb = self.on_published.read().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(doc_id, rev);
        }
    }
}

impl DocIndexSubscriber for EntityIndexWorker {
    fn on_document_event(&self, event: &DocumentEvent) {
        if !event.is_active {
            return;
        }
        // O(1) zero-wakeup fast path for plain prose documents without script blocks,
        // `[[...]]` tags, or explicit `DocumentMetadata::entities`.
        if has_no_entity_sources(&event.snapshot) && !self.has_pending_work() {
            let cur = self.cache.snapshot.load();
            if cur.is_empty() {
                if cur.doc_id != event.doc_id {
                    let rev = self.cache.store_snapshot(EntityIndexSnapshot {
                        doc_id: event.doc_id,
                        doc_version: event.snapshot.version(),
                        ..EntityIndexSnapshot::default()
                    });
                    self.notify_published(event.doc_id, rev);
                }
                return;
            }
        }
        let seq = self.submitted_seq.fetch_add(1, Ordering::AcqRel) + 1;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(tx) = &self.cmd_tx {
            let _ = tx.send((seq, event.clone()));
        }
        #[cfg(target_arch = "wasm32")]
        {
            *self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((seq, event.clone()));
            if !self.scheduled.swap(true, Ordering::AcqRel) {
                let pending = Arc::clone(&self.pending);
                let scheduled = Arc::clone(&self.scheduled);
                let worker_loop = Arc::clone(&self.worker_loop);
                wasm_bindgen_futures::spawn_local(async move {
                    drain_wasm_entity_queue(&pending, &scheduled, &worker_loop);
                });
            }
        }
    }
}

impl Drop for EntityIndexWorker {
    fn drop(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cmd_tx.take();
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }
}
