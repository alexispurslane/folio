//! Pure-Rust Linux system font discovery and fallback registration without `libfontconfig`.
//!
//! Reads Fontconfig XML (`FONTCONFIG_FILE`, user config, `/etc/fonts/fonts.conf`, and
//! `<include>` directories) with `fontconfig-parser`, registers discovered font files lazily
//! through `fontique::Collection::load_fonts_from_paths`, and populates `GenericFamily` and
//! per-script `FallbackKey` lists from Fontconfig aliases and OpenType `cmap`/color tables.

use fontique::{Collection, FallbackKey, FamilyId, GenericFamily, Script, SourceCache};
use skrifa::raw::types::Tag;
use skrifa::{FontRef, MetadataProvider};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SCRIPT_FALLBACKS: usize = 8;
const MAX_COMMON_TEXT_FALLBACKS: usize = 8;
const MAX_EMOJI_FALLBACKS: usize = 4;

const EMOJI_PROBE_CHARS: &[char] = &['\u{1F525}', '\u{1F600}'];
const COMMON_SYMBOL_PROBE_CHARS: &[char] = &['→', '✓', '★', '∞', '€', '—'];

/// Representative probe characters for living Unicode scripts used to wire Parley script
/// fallbacks in pure Rust without calling `libfontconfig`.
const SCRIPT_PROBES: &[(Script, &[char])] = &[
    (Script::from_bytes(*b"Latn"), &['A', 'a']),
    (Script::from_bytes(*b"Grek"), &['Ω', 'Ψ', 'α']),
    (Script::from_bytes(*b"Cyrl"), &['Д', 'Ж', 'я']),
    (Script::from_bytes(*b"Armn"), &['Ա']),
    (Script::from_bytes(*b"Geor"), &['ა']),
    (Script::from_bytes(*b"Hebr"), &['א', 'ש']),
    (Script::from_bytes(*b"Arab"), &['ع', 'م']),
    (Script::from_bytes(*b"Syrc"), &['ܐ']),
    (Script::from_bytes(*b"Thaa"), &['ހ']),
    (Script::from_bytes(*b"Deva"), &['अ', 'क']),
    (Script::from_bytes(*b"Beng"), &['অ']),
    (Script::from_bytes(*b"Guru"), &['ਅ']),
    (Script::from_bytes(*b"Gujr"), &['અ']),
    (Script::from_bytes(*b"Orya"), &['ଅ']),
    (Script::from_bytes(*b"Taml"), &['அ']),
    (Script::from_bytes(*b"Telu"), &['అ']),
    (Script::from_bytes(*b"Knda"), &['ಅ']),
    (Script::from_bytes(*b"Mlym"), &['അ']),
    (Script::from_bytes(*b"Sinh"), &['අ']),
    (Script::from_bytes(*b"Thai"), &['ก', 'ข']),
    (Script::from_bytes(*b"Laoo"), &['ກ']),
    (Script::from_bytes(*b"Tibt"), &['ཀ']),
    (Script::from_bytes(*b"Mymr"), &['က']),
    (Script::from_bytes(*b"Khmr"), &['ក']),
    (Script::from_bytes(*b"Ethi"), &['ሀ']),
    (Script::from_bytes(*b"Cher"), &['Ꭰ']),
    (Script::from_bytes(*b"Cans"), &['ᐁ']),
    (Script::from_bytes(*b"Hani"), &['今', '中']),
    (Script::from_bytes(*b"Hira"), &['あ']),
    (Script::from_bytes(*b"Kana"), &['ア']),
    (Script::from_bytes(*b"Hang"), &['가', '한']),
    (Script::from_bytes(*b"Bopo"), &['ㄅ']),
    (Script::from_bytes(*b"Brai"), &['⠁']),
];

