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
        BlockType::Todo => "todo",
        BlockType::Code => "code",
        BlockType::Latex => "latex",
        BlockType::Image => "image",
        BlockType::Video => "video",
        BlockType::Table => "table",
        BlockType::Divider => "divider",
        BlockType::BibliographyEntry => "bibliography_entry",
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
        BlockType::Todo => "todo placeholder cone warning missing section draft",
        BlockType::Code => "fenced source snippet monospace programming ```",
        BlockType::Latex => "math equation formula tex display $$",
        BlockType::Image => "picture figure photo media graphic img",
        BlockType::Video => "video movie clip mp4 webm player media film",
        BlockType::Table => "grid columns rows spreadsheet matrix markdown",
        BlockType::Divider => "horizontal rule hr separator line break ---",
        BlockType::BibliographyEntry => "reference works cited bibliography",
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
