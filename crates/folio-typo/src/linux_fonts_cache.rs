//! Single-pass streaming Linux system font scanner and validated on-disk fallback cache.
//!
//! Avoids holding hundreds of megabytes of system font mmaps open simultaneously or rescanning
//! large font packs (such as full Iosevka or Noto CJK distributions) on every application launch.

use super::{
    COMMON_SYMBOL_PROBE_CHARS, CollectionCoverage, EMOJI_PROBE_CHARS, FallbackCandidate,
    FontDiscoveryEnv, MAX_COMMON_TEXT_FALLBACKS, MAX_EMOJI_FALLBACKS, MAX_SCRIPT_FALLBACKS,
    ParsedLinuxFontConfig, SCRIPT_PROBES, build_alias_rank_map, collect_unique_system_font_files,
    has_color_table, has_outline_tables, parse_linux_font_config, rank_emoji_families,
    rank_script_fallbacks, resolve_family_names,
};
use fontique::{Collection, FallbackKey, FamilyId, GenericFamily, Script, SourceCache};
use serde::{Deserialize, Serialize};
use skrifa::raw::{FileRef, types::Tag};
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider as _};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

const CACHE_SCHEMA_VERSION: u32 = 2;

static CACHE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Whether Linux system font discovery hit the validated on-disk cache or ran a fresh scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxFallbackCacheOutcome {
    CacheHit,
    CacheMissScanned,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PathStamp {
    path: PathBuf,
    mtime_secs: u64,
    mtime_nanos: u32,
    len: u64,
}

#[derive(Debug, Clone)]
struct CacheFingerprint {
    stamps: Vec<PathStamp>,
    excluded_files: Vec<PathBuf>,
    generic_aliases: Vec<(u8, Vec<String>)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LinuxFallbackPlan {
    version: u32,
    stamps: Vec<PathStamp>,
    excluded_files: Vec<PathBuf>,
    generic_aliases: Vec<(u8, Vec<String>)>,
    winning_stamps: Vec<PathStamp>,
    generic_families: Vec<(u8, Vec<String>)>,
    script_fallbacks: Vec<([u8; 4], Vec<String>)>,
}

#[derive(Debug, Clone)]
struct StyleSlot {
    path: PathBuf,
    score: u32,
}

const FLAG_COLOR_EMOJI: u8 = 1 << 0;
const FLAG_OUTLINE: u8 = 1 << 1;
const FLAG_COVERS_EMOJI: u8 = 1 << 2;
const FLAG_COVERS_COMMON: u8 = 1 << 3;

#[derive(Debug, Clone)]
struct ScannedFamily {
    display_name: String,
    slots: [Option<StyleSlot>; 4],
    best_probe_score: u32,
    flags: u8,
    scripts: Vec<Script>,
}

/// Returns the default user cache file path (`$XDG_CACHE_HOME/folio/linux-font-fallbacks-v1.json`).
#[must_use]
pub fn default_linux_font_cache_path() -> Option<PathBuf> {
    dirs::cache_dir().map(|d| d.join("folio").join("linux-font-fallbacks-v1.json"))
}

/// Attempts to apply a validated on-disk fallback plan without scanning system font directories.
/// Returns `true` on a valid cache hit and `false` when a full scan is required.
pub(crate) fn try_apply_cached_linux_system_fonts(
    collection: &mut Collection,
    env: &FontDiscoveryEnv,
    excluded_canonical_files: &HashSet<PathBuf>,
    cache_path: Option<&Path>,
) -> bool {
    let Some(cache_file) = cache_path else {
        return false;
    };
    let parsed = parse_linux_font_config(env);
    let expected = build_cache_fingerprint(env, &parsed, excluded_canonical_files);
    let Some(plan) = try_read_valid_cache(cache_file, &expected) else {
        return false;
    };
    apply_linux_fallback_plan(collection, &plan);
    true
}

/// Loads Linux system fallback fonts, using `cache_path` when valid and otherwise running a
/// single-pass streaming scan and persisting the compact fallback plan atomically.
pub fn load_linux_system_fonts_with_cache(
    collection: &mut Collection,
    env: &FontDiscoveryEnv,
    excluded_canonical_files: &HashSet<PathBuf>,
    cache_path: Option<&Path>,
) -> LinuxFallbackCacheOutcome {
    let parsed = parse_linux_font_config(env);
    let expected = build_cache_fingerprint(env, &parsed, excluded_canonical_files);

    if let Some(cache_file) = cache_path
        && let Some(plan) = try_read_valid_cache(cache_file, &expected)
    {
        apply_linux_fallback_plan(collection, &plan);
        return LinuxFallbackCacheOutcome::CacheHit;
    }

    let plan = scan_linux_fallback_plan(collection, &parsed, excluded_canonical_files, expected);
    apply_linux_fallback_plan(collection, &plan);
    if let Some(cache_file) = cache_path {
        write_cache_atomic(cache_file, &plan);
    }
    LinuxFallbackCacheOutcome::CacheMissScanned
}

fn for_each_collection_default_face(
    collection: &mut Collection,
    mut visit: impl FnMut(FamilyId, &FontRef<'_>) -> bool,
) {
    let family_ids: Vec<FamilyId> = collection.family_ids().collect();
    let mut cache = SourceCache::default();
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
        if let Some(blob) = cache.get(face.source())
            && let Ok(font_ref) = FontRef::from_index(blob.data(), face.index())
            && !visit(family_id, &font_ref)
        {
            break;
        }
    }
}

/// Populates generic fallback families from already-registered bundled outline fonts so layouts
/// have valid generic families immediately while a cold background system-font scan finishes.
pub(crate) fn seed_bundled_generic_fallbacks(collection: &mut Collection) {
    let mut outline_id = None;
    for_each_collection_default_face(collection, |family_id, font_ref| {
        if has_outline_tables(font_ref) {
            outline_id = Some(family_id);
            return false;
        }
        true
    });
    if let Some(id) = outline_id {
        for generic in [
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::Monospace,
        ] {
            if collection.generic_families(generic).next().is_none() {
                collection.append_generic_families(generic, std::iter::once(id));
            }
        }
    }
}

fn sorted_paths(set: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = set.iter().cloned().collect();
    out.sort();
    out
}

fn canonical_generic_aliases(
    aliases: &HashMap<GenericFamily, Vec<String>>,
) -> Vec<(u8, Vec<String>)> {
    let mut out: Vec<(u8, Vec<String>)> = aliases
        .iter()
        .map(|(&generic, names)| (generic_to_u8(generic), names.clone()))
        .collect();
    out.sort_by_key(|(code, _)| *code);
    out
}

fn build_cache_fingerprint(
    env: &FontDiscoveryEnv,
    parsed: &ParsedLinuxFontConfig,
    excluded_canonical_files: &HashSet<PathBuf>,
) -> CacheFingerprint {
    CacheFingerprint {
        stamps: collect_validation_stamps(env, parsed),
        excluded_files: sorted_paths(excluded_canonical_files),
        generic_aliases: canonical_generic_aliases(&parsed.generic_aliases),
    }
}

fn stamp_for_path_checked(path: &Path, require_file: bool) -> Option<PathStamp> {
    let meta = fs::metadata(path).ok()?;
    if require_file && !meta.is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    Some(PathStamp {
        path: canon,
        mtime_secs: dur.as_secs(),
        mtime_nanos: dur.subsec_nanos(),
        len: if meta.is_dir() { 0 } else { meta.len() },
    })
}

fn stamp_for_path(path: &Path) -> Option<PathStamp> {
    stamp_for_path_checked(path, false)
}

fn stamp_for_file(path: &Path) -> Option<PathStamp> {
    stamp_for_path_checked(path, true)
}

fn collect_validation_stamps(
    env: &FontDiscoveryEnv,
    parsed: &ParsedLinuxFontConfig,
) -> Vec<PathStamp> {
    let mut raw_paths: Vec<PathBuf> = Vec::new();
    if let Some(ref explicit) = env.fontconfig_file {
        raw_paths.push(explicit.clone());
    } else {
        if let Some(ref cfg_home) = env.xdg_config_home {
            raw_paths.push(cfg_home.join("fontconfig/fonts.conf"));
            raw_paths.push(cfg_home.join("fontconfig/conf.d"));
        }
        raw_paths.extend(env.system_config_paths.iter().cloned());
        raw_paths.push(PathBuf::from("/etc/fonts/conf.d"));
    }
    raw_paths.extend(parsed.config_files.iter().cloned());

    let mut seen = HashSet::new();
    let mut stamps = Vec::new();
    for path in raw_paths {
        if let Some(stamp) = stamp_for_path(&path)
            && seen.insert(stamp.path.clone())
        {
            stamps.push(stamp);
        }
    }

    let mut visited_dirs = HashSet::new();
    for font_dir in &parsed.font_dirs {
        crate::fonts::walk_dir_tree(
            font_dir,
            &mut visited_dirs,
            &mut |canon_dir| {
                if let Some(stamp) = stamp_for_path(canon_dir)
                    && seen.insert(stamp.path.clone())
                {
                    stamps.push(stamp);
                }
            },
            &mut |_| {},
        );
    }

    stamps.sort_by(|a, b| a.path.cmp(&b.path));
    stamps
}

fn try_read_valid_cache(
    cache_path: &Path,
    expected: &CacheFingerprint,
) -> Option<LinuxFallbackPlan> {
    let bytes = fs::read(cache_path).ok()?;
    let plan: LinuxFallbackPlan = serde_json::from_slice(&bytes).ok()?;
    if plan.version != CACHE_SCHEMA_VERSION
        || plan.stamps != expected.stamps
        || plan.excluded_files != expected.excluded_files
        || plan.generic_aliases != expected.generic_aliases
    {
        return None;
    }
    if !plan
        .winning_stamps
        .iter()
        .all(|expected_stamp| stamp_for_file(&expected_stamp.path).as_ref() == Some(expected_stamp))
    {
        return None;
    }
    Some(plan)
}

fn create_unique_temp_file(parent: &Path) -> Option<(PathBuf, fs::File)> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = CACHE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!(".linux-font-fallbacks-{pid}-{seq}.tmp"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Some((path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

fn write_cache_atomic(cache_path: &Path, plan: &LinuxFallbackPlan) {
    let Some(parent) = cache_path.parent() else {
        return;
    };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(bytes) = serde_json::to_vec(plan) else {
        return;
    };
    let Some((tmp, mut file)) = create_unique_temp_file(parent) else {
        return;
    };
    let write_ok = file.write_all(&bytes).is_ok();
    drop(file);
    if !write_ok || fs::rename(&tmp, cache_path).is_err() {
        let _ = fs::remove_file(&tmp);
    }
}

fn generic_to_u8(generic: GenericFamily) -> u8 {
    match generic {
        GenericFamily::Serif => 0,
        GenericFamily::SansSerif => 1,
        GenericFamily::Monospace => 2,
        GenericFamily::Cursive => 3,
        GenericFamily::Fantasy => 4,
        GenericFamily::SystemUi => 5,
        GenericFamily::UiSerif => 6,
        GenericFamily::UiSansSerif => 7,
        GenericFamily::UiMonospace => 8,
        GenericFamily::UiRounded => 9,
        GenericFamily::Emoji => 10,
        GenericFamily::Math => 11,
        GenericFamily::FangSong => 12,
    }
}

fn generic_from_u8(code: u8) -> Option<GenericFamily> {
    match code {
        0 => Some(GenericFamily::Serif),
        1 => Some(GenericFamily::SansSerif),
        2 => Some(GenericFamily::Monospace),
        3 => Some(GenericFamily::Cursive),
        4 => Some(GenericFamily::Fantasy),
        5 => Some(GenericFamily::SystemUi),
        6 => Some(GenericFamily::UiSerif),
        7 => Some(GenericFamily::UiSansSerif),
        8 => Some(GenericFamily::UiMonospace),
        9 => Some(GenericFamily::UiRounded),
        10 => Some(GenericFamily::Emoji),
        11 => Some(GenericFamily::Math),
        12 => Some(GenericFamily::FangSong),
        _ => None,
    }
}

fn extract_font_family_name(font: &FontRef<'_>) -> Option<String> {
    for string_id in [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME] {
        let strings = font.localized_strings(string_id);
        if let Some(en) = strings.clone().english_or_first() {
            let name: String = en.chars().collect();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn face_slot_and_score(font: &FontRef<'_>) -> (usize, u32) {
    let attrs = font.attributes();
    let is_italic = !matches!(attrs.style, skrifa::attribute::Style::Normal);
    let weight = attrs.weight.value();
    let is_bold = weight >= 600.0;
    let slot = (usize::from(is_bold) << 1) | usize::from(is_italic);
    let target_weight = if is_bold { 700.0 } else { 400.0 };
    let weight_dist = (weight - target_weight).abs().round() as u32;
    let width_dist = (attrs.stretch.ratio() - 1.0).abs() * 1000.0;
    (slot, width_dist.round() as u32 * 4 + weight_dist)
}

fn inspect_font_face(
    font: &FontRef<'_>,
    path: Option<&Path>,
    families: &mut HashMap<String, ScannedFamily>,
) {
    // Reject `hvgl` fonts to match `fontique::scan`.
    if font.table_data(Tag::new(b"hvgl")).is_some() {
        return;
    }
    let Some(family_name) = extract_font_family_name(font) else {
        return;
    };
    let lower = family_name.to_ascii_lowercase();
    let (slot_idx, slot_score) = face_slot_and_score(font);
    let probe_score = slot_score + if slot_idx == 0 { 0 } else { 5000 };

    let entry = families.entry(lower).or_insert_with(|| ScannedFamily {
        display_name: family_name,
        slots: [None, None, None, None],
        best_probe_score: u32::MAX,
        flags: 0,
        scripts: Vec::new(),
    });

    if let Some(file_path) = path {
        let replace = entry.slots[slot_idx]
            .as_ref()
            .is_none_or(|cur| slot_score < cur.score);
        if replace {
            entry.slots[slot_idx] = Some(StyleSlot {
                path: file_path.to_path_buf(),
                score: slot_score,
            });
        }
    }

    if probe_score < entry.best_probe_score {
        entry.best_probe_score = probe_score;
        let charmap = font.charmap();
        let mut flags = 0u8;
        if has_color_table(font) {
            flags |= FLAG_COLOR_EMOJI;
        }
        if has_outline_tables(font) {
            flags |= FLAG_OUTLINE;
        }
        if EMOJI_PROBE_CHARS
            .iter()
            .any(|&ch| charmap.map(ch).is_some())
        {
            flags |= FLAG_COVERS_EMOJI;
        }
        if COMMON_SYMBOL_PROBE_CHARS
            .iter()
            .any(|&ch| charmap.map(ch).is_some())
        {
            flags |= FLAG_COVERS_COMMON;
        }
        entry.flags = flags;
        entry.scripts.clear();
        for &(script, probes) in SCRIPT_PROBES {
            if probes.iter().any(|&ch| charmap.map(ch).is_some()) {
                entry.scripts.push(script);
            }
        }
    }
}

fn probe_existing_collection_families(
    collection: &mut Collection,
    families: &mut HashMap<String, ScannedFamily>,
) {
    for_each_collection_default_face(collection, |_family_id, font_ref| {
        inspect_font_face(font_ref, None, families);
        true
    });
}

/// Cap single system font reads during discovery so pathological files cannot exhaust RAM.
const MAX_SCAN_FONT_BYTES: u64 = 64 * 1024 * 1024;

fn scan_system_files_streaming(
    system_files: &[PathBuf],
    families: &mut HashMap<String, ScannedFamily>,
) {
    let mut scratch: Vec<u8> = Vec::new();
    for path in system_files {
        let Ok(file) = fs::File::open(path) else {
            continue;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len == 0 || len > MAX_SCAN_FONT_BYTES {
            continue;
        }
        // Reuse one scratch buffer across files so discovery never holds multiple fonts resident
        // and never calls `unsafe Mmap::map` on mutable system or user font files.
        scratch.clear();
        if file
            .take(MAX_SCAN_FONT_BYTES + 1)
            .read_to_end(&mut scratch)
            .is_err()
            || scratch.len() as u64 > MAX_SCAN_FONT_BYTES
        {
            continue;
        }
        let Ok(file_ref) = FileRef::new(&scratch) else {
            continue;
        };
        match file_ref {
            FileRef::Font(font) => inspect_font_face(&font, Some(path), families),
            FileRef::Collection(col) => {
                for idx in 0..col.len() {
                    if let Ok(font) = col.get(idx) {
                        inspect_font_face(&font, Some(path), families);
                    }
                }
            }
        }
    }
}

fn scan_linux_fallback_plan(
    collection: &mut Collection,
    parsed: &ParsedLinuxFontConfig,
    excluded_canonical_files: &HashSet<PathBuf>,
    fingerprint: CacheFingerprint,
) -> LinuxFallbackPlan {
    let mut families: HashMap<String, ScannedFamily> = HashMap::new();
    probe_existing_collection_families(collection, &mut families);

    let system_files =
        collect_unique_system_font_files(&parsed.font_dirs, excluded_canonical_files);
    scan_system_files_streaming(&system_files, &mut families);

    // Build deterministic synthetic IDs sorted by family name so ranking matches `linux_fonts`.
    let mut ordered_keys: Vec<String> = families.keys().cloned().collect();
    ordered_keys.sort();
    let mut id_to_name: HashMap<FamilyId, String> = HashMap::with_capacity(ordered_keys.len());

    let emoji_ranks = build_alias_rank_map(&parsed.generic_aliases, &[GenericFamily::Emoji]);
    let text_ranks = build_alias_rank_map(
        &parsed.generic_aliases,
        &[
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::SystemUi,
            GenericFamily::Monospace,
        ],
    );

    let mut coverage = CollectionCoverage::default();
    for lower_name in &ordered_keys {
        let fam = &families[lower_name];
        let family_id = FamilyId::new();
        id_to_name.insert(family_id, fam.display_name.clone());
        let has_color_emoji_table = fam.flags & FLAG_COLOR_EMOJI != 0;
        let has_outline_table = fam.flags & FLAG_OUTLINE != 0;
        let text_cand = FallbackCandidate {
            family_id,
            family_name: fam.display_name.clone(),
            alias_rank: text_ranks.get(lower_name).copied(),
            has_color_emoji_table,
            has_outline_table,
        };
        if has_outline_table {
            coverage.outline_candidates.push(text_cand.clone());
        }
        if fam.flags & FLAG_COVERS_EMOJI != 0 {
            coverage.emoji_candidates.push(FallbackCandidate {
                family_id,
                family_name: fam.display_name.clone(),
                alias_rank: emoji_ranks.get(lower_name).copied(),
                has_color_emoji_table,
                has_outline_table,
            });
        }
        if fam.flags & FLAG_COVERS_COMMON != 0 {
            coverage.common_text_candidates.push(text_cand.clone());
        }
        for &script in &fam.scripts {
            coverage
                .script_candidates
                .entry(script)
                .or_default()
                .push(text_cand.clone());
        }
    }

    build_plan_from_coverage(
        &families,
        &id_to_name,
        &parsed.generic_aliases,
        &coverage,
        fingerprint,
    )
}

fn names_from_ids(ids: &[FamilyId], id_to_name: &HashMap<FamilyId, String>) -> Vec<String> {
    ids.iter()
        .filter_map(|id| id_to_name.get(id).cloned())
        .collect()
}

fn build_plan_from_coverage(
    families: &HashMap<String, ScannedFamily>,
    id_to_name: &HashMap<FamilyId, String>,
    generic_aliases: &HashMap<GenericFamily, Vec<String>>,
    coverage: &CollectionCoverage,
    fingerprint: CacheFingerprint,
) -> LinuxFallbackPlan {
    let mut needed_families: HashSet<String> = HashSet::new();
    let mut generic_families: Vec<(u8, Vec<String>)> = Vec::new();

    let ranked_emoji: Vec<FamilyId> = rank_emoji_families(&coverage.emoji_candidates)
        .into_iter()
        .take(MAX_EMOJI_FALLBACKS)
        .collect();
    let emoji_names = names_from_ids(&ranked_emoji, id_to_name);
    if !emoji_names.is_empty() {
        for n in &emoji_names {
            needed_families.insert(n.to_ascii_lowercase());
        }
        generic_families.push((generic_to_u8(GenericFamily::Emoji), emoji_names));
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
    let mut populated_generics = HashSet::new();
    for generic in text_generics {
        if let Some(names) = generic_aliases.get(&generic) {
            let mut matched = Vec::new();
            for raw in names {
                let lower = raw.to_ascii_lowercase();
                if let Some(fam) = families.get(&lower) {
                    needed_families.insert(lower);
                    matched.push(fam.display_name.clone());
                }
            }
            if !matched.is_empty() {
                populated_generics.insert(generic);
                generic_families.push((generic_to_u8(generic), matched));
            }
        }
    }

    if let Some(first_outline) = rank_script_fallbacks(&coverage.outline_candidates)
        .first()
        .and_then(|id| id_to_name.get(id).cloned())
    {
        for generic in [
            GenericFamily::SansSerif,
            GenericFamily::Serif,
            GenericFamily::Monospace,
        ] {
            if !populated_generics.contains(&generic) {
                needed_families.insert(first_outline.to_ascii_lowercase());
                generic_families.push((generic_to_u8(generic), vec![first_outline.clone()]));
            }
        }
    }

    let mut script_fallbacks: Vec<([u8; 4], Vec<String>)> = Vec::new();
    for &(script, _) in SCRIPT_PROBES {
        let Some(candidates) = coverage.script_candidates.get(&script) else {
            continue;
        };
        let ranked: Vec<FamilyId> = rank_script_fallbacks(candidates)
            .into_iter()
            .take(MAX_SCRIPT_FALLBACKS)
            .collect();
        let names = names_from_ids(&ranked, id_to_name);
        if !names.is_empty() {
            for n in &names {
                needed_families.insert(n.to_ascii_lowercase());
            }
            script_fallbacks.push((script.to_bytes(), names));
        }
    }

    let mut common_names = Vec::new();
    let mut seen_common = HashSet::new();
    for id in rank_script_fallbacks(&coverage.common_text_candidates)
        .into_iter()
        .take(MAX_COMMON_TEXT_FALLBACKS)
        .chain(
            rank_emoji_families(&coverage.emoji_candidates)
                .into_iter()
                .take(MAX_EMOJI_FALLBACKS),
        )
    {
        if seen_common.insert(id)
            && let Some(name) = id_to_name.get(&id)
        {
            needed_families.insert(name.to_ascii_lowercase());
            common_names.push(name.clone());
        }
    }
    if !common_names.is_empty() {
        script_fallbacks.push((Script::COMMON.to_bytes(), common_names));
    }

    let mut path_set: HashSet<PathBuf> = HashSet::new();
    for lower in &needed_families {
        if let Some(fam) = families.get(lower) {
            for slot in fam.slots.iter().flatten() {
                path_set.insert(slot.path.clone());
            }
        }
    }
    let winning_stamps: Vec<PathStamp> = sorted_paths(&path_set)
        .into_iter()
        .filter_map(|p| stamp_for_file(&p))
        .collect();

    LinuxFallbackPlan {
        version: CACHE_SCHEMA_VERSION,
        stamps: fingerprint.stamps,
        excluded_files: fingerprint.excluded_files,
        generic_aliases: fingerprint.generic_aliases,
        winning_stamps,
        generic_families,
        script_fallbacks,
    }
}

fn apply_linux_fallback_plan(collection: &mut Collection, plan: &LinuxFallbackPlan) {
    for stamp in &plan.winning_stamps {
        if let Ok(bytes) = crate::fonts::FontBytes::from_path(&stamp.path) {
            collection.register_fonts(bytes.to_blob(), None);
        }
    }

    // Resolve every family name in one read pass before mutating generic/fallback tables so
    // shared collections perform a single `sync_shared()` across all name lookups instead of
    // interleaving reads and writes.
    let resolved_generics: Vec<(GenericFamily, Vec<FamilyId>)> = plan
        .generic_families
        .iter()
        .filter_map(|(generic_code, names)| {
            let generic = generic_from_u8(*generic_code)?;
            let resolved = resolve_family_names(collection, names);
            (!resolved.is_empty()).then_some((generic, resolved))
        })
        .collect();
    let resolved_scripts: Vec<(FallbackKey, Vec<FamilyId>)> = plan
        .script_fallbacks
        .iter()
        .filter_map(|(script_bytes, names)| {
            let resolved = resolve_family_names(collection, names);
            (!resolved.is_empty())
                .then_some((FallbackKey::new(Script::from_bytes(*script_bytes), None), resolved))
        })
        .collect();

    for (generic, resolved) in resolved_generics {
        collection.set_generic_families(generic, resolved.into_iter());
    }
    for (key, resolved) in resolved_scripts {
        collection.set_fallbacks(key, resolved.into_iter());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_emoji_fallback_list_is_capped_at_max_emoji_fallbacks() {
        let mut families = HashMap::new();
        let mut id_to_name = HashMap::new();
        let mut coverage = CollectionCoverage::default();
        for idx in 0..8 {
            let name = format!("Color Emoji {idx}");
            let id = FamilyId::new();
            id_to_name.insert(id, name.clone());
            families.insert(
                name.to_ascii_lowercase(),
                ScannedFamily {
                    display_name: name.clone(),
                    slots: [None, None, None, None],
                    best_probe_score: 0,
                    flags: FLAG_COLOR_EMOJI | FLAG_COVERS_EMOJI,
                    scripts: Vec::new(),
                },
            );
            coverage.emoji_candidates.push(FallbackCandidate {
                family_id: id,
                family_name: name,
                alias_rank: None,
                has_color_emoji_table: true,
                has_outline_table: false,
            });
        }

        let plan = build_plan_from_coverage(
            &families,
            &id_to_name,
            &HashMap::new(),
            &coverage,
            CacheFingerprint {
                stamps: Vec::new(),
                excluded_files: Vec::new(),
                generic_aliases: Vec::new(),
            },
        );
        let emoji_entry = plan
            .generic_families
            .iter()
            .find(|(code, _)| *code == generic_to_u8(GenericFamily::Emoji))
            .expect("emoji generic entry must be present");
        assert_eq!(
            emoji_entry.1.len(),
            MAX_EMOJI_FALLBACKS,
            "GenericFamily::Emoji must be capped at MAX_EMOJI_FALLBACKS"
        );
    }
}
