//! Unified Semantic Rename planner across screenplay cues, `[[Target]]` / `[[Target|Display]]`
//! entity tags, opt-in plain-prose Aho-Corasick mentions, and `DocumentMetadata::entities`.

use super::script::{
    canonical_character_name, normalize_uppercase_words, parse_scene_heading,
    scene_heading_location_byte_range,
};
use super::{compute_entity_index_uncached, normalize_entity_key};
use crate::document::{
    BlockData, DocumentMetadata, DocumentSnapshot, EntityCategory, EntityEntry, ScriptElementKind,
};
use crate::markdown::parse_entity_tags;
use crate::search::adapt_replacement_case;
use std::collections::HashSet;
use std::ops::Range;

/// One tuple `(block_idx, byte_range, replacement)` ready for `DocumentBuffer::apply_text_replacements`.
pub type TextReplacement = (usize, Range<usize>, String);

/// Opt-in whole-word plain-prose (or screenplay `Action`) entity mention for Semantic Rename preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityRenameMatch {
    pub block_idx: usize,
    pub range: Range<usize>,
    pub snippet: String,
}

/// Complete Semantic Rename plan combining sorted text replacements and an optional updated
/// `DocumentMetadata` payload when the renamed entity has an explicit entry in `entities`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct EntityRenamePlan {
    pub text_replacements: Vec<TextReplacement>,
    pub metadata_updated: Option<DocumentMetadata>,
}

fn build_mention_snippet(text: &str, range: &Range<usize>) -> String {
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

/// Builds opt-in plain-prose rename preview rows directly from precomputed `EntityStats::prose_hits`
/// without re-running full-document Aho-Corasick indexing.
pub fn prose_mentions_from_entity_stats(
    snapshot: &DocumentSnapshot,
    entity: &super::EntityStats,
) -> Vec<EntityRenameMatch> {
    let mut out = Vec::with_capacity(entity.prose_hits.len());
    for hit in &entity.prose_hits {
        if hit.block_idx >= snapshot.block_count() {
            continue;
        }
        let cow = snapshot.block(hit.block_idx).data.editable_text();
        if hit.range.end > cow.len()
            || !cow.is_char_boundary(hit.range.start)
            || !cow.is_char_boundary(hit.range.end)
        {
            continue;
        }
        out.push(EntityRenameMatch {
            block_idx: hit.block_idx,
            range: hit.range.clone(),
            snippet: build_mention_snippet(&cow, &hit.range),
        });
    }
    out
}

/// Finds all plain-prose Aho-Corasick mentions (including screenplay `Action` and `Dialogue`
/// blocks, never overlapping `[[...]]` tags or `Character`/`SceneHeading` cues) for `entity_name`.
pub fn find_entity_prose_mentions(
    snapshot: &DocumentSnapshot,
    entity_name: &str,
) -> Vec<EntityRenameMatch> {
    let trimmed = entity_name.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let idx = compute_entity_index_uncached(0, snapshot);
    let Some(entity) = idx.find_entity(trimmed) else {
        return Vec::new();
    };
    prose_mentions_from_entity_stats(snapshot, entity)
}

fn character_name_byte_range(text: &str) -> Option<Range<usize>> {
    let prefix_end = text.find('(').unwrap_or(text.len());
    let prefix = &text[..prefix_end];
    let trimmed_start = prefix.len() - prefix.trim_start().len();
    let trimmed_end = prefix.trim_end().len();
    (trimmed_start < trimmed_end).then_some(trimmed_start..trimmed_end)
}

fn adapt_prose_entity_replacement(matched: &str, new_name: &str) -> String {
    let has_mixed_case =
        new_name.chars().any(char::is_uppercase) && new_name.chars().any(char::is_lowercase);
    if has_mixed_case {
        let alpha_count = matched.chars().filter(|c| c.is_alphabetic()).count();
        if alpha_count >= 2
            && matched
                .chars()
                .filter(|c| c.is_alphabetic())
                .all(char::is_uppercase)
        {
            return new_name.to_uppercase();
        }
        return new_name.to_owned();
    }
    let lower = new_name.to_lowercase();
    adapt_replacement_case(matched, &lower, &lower, true)
}

fn matches_target_name(candidate: &str, canonical: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        candidate.trim() == canonical.trim()
    } else {
        normalize_entity_key(candidate) == normalize_entity_key(canonical)
    }
}

