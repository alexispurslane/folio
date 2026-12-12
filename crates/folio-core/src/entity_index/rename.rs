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
    let mut out = Vec::with_capacity(entity.prose_hits.len());
    for hit in &entity.prose_hits {
        if hit.block_idx >= snapshot.block_count() {
            continue;
        }
        let cow = snapshot.block(hit.block_idx).data.editable_text();
        if hit.range.end > cow.len() || !cow.is_char_boundary(hit.range.start) || !cow.is_char_boundary(hit.range.end) {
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
    let trimmed_old = old_canonical.trim();
    let trimmed_new = new_name.trim();
    if trimmed_old.is_empty() || trimmed_new.is_empty() {
        return EntityRenamePlan::default();
    }
    let new_upper = normalize_uppercase_words(trimmed_new);
    if new_upper.is_empty() {
        return EntityRenamePlan::default();
    }

    let idx = compute_entity_index_uncached(0, snapshot);
    let matched_entity = idx.find_entity(trimmed_old);
    let effective_old = matched_entity
        .map_or(trimmed_old, |e| e.canonical_name.as_str())
        .to_owned();
    let case_sensitive = matched_entity.is_some_and(|e| e.case_sensitive);
    let category = matched_entity.map_or(EntityCategory::Character, |e| e.category);
    let (old_script_canon, _) = canonical_character_name(&effective_old);
    let old_loc_upper = normalize_uppercase_words(&effective_old);

    let mut replacements: Vec<TextReplacement> = Vec::new();

    for (block_idx, block) in snapshot.iter_blocks(0..snapshot.block_count()).enumerate() {
        if !block.data.supports_inline_markdown() {
            continue;
        }
        // 1. Screenplay Character cues and SceneHeading locations.
        if let BlockData::Script { kind, text, .. } = &block.data {
            match kind {
                ScriptElementKind::Character if category == EntityCategory::Character => {
                    let cow = text.as_cow();
                    let (canon, _) = canonical_character_name(&cow);
                    if canon == old_script_canon
                        && let Some(range) = character_name_byte_range(&cow)
                    {
                        replacements.push((block_idx, range, new_upper.clone()));
                    }
                }
                ScriptElementKind::SceneHeading if category == EntityCategory::Location => {
                    let cow = text.as_cow();
                    let (_, loc, _) = parse_scene_heading(&cow);
                    if loc == old_loc_upper
                        && let Some(range) = scene_heading_location_byte_range(&cow)
                    {
                        replacements.push((block_idx, range, new_upper.clone()));
                    }
                }
                _ => {}
            }
        }

        // 2. Inline [[Target]] and [[Target|Display]] tags (preserving Custom display text!).
        if block.data.contains_entity_tag_start() {
            let cow = block.data.editable_text();
            for tag in parse_entity_tags(&cow) {
                let target = &cow[tag.target_range.clone()];
                if matches_target_name(target, &effective_old, case_sensitive) {
                    replacements.push((block_idx, tag.target_range, trimmed_new.to_owned()));
                }
            }
        }
    }

    // 3. Opt-in plain-prose Aho-Corasick hits (never overlapping tags/cues).
    if let Some(entity) = matched_entity
        && !included_prose_blocks.is_empty()
    {
        for hit in &entity.prose_hits {
            if !included_prose_blocks.contains(&hit.block_idx) {
                continue;
            }
            let cow = snapshot.block(hit.block_idx).data.editable_text();
            if hit.range.end > cow.len() {
                continue;
            }
            let matched = &cow[hit.range.clone()];
            let repl = adapt_prose_entity_replacement(matched, trimmed_new);
            replacements.push((hit.block_idx, hit.range.clone(), repl));
        }
    }

    replacements.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.start.cmp(&a.1.start)));
    // Deduplicate identical ranges just in case.
    replacements.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);

    // 4. Explicit DocumentMetadata::entities entry when present.
    let metadata_updated = snapshot.document_metadata().and_then(|meta| {
        let mut next = meta.clone();
        if rename_entity_in_metadata(&mut next, &effective_old, trimmed_new) {
            Some(next)
        } else {
            None
        }
    });

    EntityRenamePlan {
        text_replacements: replacements,
        metadata_updated,
    }
}

/// Renames a matching `EntityEntry::canonical_name` inside `meta.entities` if present.
pub fn rename_entity_in_metadata(
    meta: &mut DocumentMetadata,
    old_name: &str,
    new_name: &str,
) -> bool {
    let trimmed_new = new_name.trim();
    if trimmed_new.is_empty() {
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
    if let Some(existing) = meta.entities.iter_mut().find(|e| {
        if e.case_sensitive || entry.case_sensitive {
            e.canonical_name.trim() == match_name.trim()
                || normalize_entity_key(&e.canonical_name) == match_key
        } else {
            normalize_entity_key(&e.canonical_name) == match_key
        }
    }) {
        if *existing == entry {
            return false;
        }
        *existing = entry;
        return true;
    }
    meta.entities.push(entry);
    true
}
