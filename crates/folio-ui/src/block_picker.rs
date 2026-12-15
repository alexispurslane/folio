//! Fuzzy + frecency block-type ranking shared by the `+` Insert Picker and left-gripper
//! "Turn into" Block Menu popovers.

use crate::command_palette::{PaletteUsageEntry, frecency_bonus};
use folio_core::BlockType;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use std::collections::BTreeMap;

/// Iced widget ID for the auto-focused search box inside the `+` Insert Picker popover.
pub const INSERT_PICKER_SEARCH_ID: &str = "insert-picker-search";

/// Iced widget ID for the auto-focused search box inside the Block Menu ("Turn into") popover.
pub const BLOCK_MENU_SEARCH_ID: &str = "block-menu-search";

/// Maximum rows rendered in the fuzzy-filtered vertical list inside block popovers.
pub const BLOCK_PICKER_MAX_RESULTS: usize = 8;

/// Widget ID for the grouped `Heading ▾` dropdown tile inside Block Picker / Turn Into.
pub const BLOCK_PICKER_GROUP_HEADING_ID: &str = "block-picker-group-heading";

/// Widget ID for the grouped `Alert ▾` dropdown tile inside Block Picker / Turn Into.
pub const BLOCK_PICKER_GROUP_ALERT_ID: &str = "block-picker-group-alert";

/// Widget ID for the grouped `Script ▾` dropdown tile inside Block Picker / Turn Into.
pub const BLOCK_PICKER_GROUP_SCRIPT_ID: &str = "block-picker-group-script";

/// Multi-variant block family collapsed into an in-place dropdown tile when the picker query is empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockPickerGroup {
    Heading,
    Alert,
    Script,
}

/// One cell in the default empty-query Block Picker / Turn Into 2-column grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockPickerGridEntry {
    Single(BlockType),
    Group(BlockPickerGroup),
}

const HEADING_GROUP_MEMBERS: [BlockType; 6] = [
    BlockType::Heading1,
    BlockType::Heading2,
    BlockType::Heading3,
    BlockType::Heading4,
    BlockType::Heading5,
    BlockType::Heading6,
];

const ALERT_GROUP_MEMBERS: [BlockType; 5] = [
    BlockType::CalloutNote,
    BlockType::CalloutTip,
    BlockType::CalloutImportant,
    BlockType::CalloutWarning,
    BlockType::CalloutCaution,
];

/// All seven composable screenplay block types collapsed under `BlockPickerGroup::Script`.
pub const SCRIPT_GROUP_MEMBERS: [BlockType; 7] = [
    BlockType::SceneHeading,
    BlockType::Action,
    BlockType::Character,
    BlockType::Parenthetical,
    BlockType::Dialogue,
    BlockType::Transition,
    BlockType::Shot,
];

/// Returns the ordered variants inside `group`.
pub const fn group_members(group: BlockPickerGroup) -> &'static [BlockType] {
    match group {
        BlockPickerGroup::Heading => &HEADING_GROUP_MEMBERS,
        BlockPickerGroup::Alert => &ALERT_GROUP_MEMBERS,
        BlockPickerGroup::Script => &SCRIPT_GROUP_MEMBERS,
    }
}

/// Returns the closed tile and opened header label for `group`.
pub const fn group_label(group: BlockPickerGroup) -> &'static str {
    match group {
        BlockPickerGroup::Heading => "Heading",
        BlockPickerGroup::Alert => "Alert",
        BlockPickerGroup::Script => "Script",
    }
}

/// Returns the short badge printed inside the grouped tile trigger.
pub const fn group_badge(group: BlockPickerGroup) -> &'static str {
    match group {
        BlockPickerGroup::Heading => "H",
        BlockPickerGroup::Alert => "!",
        BlockPickerGroup::Script => "SCR",
    }
}

/// Returns the stable widget ID for `group`'s trigger tile.
pub const fn group_trigger_id(group: BlockPickerGroup) -> &'static str {
    match group {
        BlockPickerGroup::Heading => BLOCK_PICKER_GROUP_HEADING_ID,
        BlockPickerGroup::Alert => BLOCK_PICKER_GROUP_ALERT_ID,
        BlockPickerGroup::Script => BLOCK_PICKER_GROUP_SCRIPT_ID,
    }
}

/// Returns the compact menu-row label for a variant shown inside its group's dropdown.
pub fn group_member_label(bt: BlockType) -> &'static str {
    match bt {
        BlockType::CalloutNote => "Note",
        BlockType::CalloutTip => "Tip",
        BlockType::CalloutImportant => "Important",
        BlockType::CalloutWarning => "Warning",
        BlockType::CalloutCaution => "Caution",
        other => other.display_name(),
    }
}