struct RenameBlockSpec<'a> {
    effective_old: &'a str,
    trimmed_new: &'a str,
    new_upper: &'a str,
    old_script_canon: &'a str,
    old_loc_upper: &'a str,
    category: EntityCategory,
    case_sensitive: bool,
}

fn collect_declared_replacements_in_block(
    block: &crate::document::Block,
    block_idx: usize,
    spec: &RenameBlockSpec<'_>,
    replacements: &mut Vec<TextReplacement>,
) {
    if block.transclusion_id.is_some() || !block.data.supports_inline_markdown() {
        return;
    }
    if let BlockData::Script { kind, text, .. } = &block.data {
        match kind {
            ScriptElementKind::Character if spec.category == EntityCategory::Character => {
                let cow = text.as_cow();
                let (canon, _) = canonical_character_name(&cow);
                if canon == spec.old_script_canon
                    && let Some(range) = character_name_byte_range(&cow)
                {
                    replacements.push((block_idx, range, spec.new_upper.to_owned()));
                }
            }
            ScriptElementKind::SceneHeading if spec.category == EntityCategory::Location => {
                let cow = text.as_cow();
                let (_, loc, _) = parse_scene_heading(&cow);
                if loc == spec.old_loc_upper
                    && let Some(range) = scene_heading_location_byte_range(&cow)
                {
                    replacements.push((block_idx, range, spec.new_upper.to_owned()));
                }
            }
            _ => {}
        }
    }
    if block.data.contains_entity_tag_start() {
        let cow = block.data.editable_text();
        for tag in parse_entity_tags(&cow) {
            let target = &cow[tag.target_range.clone()];
            if matches_target_name(target, spec.effective_old, spec.case_sensitive) {
                replacements.push((block_idx, tag.target_range, spec.trimmed_new.to_owned()));
            }
        }
    }
}

fn is_valid_entity_rename_target(trimmed_new: &str) -> bool {
    !trimmed_new.is_empty() && !trimmed_new.contains(['[', ']', '|', '\n', '\r'])
}

fn sort_and_filter_non_overlapping_desc(mut replacements: Vec<TextReplacement>) -> Vec<TextReplacement> {
    replacements.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.start.cmp(&b.1.start))
            .then_with(|| b.1.end.cmp(&a.1.end))
    });
    let mut filtered: Vec<TextReplacement> = Vec::with_capacity(replacements.len());
    for item in replacements {
        let overlaps = filtered
            .last()
            .is_some_and(|prev| prev.0 == item.0 && item.1.start < prev.1.end);
        if !overlaps {
            filtered.push(item);
        }
    }
    filtered.reverse();
    filtered
}

