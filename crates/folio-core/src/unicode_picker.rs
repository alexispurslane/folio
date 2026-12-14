//! Curated offline Unicode and Emoji fuzzy catalog, hex codepoint parser, and 2D grid stepper.

use crate::unicode_catalog::UNICODE_CATALOG;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Number of character tiles per row in the scrollable Unicode and Emoji grid.
pub const UNICODE_PICKER_GRID_COLS: usize = 8;
/// Default maximum number of ranked results displayed in the picker grid.
pub const UNICODE_PICKER_MAX_RESULTS: usize = 160;

/// High-level filter category inside the Unicode and Emoji picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnicodeCategory {
    Emoji,
    Typography,
    Arrows,
    Math,
    Greek,
    Currency,
    Symbols,
}

impl UnicodeCategory {
    pub const ALL: [Self; 7] = [
        Self::Emoji,
        Self::Typography,
        Self::Arrows,
        Self::Math,
        Self::Greek,
        Self::Currency,
        Self::Symbols,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Emoji => "Emoji",
            Self::Typography => "Punct",
            Self::Arrows => "Arrows",
            Self::Math => "Math",
            Self::Greek => "Greek",
            Self::Currency => "Money",
            Self::Symbols => "Symbols",
        }
    }
}

/// One static Unicode or Emoji catalog item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnicodeEntry {
    pub glyph: &'static str,
    pub name: &'static str,
    pub keywords: &'static str,
    pub category: UnicodeCategory,
}

/// One ranked search result displayed in the picker grid (either curated or synthesized from hex).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnicodeMatch {
    pub glyph: String,
    pub name: String,
    pub codepoint_label: String,
    pub category: UnicodeCategory,
    pub score: u32,
}

/// Formats the primary scalar codepoint of `glyph` as `U+XXXX`.
pub fn format_codepoint_label(glyph: &str) -> String {
    match glyph.chars().next() {
        Some(ch) => format!("U+{:04X}", ch as u32),
        None => String::new(),
    }
}

fn strip_explicit_hex_prefix(trimmed: &str) -> Option<&str> {
    trimmed
        .strip_prefix("U+")
        .or_else(|| trimmed.strip_prefix("u+"))
        .or_else(|| trimmed.strip_prefix("0x"))
        .or_else(|| trimmed.strip_prefix("0X"))
}

/// Parses an explicit Unicode hex scalar query (`U+2014`, `u+1f525`, `0x2014`, or 4..=6 bare hex
/// characters containing at least one ASCII digit `0..=9` so all-letter words like `face` or `cafe`
/// never hijack search results).
///
/// Rejects control characters and invalid surrogate codepoints.
pub fn parse_hex_codepoint(query: &str) -> Option<char> {
    let trimmed = query.trim();
    let hex = if let Some(rest) = strip_explicit_hex_prefix(trimmed) {
        rest
    } else if (4..=6).contains(&trimmed.len())
        && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        && trimmed.bytes().any(|b| b.is_ascii_digit())
    {
        trimmed
    } else {
        return None;
    };
    if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let cp = u32::from_str_radix(hex, 16).ok()?;
    let ch = char::from_u32(cp)?;
    (!ch.is_control()).then_some(ch)
}

/// Ranks catalog entries (plus any exact hex scalar match) against `query` and `category`.
pub fn rank_unicode_entries(
    query: &str,
    category: Option<UnicodeCategory>,
    limit: usize,
) -> Vec<UnicodeMatch> {
    if limit == 0 {
        return Vec::new();
    }
    let trimmed = query.trim();
    let mut out = Vec::new();

    if let Some(ch) = parse_hex_codepoint(trimmed) {
        let glyph = ch.to_string();
        let known = UNICODE_CATALOG.iter().find(|e| e.glyph == glyph);
        let entry_cat = known.map_or(UnicodeCategory::Symbols, |e| e.category);
        let explicit_prefix = strip_explicit_hex_prefix(trimmed).is_some();
        if explicit_prefix || category.is_none_or(|c| entry_cat == c) {
            out.push(UnicodeMatch {
                glyph,
                name: known.map_or_else(
                    || format!("Unicode U+{:04X}", ch as u32),
                    |e| e.name.to_owned(),
                ),
                codepoint_label: format!("U+{:04X}", ch as u32),
                category: entry_cat,
                score: u32::MAX,
            });
        }
    }

    if trimmed.is_empty() {
        for entry in UNICODE_CATALOG
            .iter()
            .filter(|e| category.is_none_or(|c| e.category == c))
        {
            if out.len() >= limit {
                break;
            }
            out.push(UnicodeMatch {
                glyph: entry.glyph.to_owned(),
                name: entry.name.to_owned(),
                codepoint_label: format_codepoint_label(entry.glyph),
                category: entry.category,
                score: 0,
            });
        }
        return out;
    }

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let mut ranked: Vec<(u32, usize, &UnicodeEntry)> = Vec::new();

    for (idx, entry) in UNICODE_CATALOG.iter().enumerate() {
        if let Some(cat) = category
            && entry.category != cat
        {
            continue;
        }
        if out.first().is_some_and(|first| first.glyph == entry.glyph) {
            continue;
        }
        let cp_label = format_codepoint_label(entry.glyph);
        let haystack = format!("{} {} {} {}", entry.glyph, entry.name, entry.keywords, cp_label);
        let hay = Utf32Str::new(&haystack, &mut buf);
        if let Some(score) = pattern.score(hay, &mut matcher) {
            let exact_boost = if entry.name.eq_ignore_ascii_case(trimmed)
                || entry.glyph == trimmed
            {
                100_000
            } else {
                0
            };
            ranked.push((score.saturating_add(exact_boost), idx, entry));
        }
    }

    ranked.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (score, _, entry) in ranked {
        if out.len() >= limit {
            break;
        }
        out.push(UnicodeMatch {
            glyph: entry.glyph.to_owned(),
            name: entry.name.to_owned(),
            codepoint_label: format_codepoint_label(entry.glyph),
            category: entry.category,
            score,
        });
    }
    out
}

/// Moves the selected index across a `cols`-wide grid clamped within `0..count`.
pub fn step_unicode_grid(
    selected: usize,
    count: usize,
    cols: usize,
    dx: isize,
    dy: isize,
) -> usize {
    if count == 0 {
        return 0;
    }
    let cols = cols.max(1) as isize;
    let cur = selected.min(count - 1) as isize;
    let delta = dx + dy * cols;
    (cur + delta).clamp(0, (count - 1) as isize) as usize
}