/// Environment and search-path inputs for Linux fontconfig XML and fallback directory discovery.
///
/// Passing this struct explicitly lets callers and tests isolate discovery from host environment
/// variables and system directories.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FontDiscoveryEnv {
    /// Explicit `FONTCONFIG_FILE` override. When `Some`, only this config file is consulted.
    pub fontconfig_file: Option<PathBuf>,
    /// User XDG config root (`XDG_CONFIG_HOME` or `$HOME/.config`).
    pub xdg_config_home: Option<PathBuf>,
    /// User XDG data root (`XDG_DATA_HOME` or `$HOME/.local/share`).
    pub xdg_data_home: Option<PathBuf>,
    /// System XDG data roots (`XDG_DATA_DIRS`).
    pub xdg_data_dirs: Vec<PathBuf>,
    /// User home directory (`HOME`).
    pub home: Option<PathBuf>,
    /// Current login name (`USER`) for NixOS per-user profile font paths.
    pub user: Option<String>,
    /// System Fontconfig XML files checked when `fontconfig_file` is `None`.
    pub system_config_paths: Vec<PathBuf>,
    /// Standard fallback font directories scanned only when `fontconfig_file` is `None` and no
    /// `<dir>` entries were parsed from Fontconfig XML.
    pub fallback_font_dirs: Vec<PathBuf>,
}

impl FontDiscoveryEnv {
    /// Captures font discovery inputs from the current Linux process environment and standard
    /// `/etc/fonts` and XDG/NixOS font directories.
    pub fn from_process() -> Self {
        Self::from_lookup(|key| std::env::var_os(key))
    }

    /// Builds font discovery inputs from a caller-provided environment variable lookup function,
    /// filtering out empty values and applying XDG/NixOS defaults.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> Self {
        let env_path = |key: &str| lookup(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let fontconfig_file = env_path("FONTCONFIG_FILE");
        let home = env_path("HOME");
        let user = lookup("USER")
            .and_then(|v| v.into_string().ok())
            .filter(|v| !v.is_empty());
        let xdg_config_home =
            env_path("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config")));
        let xdg_data_home =
            env_path("XDG_DATA_HOME").or_else(|| home.as_ref().map(|h| h.join(".local/share")));
        let xdg_data_dirs = lookup("XDG_DATA_DIRS")
            .map(|raw| {
                std::env::split_paths(&raw)
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|dirs| !dirs.is_empty())
            .unwrap_or_else(|| {
                vec![
                    PathBuf::from("/usr/local/share"),
                    PathBuf::from("/usr/share"),
                ]
            });

        let mut fallback_font_dirs = vec![PathBuf::from("/run/current-system/sw/share/X11/fonts")];
        if let Some(ref login) = user {
            fallback_font_dirs.push(PathBuf::from(format!(
                "/etc/profiles/per-user/{login}/share/fonts"
            )));
        }
        fallback_font_dirs.push(PathBuf::from("/usr/share/fonts"));
        fallback_font_dirs.push(PathBuf::from("/usr/local/share/fonts"));

        Self {
            fontconfig_file,
            xdg_config_home,
            xdg_data_home,
            xdg_data_dirs,
            home,
            user,
            system_config_paths: vec![
                PathBuf::from("/etc/fonts/local.conf"),
                PathBuf::from("/etc/fonts/fonts.conf"),
            ],
            fallback_font_dirs,
        }
    }
}

/// Parsed Linux Fontconfig directory list and normalized generic-family alias preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedLinuxFontConfig {
    /// Deduplicated existing font directories in discovery order.
    pub font_dirs: Vec<PathBuf>,
    /// Ordered, deduplicated family names for each CSS generic family (`prefer`, `accept`,
    /// `default`).
    pub generic_aliases: HashMap<GenericFamily, Vec<String>>,
}