/// Plans exact byte replacements and optional `DocumentMetadata::entities` update using an already
/// computed [`super::EntityIndexSnapshot`], visiting only matching blocks instead of scanning `0..B`.
pub fn plan_entity_rename_from_index(
    snapshot: &DocumentSnapshot,
    index: &super::EntityIndexSnapshot,
    old_canonical: &str,
    new_name: &str,
    included_prose_blocks: &HashSet<usize>,
) -> EntityRenamePlan {
    let trimmed_old = old_canonical.trim();
    let trimmed_new = new_name.trim();
    if trimmed_old.is_empty() || !is_valid_entity_rename_target(trimmed_new) {
        return EntityRenamePlan::default();
    }
    let new_upper = normalize_uppercase_words(trimmed_new);
    if new_upper.is_empty() {
        return EntityRenamePlan::default();
    }

    let matched_entity = index.find_entity(trimmed_old);
    let effective_old = matched_entity
        .map_or(trimmed_old, |e| e.canonical_name.as_str())
        .to_owned();
    let case_sensitive = matched_entity.is_some_and(|e| e.case_sensitive);
    let category = matched_entity.map_or(EntityCategory::Character, |e| e.category);
    let (old_script_canon, _) = canonical_character_name(&effective_old);
    let old_loc_upper = normalize_uppercase_words(&effective_old);

    let mut candidate_blocks: Vec<usize> = Vec::new();
    if let Some(entity) = matched_entity {
        candidate_blocks.extend(entity.declared_occurrences.iter().map(|o| o.block_idx));
    }
    if category == EntityCategory::Character
        && let Some(ch) = index
            .characters
            .iter()
            .find(|c| c.canonical_name == old_script_canon)
    {
        candidate_blocks.extend(ch.character_block_indices.iter().copied());
    }
    if category == EntityCategory::Location
        && let Some(loc) = index.locations.iter().find(|l| l.name == old_loc_upper)
    {
        candidate_blocks.extend(loc.scene_indices.iter().copied());
    }
    candidate_blocks.sort_unstable();
    candidate_blocks.dedup();

    let spec = RenameBlockSpec {
        effective_old: &effective_old,
        trimmed_new,
        new_upper: &new_upper,
        old_script_canon: &old_script_canon,
        old_loc_upper: &old_loc_upper,
        category,
        case_sensitive,
    };

    let mut replacements: Vec<TextReplacement> = Vec::new();
    let total = snapshot.block_count();
    for block_idx in candidate_blocks {
        if block_idx < total {
            collect_declared_replacements_in_block(
                snapshot.block(block_idx),
                block_idx,
                &spec,
                &mut replacements,
            );
        }
    }

    if let Some(entity) = matched_entity
        && !included_prose_blocks.is_empty()
    {
        for hit in &entity.prose_hits {
            if !included_prose_blocks.contains(&hit.block_idx) || hit.block_idx >= total {
                continue;
            }
            let block = snapshot.block(hit.block_idx);
            if block.transclusion_id.is_some() {
                continue;
            }
            let cow = block.data.editable_text();
            if hit.range.end > cow.len()
                || !cow.is_char_boundary(hit.range.start)
                || !cow.is_char_boundary(hit.range.end)
            {
                continue;
            }
            let matched = &cow[hit.range.clone()];
            let repl = adapt_prose_entity_replacement(matched, trimmed_new);
            replacements.push((hit.block_idx, hit.range.clone(), repl));
        }
    }

    let replacements = sort_and_filter_non_overlapping_desc(replacements);

    let metadata_updated = snapshot.document_metadata().and_then(|meta| {
        let mut next = meta.clone();
        rename_entity_in_metadata(&mut next, &effective_old, trimmed_new).then_some(next)
    });

    EntityRenamePlan {
        text_replacements: replacements,
        metadata_updated,
    }
}

/// Plans exact byte replacements and optional `DocumentMetadata::entities` update for renaming
/// `old_canonical` to `new_name`:
///
/// - Screenplay `Character` cues (preserving parenthetical extensions like `(V.O.)`).
/// - Screenplay `SceneHeading` locations when renaming a `Location` entity (preserving intro and
///   time-of-day suffix).
/// - Inline `[[Old]]` -> `[[New]]` and `[[Old|Custom]]` -> `[[New|Custom]]` (preserving custom
///   display text verbatim).
/// - Opt-in plain-prose Aho-Corasick hits in blocks listed in `included_prose_blocks`.
/// - Explicit `DocumentMetadata::entities` entry canonical name when present.
///
/// `text_replacements` are sorted in descending `(block_idx, range.start)` order for direct use
/// with `DocumentBuffer::apply_text_replacements`.
pub fn plan_entity_rename(
    snapshot: &DocumentSnapshot,
    old_canonical: &str,
    new_name: &str,
    included_prose_blocks: &HashSet<usize>,
) -> EntityRenamePlan {
    let idx = compute_entity_index_uncached(0, snapshot);
    plan_entity_rename_from_index(snapshot, &idx, old_canonical, new_name, included_prose_blocks)
}

/// Renames a matching `EntityEntry::canonical_name` inside `meta.entities` if present.
pub fn rename_entity_in_metadata(
    meta: &mut DocumentMetadata,
    old_name: &str,
    new_name: &str,
) -> bool {
    let trimmed_new = new_name.trim();
    if !is_valid_entity_rename_target(trimmed_new) {
        return false;
    }
    let old_key = normalize_entity_key(old_name);
    for entry in &mut meta.entities {
        let matches = if entry.case_sensitive {
            entry.canonical_name.trim() == old_name.trim()
        } else {
            normalize_entity_key(&entry.canonical_name) == old_key
        };
        if matches {
            if entry.canonical_name == trimmed_new {
                return false;
            }
            entry.canonical_name = trimmed_new.to_owned();
            return true;
        }
    }
    false
}

