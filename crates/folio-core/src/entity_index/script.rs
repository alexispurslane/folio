//! Screenplay structural extractors, canonicalizers, and next-speaker prediction shared
//! by `EntityIndexWorker` Pass A.

use crate::document::{Block, BlockData, ScriptElementKind};
use std::cmp::Reverse;
use std::collections::HashSet;

/// Maximum backward facts walked by `predict_next_character_from_facts` within one scene so
/// worst-case lookup remains strictly `O(log F) + O(1)` even in giant single-scene drafts.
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

/// Compact per-block fact extracted from screenplay blocks during Pass A.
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

/// Aggregated screenplay dialogue statistics for one canonical character.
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

/// Aggregated screenplay scene statistics for one normalized scene location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationStats {
    pub name: String,
    pub int_count: usize,
    pub ext_count: usize,
    pub scene_indices: Vec<usize>,
}

pub(crate) fn normalize_uppercase_words(raw: &str) -> String {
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

pub(crate) fn split_scene_time_of_day(rest: &str) -> (&str, Option<&str>) {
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

/// Returns the UTF-8 byte range of the location segment inside a `SceneHeading` block.
pub(crate) fn scene_heading_location_byte_range(raw: &str) -> Option<std::ops::Range<usize>> {
    let lead = raw.len() - raw.trim_start().len();
    let trimmed = &raw[lead..];
    if trimmed.is_empty() {
        return None;
    }
    let rem_start = match match_scene_intro(trimmed) {
        Some((prefix, rest)) => {
            let offset_in_trimmed = rest.as_ptr() as usize - trimmed.as_ptr() as usize;
            let _ = prefix;
            lead + offset_in_trimmed
        }
        None => lead,
    };
    let remainder = &raw[rem_start..];
    let (loc_raw, _) = split_scene_time_of_day(remainder);
    let loc_lead = loc_raw.len() - loc_raw.trim_start().len();
    let loc_trimmed_len = loc_raw.trim().len();
    if loc_trimmed_len == 0 {
        return None;
    }
    let start = rem_start + loc_lead;
    Some(start..(start + loc_trimmed_len))
}

pub(crate) fn classify_scene_intro(intro: &str) -> (bool, bool) {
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

pub(crate) fn eval_script_block(block: &Block) -> Option<ScriptBlockFact> {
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

pub(crate) fn predict_next_character_from_facts(
    facts: &[(usize, ScriptBlockFact)],
    characters: &[CharacterStats],
    block_idx: usize,
) -> Vec<String> {
    let pos = facts.partition_point(|(idx, _)| *idx < block_idx);
    let mut recent_scene: Vec<&str> = Vec::new();
    let mut walked = 0usize;

    for (_, fact) in facts[..pos].iter().rev() {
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

    let mut ranked: Vec<String> = Vec::with_capacity(characters.len());
    let mut seen: HashSet<&str> = HashSet::with_capacity(characters.len());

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

    let mut rest: Vec<&CharacterStats> = characters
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