/// Font family capability descriptor used to order Linux fallback candidates deterministically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackCandidate {
    /// Identifier of the registered family inside `fontique::Collection`.
    pub family_id: FamilyId,
    /// Primary display name of the family.
    pub family_name: String,
    /// Earliest priority index in Fontconfig alias lists (`None` when not named in aliases).
    pub alias_rank: Option<usize>,
    /// Whether the representative face contains a color emoji table (`CBDT`, `sbix`, `COLR`, `SVG`).
    pub has_color_emoji_table: bool,
    /// Whether the representative face contains scalable vector outlines (`glyf`, `CFF`, `CFF2`).
    pub has_outline_table: bool,
}

/// Parses Linux Fontconfig XML according to `env`, resolving `<include>`, `<dir>`, `<reset-dirs>`,
/// and `<alias>` rules into deduplicated directories and ordered generic-family preferences.
pub fn parse_linux_font_config(env: &FontDiscoveryEnv) -> ParsedLinuxFontConfig {
    let mut fc = fontconfig_parser::FontConfig::default();

    if let Some(ref explicit) = env.fontconfig_file {
        let _ = fc.merge_config(explicit);
    } else {
        let user_loaded = env
            .xdg_config_home
            .as_ref()
            .is_some_and(|dir| fc.merge_config(&dir.join("fontconfig/fonts.conf")).is_ok());
        for sys_path in &env.system_config_paths {
            let is_local_conf = sys_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "local.conf");
            if user_loaded && is_local_conf {
                continue;
            }
            let _ = fc.merge_config(sys_path);
        }
    }

    let mut font_dirs = Vec::new();
    let mut seen_dirs = HashSet::new();
    for dir in fc.dirs {
        let expanded = expand_tilde_with_home(&dir.path, env.home.as_deref());
        push_canonical_dir(&expanded, &mut seen_dirs, &mut font_dirs);
    }

    if env.fontconfig_file.is_none() && font_dirs.is_empty() {
        collect_fallback_font_dirs(env, &mut seen_dirs, &mut font_dirs);
    }

    let generic_aliases = extract_generic_aliases(&fc.aliases);

    ParsedLinuxFontConfig {
        font_dirs,
        generic_aliases,
    }
}

/// Orders emoji fallback candidates so color emoji fonts precede monochrome emoji fonts,
/// breaking ties by Fontconfig `emoji` alias priority and deterministic family name.
pub fn rank_emoji_families(candidates: &[FallbackCandidate]) -> Vec<FamilyId> {
    rank_candidates_by_tier(candidates, |c| !c.has_color_emoji_table)
}

/// Orders script fallback candidates so non-last-resort outline fonts precede bitmap or catch-all
/// fallback fonts (such as Unifont), breaking ties by Fontconfig alias priority and name.
pub fn rank_script_fallbacks(candidates: &[FallbackCandidate]) -> Vec<FamilyId> {
    rank_candidates_by_tier(candidates, is_last_resort_candidate)
}

fn rank_candidates_by_tier(
    candidates: &[FallbackCandidate],
    is_lower_tier: impl Fn(&FallbackCandidate) -> bool,
) -> Vec<FamilyId> {
    let mut ordered: Vec<&FallbackCandidate> = candidates.iter().collect();
    ordered.sort_by(|a, b| {
        is_lower_tier(a)
            .cmp(&is_lower_tier(b))
            .then_with(|| {
                a.alias_rank
                    .unwrap_or(usize::MAX)
                    .cmp(&b.alias_rank.unwrap_or(usize::MAX))
            })
            .then_with(|| {
                a.family_name
                    .to_ascii_lowercase()
                    .cmp(&b.family_name.to_ascii_lowercase())
            })
            .then_with(|| a.family_name.cmp(&b.family_name))
            .then_with(|| a.family_id.cmp(&b.family_id))
    });
    dedup_family_ids(ordered.into_iter().map(|c| c.family_id))
}