/// Inserts or updates `entry` inside `meta.entities` (matching by `old_name` when supplied,
/// or by `entry.canonical_name` otherwise).
pub fn upsert_entity_in_metadata(
    meta: &mut DocumentMetadata,
    old_name: Option<&str>,
    mut entry: EntityEntry,
) -> bool {
    entry.canonical_name = entry.canonical_name.trim().to_owned();
    if entry.canonical_name.is_empty() {
        return false;
    }
    entry.aliases = entry
        .aliases
        .into_iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty() && a != &entry.canonical_name)
        .collect();

    let match_name = old_name.unwrap_or(&entry.canonical_name);
    let match_key = normalize_entity_key(match_name);
    if let Some(existing) = meta
        .entities
        .iter_mut()
        .find(|e| normalize_entity_key(&e.canonical_name) == match_key)
    {
        if *existing == entry {
            return false;
        }
        *existing = entry;
        return true;
    }
    meta.entities.push(entry);
    true
}

#[cfg(test)]
mod red_green_tests {
    use super::*;
    use crate::document::{BlockData, DocumentBuffer, ScriptElementKind};
    use proptest::prelude::*;

    #[test]
    fn entity_stats_turn_blocks_matches_sorted_dedup_declared_and_prose() {
        let buf = DocumentBuffer::from_blocks(vec![
            BlockData::DocumentMetadata(Box::new(DocumentMetadata {
                entities: vec![EntityEntry {
                    canonical_name: "Valen".into(),
                    category: EntityCategory::Character,
                    aliases: vec!["Captain V".into()],
                    case_sensitive: false,
                }],
                ..DocumentMetadata::default()
            })),
            BlockData::text("Meet [[Valen|The Captain]] and Captain V."),
            BlockData::text("Quiet harbor."),
            BlockData::text("Captain V checks the compass."),
            BlockData::script(ScriptElementKind::Character, "VALEN"),
            BlockData::script(ScriptElementKind::Dialogue, "Cast off now."),
        ]);
        let snap = buf.snapshot();
        let idx = compute_entity_index_uncached(1, &snap);
        let entity = idx.find_entity("Valen").expect("Valen indexed");
        assert_eq!(entity.turn_blocks.as_ref(), &[1, 3, 4]);
        assert_eq!(idx.doc_version, snap.version);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        #[test]
        fn indexed_rename_and_prose_mentions_match_uncached_oracle(
            include_prose in proptest::collection::vec(any::<bool>(), 1..8),
            case_sensitive in any::<bool>(),
            is_location in any::<bool>(),
        ) {
            let mut blocks = vec![BlockData::DocumentMetadata(Box::new(DocumentMetadata {
                entities: vec![EntityEntry {
                    canonical_name: if is_location { "HARBOR".into() } else { "Valen".into() },
                    category: if is_location { EntityCategory::Location } else { EntityCategory::Character },
                    aliases: vec![if is_location { "The Dock".into() } else { "Captain V".into() }],
                    case_sensitive,
                }],
                ..DocumentMetadata::default()
            }))];
            for (i, flag) in include_prose.iter().enumerate() {
                if is_location {
                    if i % 3 == 0 {
                        blocks.push(BlockData::script(ScriptElementKind::SceneHeading, "INT. HARBOR - NIGHT"));
                    } else if *flag {
                        blocks.push(BlockData::text("We met near HARBOR and [[HARBOR|The Bay]]."));
                    } else {
                        blocks.push(BlockData::text("The Dock was quiet."));
                    }
                } else if i % 3 == 0 {
                    blocks.push(BlockData::script(ScriptElementKind::Character, "VALEN (V.O.)"));
                    blocks.push(BlockData::script(ScriptElementKind::Dialogue, "Steady."));
                } else if *flag {
                    blocks.push(BlockData::text("Valen and [[Valen|Boss]] walked past Captain V."));
                } else {
                    blocks.push(BlockData::text("Unrelated line."));
                }
            }
            let buf = DocumentBuffer::from_blocks(blocks);
            let snap = buf.snapshot();
            let idx = compute_entity_index_uncached(1, &snap);
            let old = if is_location { "HARBOR" } else { "Valen" };
            let new_name = if is_location { "PIER NINE" } else { "Kael" };
            let selected: HashSet<usize> = include_prose
                .iter()
                .enumerate()
                .filter_map(|(i, b)| b.then_some(i + 1))
                .collect();

            let expected_mentions = find_entity_prose_mentions(&snap, old);
            let entity = idx.find_entity(old).expect("entity indexed");
            let actual_mentions = prose_mentions_from_entity_stats(&snap, entity);
            prop_assert_eq!(actual_mentions, expected_mentions);

            let expected_plan = plan_entity_rename(&snap, old, new_name, &selected);
            let actual_plan = plan_entity_rename_from_index(&snap, &idx, old, new_name, &selected);
            prop_assert_eq!(actual_plan, expected_plan);
        }
    }
}