/// Returns `true` when `bt` belongs to `group`.
pub fn group_contains(group: BlockPickerGroup, bt: BlockType) -> bool {
    group_members(group).contains(&bt)
}

/// Collapses Heading, Alert, and Script variants inside `candidates` into one grouped dropdown
/// entry each while preserving canonical order for the empty-query 2-column grid.
pub fn build_default_picker_grid(candidates: &[BlockType]) -> Vec<BlockPickerGridEntry> {
    let mut out = Vec::with_capacity(candidates.len());
    let mut emitted_heading = false;
    let mut emitted_alert = false;
    let mut emitted_script = false;
    for &bt in candidates {
        if group_contains(BlockPickerGroup::Heading, bt) {
            if !emitted_heading {
                out.push(BlockPickerGridEntry::Group(BlockPickerGroup::Heading));
                emitted_heading = true;
            }
        } else if group_contains(BlockPickerGroup::Alert, bt) {
            if !emitted_alert {
                out.push(BlockPickerGridEntry::Group(BlockPickerGroup::Alert));
                emitted_alert = true;
            }
        } else if group_contains(BlockPickerGroup::Script, bt) {
            if !emitted_script {
                out.push(BlockPickerGridEntry::Group(BlockPickerGroup::Script));
                emitted_script = true;
            }
        } else {
            out.push(BlockPickerGridEntry::Single(bt));
        }
    }
    out
}

/// Returns the grid cell index in `entries` matching `bt` (either directly or inside its group).
pub fn grid_index_for_block_type(
    entries: &[BlockPickerGridEntry],
    bt: BlockType,
) -> Option<usize> {
    entries.iter().position(|entry| match *entry {
        BlockPickerGridEntry::Single(s) => s == bt,
        BlockPickerGridEntry::Group(g) => group_contains(g, bt),
    })
}

/// Steps a selection index across the 2-column empty-query picker grid (`count` cells).
/// Horizontal steps (`dx`) cycle in reading order; vertical steps (`dy`) move by 2-column rows
/// within the same column and wrap symmetrically so `Up` and `Down` are exact inverses.
pub fn step_picker_grid(selected: usize, count: usize, dx: isize, dy: isize) -> usize {
    if count == 0 {
        return 0;
    }
    let cur = selected.min(count - 1);
    if dx > 0 {
        return (cur + 1) % count;
    }
    if dx < 0 {
        return (cur + count - 1) % count;
    }
    let col = cur % 2;
    if dy > 0 {
        if cur + 2 < count {
            cur + 2
        } else if col < count {
            col
        } else {
            0
        }
    } else if dy < 0 {
        if cur >= 2 {
            cur - 2
        } else {
            let last = count - 1;
            if last % 2 == col {
                last
            } else {
                last.saturating_sub(1)
            }
        }
    } else {
        cur
    }
}

/// Stable key used to persist block-type selection frecency in `AppSettings::block_type_usage`.
pub const fn block_type_stable_key(bt: BlockType) -> &'static str {
    match bt {
        BlockType::Text => "text",
        BlockType::Heading1 => "heading1",
        BlockType::Heading2 => "heading2",
        BlockType::Heading3 => "heading3",
        BlockType::Heading4 => "heading4",
        BlockType::Heading5 => "heading5",
        BlockType::Heading6 => "heading6",
        BlockType::BulletItem => "bullet_item",
        BlockType::NumberedItem => "numbered_item",
        BlockType::Quote => "quote",
        BlockType::CalloutNote => "callout_note",
        BlockType::CalloutTip => "callout_tip",
        BlockType::CalloutImportant => "callout_important",
        BlockType::CalloutWarning => "callout_warning",
        BlockType::CalloutCaution => "callout_caution",
        BlockType::Code => "code",
        BlockType::Latex => "latex",
        BlockType::Image => "image",
        BlockType::Video => "video",
        BlockType::Transclusion => "transclusion",
        BlockType::Table => "table",
        BlockType::Divider => "divider",
        BlockType::DocumentMetadata => "document_metadata",
        BlockType::BibliographyEntry => "bibliography_entry",
        BlockType::SceneHeading => "scene_heading",
        BlockType::Action => "action",
        BlockType::Character => "character",
        BlockType::Parenthetical => "parenthetical",
        BlockType::Dialogue => "dialogue",
        BlockType::Transition => "transition",
        BlockType::Shot => "shot",
    }
}