/// Discovers Linux system fonts from `env`, skips any font file whose canonical path is listed
/// in `excluded_canonical_files`, registers remaining files lazily into `collection`, and
/// populates `collection`'s generic families and per-script fallback chains.
pub fn load_linux_system_fonts(
    collection: &mut Collection,
    env: &FontDiscoveryEnv,
    excluded_canonical_files: &HashSet<PathBuf>,
) {
    let parsed = parse_linux_font_config(env);
    let system_files = collect_unique_system_font_files(&parsed.font_dirs, excluded_canonical_files);
    if !system_files.is_empty() {
        collection.load_fonts_from_paths(&system_files);
    }

    let coverage = probe_collection_capabilities(collection, &parsed.generic_aliases);
    register_generic_families(collection, &parsed.generic_aliases, &coverage);
    register_script_fallbacks(collection, &coverage);
}

#[derive(Default)]
struct CollectionCoverage {
    emoji_candidates: Vec<FallbackCandidate>,
    common_text_candidates: Vec<FallbackCandidate>,
    outline_candidates: Vec<FallbackCandidate>,
    script_candidates: HashMap<Script, Vec<FallbackCandidate>>,
}

fn probe_collection_capabilities(
    collection: &mut Collection,
    generic_aliases: &HashMap<GenericFamily, Vec<String>>,
) -> CollectionCoverage {
    let emoji_ranks = build_alias_rank_map(generic_aliases, &[GenericFamily::Emoji]);
    let text_ranks = build_alias_rank_map(
        generic_aliases,
        &[
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::SystemUi,
            GenericFamily::Monospace,
        ],
    );

    let family_ids: Vec<FamilyId> = collection.family_ids().collect();
    let mut probe_cache = SourceCache::default();
    let mut coverage = CollectionCoverage::default();

    for family_id in family_ids {
        let Some(family) = collection.family(family_id) else {
            continue;
        };
        let Some(face) = family
            .fonts()
            .get(family.default_font_index())
            .or_else(|| family.fonts().first())
        else {
            continue;
        };
        let Some(blob) = probe_cache.get(face.source()) else {
            continue;
        };
        let Ok(font_ref) = FontRef::from_index(blob.data(), face.index()) else {
            continue;
        };

        let family_name = family.name().to_owned();
        let lower_name = family_name.to_ascii_lowercase();
        let has_color_emoji_table = has_color_table(&font_ref);
        let has_outline_table = has_outline_tables(&font_ref);
        let charmap = font_ref.charmap();

        let text_candidate = FallbackCandidate {
            family_id,
            family_name: family_name.clone(),
            alias_rank: text_ranks.get(&lower_name).copied(),
            has_color_emoji_table,
            has_outline_table,
        };

        if has_outline_table {
            coverage.outline_candidates.push(text_candidate.clone());
        }

        if EMOJI_PROBE_CHARS
            .iter()
            .any(|&ch| charmap.map(ch).is_some())
        {
            coverage.emoji_candidates.push(FallbackCandidate {
                family_id,
                family_name,
                alias_rank: emoji_ranks.get(&lower_name).copied(),
                has_color_emoji_table,
                has_outline_table,
            });
        }

        if COMMON_SYMBOL_PROBE_CHARS
            .iter()
            .any(|&ch| charmap.map(ch).is_some())
        {
            coverage.common_text_candidates.push(text_candidate.clone());
        }

        for &(script, probes) in SCRIPT_PROBES {
            if probes.iter().any(|&ch| charmap.map(ch).is_some()) {
                coverage
                    .script_candidates
                    .entry(script)
                    .or_default()
                    .push(text_candidate.clone());
            }
        }
    }

    coverage
}

fn register_generic_families(
    collection: &mut Collection,
    generic_aliases: &HashMap<GenericFamily, Vec<String>>,
    coverage: &CollectionCoverage,
) {
    let emoji_ranked = rank_emoji_families(&coverage.emoji_candidates);
    if !emoji_ranked.is_empty() {
        collection.append_generic_families(GenericFamily::Emoji, emoji_ranked.into_iter());
    }

    let text_generics = [
        GenericFamily::Serif,
        GenericFamily::SansSerif,
        GenericFamily::Monospace,
        GenericFamily::Cursive,
        GenericFamily::Fantasy,
        GenericFamily::SystemUi,
        GenericFamily::Math,
    ];
    for generic in text_generics {
        if let Some(names) = generic_aliases.get(&generic) {
            let resolved = resolve_family_names(collection, names);
            if !resolved.is_empty() {
                collection.append_generic_families(generic, resolved.into_iter());
            }
        }
    }

    // Ensure Parley's last-resort `any_font` query has at least one generic family even on
    // environments without Fontconfig alias files.
    let fallback_outline = rank_script_fallbacks(&coverage.outline_candidates);
    if let Some(&first_outline) = fallback_outline.first() {
        for generic in [
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::Monospace,
        ] {
            if collection.generic_families(generic).next().is_none() {
                collection.append_generic_families(generic, std::iter::once(first_outline));
            }
        }
    }
}

fn register_script_fallbacks(collection: &mut Collection, coverage: &CollectionCoverage) {
    for &(script, _) in SCRIPT_PROBES {
        let Some(candidates) = coverage.script_candidates.get(&script) else {
            continue;
        };
        let ranked = rank_script_fallbacks(candidates);
        if !ranked.is_empty() {
            collection.append_fallbacks(
                FallbackKey::new(script, None),
                ranked.into_iter().take(MAX_SCRIPT_FALLBACKS),
            );
        }
    }

    let mut common_fallbacks = Vec::new();
    let mut seen = HashSet::new();
    for id in rank_script_fallbacks(&coverage.common_text_candidates)
        .into_iter()
        .take(MAX_COMMON_TEXT_FALLBACKS)
    {
        if seen.insert(id) {
            common_fallbacks.push(id);
        }
    }
    for id in rank_emoji_families(&coverage.emoji_candidates)
        .into_iter()
        .take(MAX_EMOJI_FALLBACKS)
    {
        if seen.insert(id) {
            common_fallbacks.push(id);
        }
    }
    if !common_fallbacks.is_empty() {
        collection.append_fallbacks(
            FallbackKey::new(Script::COMMON, None),
            common_fallbacks.into_iter(),
        );
    }
}

fn expand_tilde_with_home(path: &Path, home: Option<&Path>) -> PathBuf {
    if let Ok(stripped) = path.strip_prefix("~")
        && let Some(home_dir) = home
    {
        return home_dir.join(stripped);
    }
    path.to_path_buf()
}

fn push_canonical_dir(dir: &Path, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    let Ok(canon) = fs::canonicalize(dir) else {
        return;
    };
    if canon.is_dir() && seen.insert(canon.clone()) {
        out.push(canon);
    }
}

fn collect_fallback_font_dirs(
    env: &FontDiscoveryEnv,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    if let Some(ref data_home) = env.xdg_data_home {
        push_canonical_dir(&data_home.join("fonts"), seen, out);
    }
    if let Some(ref home) = env.home {
        push_canonical_dir(&home.join(".local/share/fonts"), seen, out);
        push_canonical_dir(&home.join(".fonts"), seen, out);
    }
    for data_dir in &env.xdg_data_dirs {
        push_canonical_dir(&data_dir.join("fonts"), seen, out);
    }
    for fallback in &env.fallback_font_dirs {
        push_canonical_dir(fallback, seen, out);
    }
}

fn parse_generic_family_name(alias: &str) -> Option<GenericFamily> {
    match alias.trim().to_ascii_lowercase().as_str() {
        "serif" => Some(GenericFamily::Serif),
        "sans-serif" | "sans serif" | "sans" => Some(GenericFamily::SansSerif),
        "monospace" | "mono" => Some(GenericFamily::Monospace),
        "cursive" => Some(GenericFamily::Cursive),
        "fantasy" => Some(GenericFamily::Fantasy),
        "system-ui" | "system ui" => Some(GenericFamily::SystemUi),
        "emoji" => Some(GenericFamily::Emoji),
        "math" => Some(GenericFamily::Math),
        _ => None,
    }
}