/// Natural-language aliases and syntax keywords searched alongside display name and badge.
pub const fn block_type_keywords(bt: BlockType) -> &'static str {
    match bt {
        BlockType::Text => "paragraph body prose plain normal",
        BlockType::Heading1 => "h1 title chapter section header",
        BlockType::Heading2 => "h2 subtitle section header",
        BlockType::Heading3 => "h3 subheading subsection header",
        BlockType::Heading4 => "h4 heading header",
        BlockType::Heading5 => "h5 heading header",
        BlockType::Heading6 => "h6 heading header",
        BlockType::BulletItem => "unordered list bullet point dash item",
        BlockType::NumberedItem => "ordered list numbered item 1.",
        BlockType::Quote => "blockquote citation pullquote >",
        BlockType::CalloutNote => "callout admonition alert info note gfm [!note]",
        BlockType::CalloutTip => "callout admonition alert hint tip idea gfm [!tip]",
        BlockType::CalloutImportant => "callout admonition alert important key gfm [!important]",
        BlockType::CalloutWarning => "callout admonition alert warning warn gfm [!warning]",
        BlockType::CalloutCaution => "callout admonition alert caution danger gfm [!caution]",
        BlockType::Code => "fenced source snippet monospace programming ```",
        BlockType::Latex => "math equation formula tex display $$",
        BlockType::Image => "picture figure photo media graphic img",
        BlockType::Video => "video movie clip mp4 webm player media film",
        BlockType::Transclusion => "transclude transclusion include embed document link markdown subdoc ![[",
        BlockType::Table => "grid columns rows spreadsheet matrix markdown",
        BlockType::Divider => "horizontal rule hr separator line break ---",
        BlockType::DocumentMetadata => {
            "frontmatter yaml metadata title subtitle author affiliation email orcid website date abstract keywords header"
        }
        BlockType::BibliographyEntry => "reference works cited bibliography",
        BlockType::SceneHeading => "scene heading slugline int ext screenplay script",
        BlockType::Action => "action description stage direction screenplay script",
        BlockType::Character => "character speaker cue screenplay script",
        BlockType::Parenthetical => "parenthetical wryly delivery screenplay script",
        BlockType::Dialogue => "dialogue speech lines screenplay script",
        BlockType::Transition => "transition cut fade dissolve screenplay script",
        BlockType::Shot => "shot camera angle screenplay script",
    }
}

/// Increments count and updates timestamp for `bt` in `usage`.
pub fn record_block_type_usage(
    usage: &mut BTreeMap<String, PaletteUsageEntry>,
    bt: BlockType,
    now_secs: u64,
) {
    let entry = usage
        .entry(block_type_stable_key(bt).to_owned())
        .or_default();
    entry.count = entry.count.saturating_add(1);
    entry.last_used_secs = now_secs;
}

fn score_block_type(
    bt: BlockType,
    pattern: &Pattern,
    query_lower: &str,
    matcher: &mut Matcher,
    buf: &mut Vec<char>,
) -> Option<i64> {
    let name = bt.display_name();
    let badge = bt.short_badge();
    let keywords = block_type_keywords(bt);

    let name_score = pattern
        .score(Utf32Str::new(name, buf), matcher)
        .map(|s| i64::from(s) * 2);
    let badge_score = pattern
        .score(Utf32Str::new(badge, buf), matcher)
        .map(i64::from);
    let kw_score = pattern
        .score(Utf32Str::new(keywords, buf), matcher)
        .map(i64::from);

    let best = [name_score, badge_score, kw_score]
        .into_iter()
        .flatten()
        .max()?;

    let name_lower = name.to_ascii_lowercase();
    let badge_lower = badge.to_ascii_lowercase();
    let exact_bonus = if name_lower == query_lower || badge_lower == query_lower {
        500
    } else if name_lower.starts_with(query_lower) || badge_lower.starts_with(query_lower) {
        220
    } else {
        0
    };
    Some(best + exact_bonus)
}

/// Ranks `candidates` for a block creation or conversion popup.
///
/// When `query` is empty or whitespace-only, returns `candidates` in their original grid order.
/// Otherwise returns fuzzy matches ranked by `nucleo-matcher` score plus shared frecency bonus.
pub fn rank_block_types(
    candidates: &[BlockType],
    query: &str,
    usage: &BTreeMap<String, PaletteUsageEntry>,
    now_secs: u64,
) -> Vec<BlockType> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return candidates.to_vec();
    }

    let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
    let query_lower = trimmed.to_ascii_lowercase();
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();

    let mut scored: Vec<(BlockType, i64, usize)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(idx, &bt)| {
            let fuzzy = score_block_type(bt, &pattern, &query_lower, &mut matcher, &mut buf)?;
            let bonus = frecency_bonus(usage, block_type_stable_key(bt), now_secs);
            Some((bt, fuzzy + bonus, idx))
        })
        .collect();

    scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    scored.truncate(BLOCK_PICKER_MAX_RESULTS);
    scored.into_iter().map(|(bt, _, _)| bt).collect()
}