fn extract_generic_aliases(
    aliases: &[fontconfig_parser::Alias],
) -> HashMap<GenericFamily, Vec<String>> {
    let mut out: HashMap<GenericFamily, Vec<String>> = HashMap::new();
    for entry in aliases {
        let Some(generic) = parse_generic_family_name(&entry.alias) else {
            continue;
        };
        let list = out.entry(generic).or_default();
        for name in entry
            .prefer
            .iter()
            .chain(entry.accept.iter())
            .chain(entry.default.iter())
        {
            if !name.is_empty() && !list.iter().any(|existing| existing.eq_ignore_ascii_case(name))
            {
                list.push(name.clone());
            }
        }
    }
    out.retain(|_, list| !list.is_empty());
    out
}

fn collect_unique_system_font_files(
    dirs: &[PathBuf],
    excluded_canonical_files: &HashSet<PathBuf>,
) -> Vec<PathBuf> {
    let mut visited_dirs = HashSet::new();
    let mut seen_files = excluded_canonical_files.clone();
    let mut out = Vec::new();
    for dir in dirs {
        walk_font_dir(dir, &mut visited_dirs, &mut seen_files, &mut out);
    }
    out.sort();
    out
}

fn walk_font_dir(
    dir: &Path,
    visited_dirs: &mut HashSet<PathBuf>,
    seen_files: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) {
    let Ok(canon_dir) = fs::canonicalize(dir) else {
        return;
    };
    if !visited_dirs.insert(canon_dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            walk_font_dir(&path, visited_dirs, seen_files, out);
        } else if meta.is_file() && is_supported_font_extension(&path) {
            let Ok(canon_file) = fs::canonicalize(&path) else {
                continue;
            };
            if seen_files.insert(canon_file.clone()) {
                out.push(canon_file);
            }
        }
    }
}

fn is_supported_font_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc"))
}

fn has_color_table(font: &FontRef<'_>) -> bool {
    const COLOR_TAGS: [Tag; 4] = [
        Tag::new(b"CBDT"),
        Tag::new(b"sbix"),
        Tag::new(b"COLR"),
        Tag::new(b"SVG "),
    ];
    COLOR_TAGS.iter().any(|&tag| font.table_data(tag).is_some())
}

fn has_outline_tables(font: &FontRef<'_>) -> bool {
    const OUTLINE_TAGS: [Tag; 3] = [Tag::new(b"glyf"), Tag::new(b"CFF "), Tag::new(b"CFF2")];
    OUTLINE_TAGS
        .iter()
        .any(|&tag| font.table_data(tag).is_some())
}

fn is_last_resort_candidate(candidate: &FallbackCandidate) -> bool {
    if !candidate.has_outline_table {
        return true;
    }
    let lower = candidate.family_name.to_ascii_lowercase();
    lower.contains("unifont") || lower.contains("lastresort") || lower.contains("last resort")
}

fn build_alias_rank_map(
    generic_aliases: &HashMap<GenericFamily, Vec<String>>,
    generics: &[GenericFamily],
) -> HashMap<String, usize> {
    let mut ranks = HashMap::new();
    let mut next_rank = 0usize;
    for generic in generics {
        let Some(names) = generic_aliases.get(generic) else {
            continue;
        };
        for name in names {
            ranks
                .entry(name.to_ascii_lowercase())
                .or_insert_with(|| {
                    let r = next_rank;
                    next_rank += 1;
                    r
                });
        }
    }
    ranks
}

fn resolve_family_names(collection: &mut Collection, names: &[String]) -> Vec<FamilyId> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for name in names {
        if let Some(id) = collection.family_id(name)
            && seen.insert(id)
        {
            out.push(id);
        }
    }
    out
}

fn dedup_family_ids(ids: impl Iterator<Item = FamilyId>) -> Vec<FamilyId> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}
