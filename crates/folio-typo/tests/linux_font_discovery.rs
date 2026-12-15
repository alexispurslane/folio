#![cfg(target_os = "linux")]
//! Level 1 BDD scenarios and Level 2 stateless PBTs for pure-Rust Linux font discovery
//! and fallback registration without `libfontconfig`.

use folio_typo::{
    ArticleFont, FallbackCandidate, FontDiscoveryEnv, FontLibrary, GlyphAtlas, GlyphKey,
    GlyphRequest, ParagraphLayoutEngine, RasterMode, TypographyConfig, parse_linux_font_config,
    rank_emoji_families, rank_script_fallbacks,
};
use fontique::{FallbackKey, FamilyId, GenericFamily, Script};
use proptest::prelude::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

#[derive(Debug, Clone)]
enum XmlDirective {
    DirIndex(usize),
    SymlinkDirIndex(usize),
    MissingDir,
    ResetDirs,
    Alias {
        generic_spelling: &'static str,
        prefer: Vec<String>,
        accept: Vec<String>,
        default: Vec<String>,
    },
}

const GENERIC_SPELLINGS: &[(&str, GenericFamily)] = &[
    ("serif", GenericFamily::Serif),
    ("Serif", GenericFamily::Serif),
    ("sans-serif", GenericFamily::SansSerif),
    ("sans serif", GenericFamily::SansSerif),
    ("sans", GenericFamily::SansSerif),
    ("monospace", GenericFamily::Monospace),
    ("mono", GenericFamily::Monospace),
    ("cursive", GenericFamily::Cursive),
    ("fantasy", GenericFamily::Fantasy),
    ("system-ui", GenericFamily::SystemUi),
    ("system ui", GenericFamily::SystemUi),
    ("emoji", GenericFamily::Emoji),
    ("EMOJI", GenericFamily::Emoji),
    ("math", GenericFamily::Math),
];

fn canonical_generic(spelling: &str) -> GenericFamily {
    GENERIC_SPELLINGS
        .iter()
        .find(|(s, _)| s.eq_ignore_ascii_case(spelling))
        .expect("generated spelling must be valid")
        .1
}

fn family_name_strategy() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "Noto Sans".to_string(),
        "Noto Serif".to_string(),
        "Noto Color Emoji".to_string(),
        "DejaVu Sans".to_string(),
        "Liberation Mono".to_string(),
        "STIX Two Math".to_string(),
        "Unifont".to_string(),
        "Noto Sans CJK JP".to_string(),
    ])
}

fn directive_strategy() -> impl Strategy<Value = XmlDirective> {
    prop_oneof![
        3 => (0usize..4).prop_map(XmlDirective::DirIndex),
        1 => (0usize..4).prop_map(XmlDirective::SymlinkDirIndex),
        1 => Just(XmlDirective::MissingDir),
        1 => Just(XmlDirective::ResetDirs),
        3 => (
            0usize..GENERIC_SPELLINGS.len(),
            prop::collection::vec(family_name_strategy(), 0..3),
            prop::collection::vec(family_name_strategy(), 0..3),
            prop::collection::vec(family_name_strategy(), 0..3),
        )
            .prop_map(|(idx, prefer, accept, default)| XmlDirective::Alias {
                generic_spelling: GENERIC_SPELLINGS[idx].0,
                prefer,
                accept,
                default,
            }),
    ]
}

fn render_directives_xml(
    directives: &[XmlDirective],
    real_dirs: &[PathBuf],
    sym_dirs: &[PathBuf],
    missing_dir: &Path,
) -> String {
    let mut xml = String::new();
    for dir in directives {
        match dir {
            XmlDirective::DirIndex(i) => {
                xml.push_str(&format!("<dir>{}</dir>\n", real_dirs[*i].display()));
            }
            XmlDirective::SymlinkDirIndex(i) => {
                xml.push_str(&format!("<dir>{}</dir>\n", sym_dirs[*i].display()));
            }
            XmlDirective::MissingDir => {
                xml.push_str(&format!("<dir>{}</dir>\n", missing_dir.display()));
            }
            XmlDirective::ResetDirs => {
                xml.push_str("<reset-dirs/>\n");
            }
            XmlDirective::Alias {
                generic_spelling,
                prefer,
                accept,
                default,
            } => {
                xml.push_str("<alias><family>");
                xml.push_str(generic_spelling);
                xml.push_str("</family>");
                if !prefer.is_empty() {
                    xml.push_str("<prefer>");
                    for fam in prefer {
                        xml.push_str("<family>");
                        xml.push_str(fam);
                        xml.push_str("</family>");
                    }
                    xml.push_str("</prefer>");
                }
                if !accept.is_empty() {
                    xml.push_str("<accept>");
                    for fam in accept {
                        xml.push_str("<family>");
                        xml.push_str(fam);
                        xml.push_str("</family>");
                    }
                    xml.push_str("</accept>");
                }
                if !default.is_empty() {
                    xml.push_str("<default>");
                    for fam in default {
                        xml.push_str("<family>");
                        xml.push_str(fam);
                        xml.push_str("</family>");
                    }
                    xml.push_str("</default>");
                }
                xml.push_str("</alias>\n");
            }
        }
    }
    xml
}

fn naive_eval_directives(
    ordered_directives: &[&XmlDirective],
    real_dirs: &[PathBuf],
) -> (Vec<PathBuf>, HashMap<GenericFamily, Vec<String>>) {
    let mut raw_dirs: Vec<PathBuf> = Vec::new();
    let mut aliases: HashMap<GenericFamily, Vec<String>> = HashMap::new();

    for directive in ordered_directives {
        match directive {
            XmlDirective::DirIndex(i) | XmlDirective::SymlinkDirIndex(i) => {
                raw_dirs.push(fs::canonicalize(&real_dirs[*i]).unwrap());
            }
            XmlDirective::MissingDir => {}
            XmlDirective::ResetDirs => raw_dirs.clear(),
            XmlDirective::Alias {
                generic_spelling,
                prefer,
                accept,
                default,
            } => {
                let target = aliases.entry(canonical_generic(generic_spelling)).or_default();
                for name in prefer.iter().chain(accept.iter()).chain(default.iter()) {
                    if !target.iter().any(|existing| existing.eq_ignore_ascii_case(name)) {
                        target.push(name.clone());
                    }
                }
            }
        }
    }

    let mut dedup_dirs = Vec::new();
    let mut seen = HashSet::new();
    for d in raw_dirs {
        if seen.insert(d.clone()) {
            dedup_dirs.push(d);
        }
    }
    aliases.retain(|_, list| !list.is_empty());
    (dedup_dirs, aliases)
}

fn is_last_resort_reference(c: &FallbackCandidate) -> bool {
    if !c.has_outline_table {
        return true;
    }
    let lower = c.family_name.to_ascii_lowercase();
    lower.contains("unifont") || lower.contains("lastresort") || lower.contains("last resort")
}

fn bundled_font_dir_from_env() -> PathBuf {
    let dir = std::env::var_os("FOLIO_FONT_DIR")
        .map(PathBuf::from)
        .expect("FOLIO_FONT_DIR must be set in test environment");
    assert!(dir.is_dir(), "FOLIO_FONT_DIR must point to an existing dir");
    dir
}

fn find_font_file(root: &Path, filename: &str) -> PathBuf {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().and_then(|n| n.to_str()) == Some(filename) {
                return p;
            }
        }
    }
    panic!("font file {filename} not found under {}", root.display());
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_fontconfig_xml_dirs_reset_and_aliases_match_reference_spec(
        root_before in prop::collection::vec(directive_strategy(), 0..6),
        conf_10 in prop::collection::vec(directive_strategy(), 0..5),
        conf_20 in prop::collection::vec(directive_strategy(), 0..5),
        root_after in prop::collection::vec(directive_strategy(), 0..5),
    ) {
        let tmp = TempDir::new().unwrap();
        let real_dirs: Vec<PathBuf> = (0..4)
            .map(|i| {
                let d = tmp.path().join(format!("fonts_{i}"));
                fs::create_dir_all(&d).unwrap();
                d
            })
            .collect();
        let sym_dirs: Vec<PathBuf> = (0..4)
            .map(|i| {
                let s = tmp.path().join(format!("sym_{i}"));
                symlink(&real_dirs[i], &s).unwrap();
                s
            })
            .collect();
        let missing_dir = tmp.path().join("does_not_exist");

        let conf_d = tmp.path().join("conf.d");
        fs::create_dir_all(&conf_d).unwrap();
        fs::write(
            conf_d.join("20-second.conf"),
            format!(
                "<?xml version=\"1.0\"?><fontconfig>{}</fontconfig>",
                render_directives_xml(&conf_20, &real_dirs, &sym_dirs, &missing_dir)
            ),
        )
        .unwrap();
        fs::write(
            conf_d.join("10-first.conf"),
            format!(
                "<?xml version=\"1.0\"?><fontconfig>{}</fontconfig>",
                render_directives_xml(&conf_10, &real_dirs, &sym_dirs, &missing_dir)
            ),
        )
        .unwrap();
        // Per fonts-conf(5), files not starting with an ASCII digit must be ignored.
        fs::write(
            conf_d.join("ignored.conf"),
            format!(
                "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
                real_dirs[0].display()
            ),
        )
        .unwrap();

        let root_conf = tmp.path().join("fonts.conf");
        let root_xml = format!(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n<fontconfig>\n{}<include>{}</include>\n{}</fontconfig>",
            render_directives_xml(&root_before, &real_dirs, &sym_dirs, &missing_dir),
            conf_d.display(),
            render_directives_xml(&root_after, &real_dirs, &sym_dirs, &missing_dir),
        );
        fs::write(&root_conf, root_xml).unwrap();

        let env = FontDiscoveryEnv {
            fontconfig_file: Some(root_conf.clone()),
            ..Default::default()
        };
        let parsed = parse_linux_font_config(&env);

        let ordered: Vec<&XmlDirective> = root_before
            .iter()
            .chain(conf_10.iter())
            .chain(conf_20.iter())
            .chain(root_after.iter())
            .collect();
        let (expected_dirs, expected_aliases) = naive_eval_directives(&ordered, &real_dirs);
        let mut expected_config_files = vec![
            fs::canonicalize(&root_conf).unwrap(),
            fs::canonicalize(conf_d.join("10-first.conf")).unwrap(),
            fs::canonicalize(conf_d.join("20-second.conf")).unwrap(),
        ];
        expected_config_files.sort();

        prop_assert_eq!(parsed.font_dirs, expected_dirs);
        prop_assert_eq!(parsed.generic_aliases, expected_aliases);
        prop_assert_eq!(parsed.config_files, expected_config_files);
    }

    #[test]
    fn pbt_fallback_ranking_is_order_independent_and_respects_color_and_outline_priority(
        specs in prop::collection::vec(
            (
                prop::sample::select(vec![
                    "Noto Sans",
                    "Noto Color Emoji",
                    "Twemoji",
                    "Unifont",
                    "GNU Unifont",
                    "LastResort",
                    "DejaVu Sans",
                    "Noto Sans CJK JP",
                    "Noto Sans Arabic",
                    "Symbola",
                    "Custom Font",
                ]),
                prop::option::of(0usize..10),
                any::<bool>(),
                any::<bool>(),
            ),
            1..16
        ),
        perm_seed in any::<u64>(),
    ) {
        let candidates: Vec<FallbackCandidate> = specs
            .into_iter()
            .enumerate()
            .map(|(idx, (base_name, alias_rank, has_color_emoji_table, has_outline_table))| {
                FallbackCandidate {
                    family_id: FamilyId::new(),
                    family_name: format!("{base_name} #{idx}"),
                    alias_rank,
                    has_color_emoji_table,
                    has_outline_table,
                }
            })
            .collect();

        // Deterministic Fisher-Yates shuffle driven by perm_seed.
        let mut shuffled = candidates.clone();
        let mut state = perm_seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        for i in (1..shuffled.len()).rev() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let j = (state as usize) % (i + 1);
            shuffled.swap(i, j);
        }

        let by_id: HashMap<FamilyId, &FallbackCandidate> =
            candidates.iter().map(|c| (c.family_id, c)).collect();

        let emoji_a = rank_emoji_families(&candidates);
        let emoji_b = rank_emoji_families(&shuffled);
        prop_assert_eq!(&emoji_a, &emoji_b, "emoji ranking must be order-independent");
        prop_assert_eq!(emoji_a.len(), candidates.len());
        let emoji_set: HashSet<FamilyId> = emoji_a.iter().copied().collect();
        prop_assert_eq!(emoji_set.len(), candidates.len());

        let mut seen_non_color = false;
        let mut prev_color_rank: Option<usize> = None;
        for id in &emoji_a {
            let c = by_id[id];
            if c.has_color_emoji_table {
                prop_assert!(!seen_non_color, "color emoji font ranked after non-color font");
                if let Some(prev) = prev_color_rank {
                    let cur = c.alias_rank.unwrap_or(usize::MAX);
                    prop_assert!(cur >= prev, "color emoji alias priority inverted");
                }
                prev_color_rank = Some(c.alias_rank.unwrap_or(usize::MAX));
            } else {
                seen_non_color = true;
            }
        }

        let script_a = rank_script_fallbacks(&candidates);
        let script_b = rank_script_fallbacks(&shuffled);
        prop_assert_eq!(&script_a, &script_b, "script fallback ranking must be order-independent");
        prop_assert_eq!(script_a.len(), candidates.len());
        let script_set: HashSet<FamilyId> = script_a.iter().copied().collect();
        prop_assert_eq!(script_set.len(), candidates.len());

        let mut seen_last_resort = false;
        let mut prev_primary_rank: Option<usize> = None;
        for id in &script_a {
            let c = by_id[id];
            let last_resort = is_last_resort_reference(c);
            if !last_resort {
                prop_assert!(
                    !seen_last_resort,
                    "scalable non-last-resort font ranked after bitmap/last-resort font"
                );
                if let Some(prev) = prev_primary_rank {
                    let cur = c.alias_rank.unwrap_or(usize::MAX);
                    prop_assert!(cur >= prev, "script fallback alias priority inverted");
                }
                prev_primary_rank = Some(c.alias_rank.unwrap_or(usize::MAX));
            } else {
                seen_last_resort = true;
            }
        }
    }
}

#[test]
fn given_explicit_fontconfig_file_when_loading_fonts_then_bundled_font_falls_back_to_configured_dir_without_duplicates()
{
    let bundled_src = bundled_font_dir_from_env();
    let courier = find_font_file(&bundled_src, "CourierPrime-Regular.ttf");
    let stix_text = find_font_file(&bundled_src, "STIXTwoText-Regular.otf");
    let inter = find_font_file(&bundled_src, "InterVariable.ttf");

    let tmp = TempDir::new().unwrap();
    let bundled_dir = tmp.path().join("bundled");
    let system_dir = tmp.path().join("system");
    let system_symlink_dir = tmp.path().join("system_link");
    fs::create_dir_all(&bundled_dir).unwrap();
    fs::create_dir_all(&system_dir).unwrap();

    // Bundled dir has only Courier Prime (Latin only; no Greek 'Ψ' U+03A8 and no Common '→' U+2192).
    symlink(&courier, bundled_dir.join("CourierPrime-Regular.ttf")).unwrap();
    // System dir has STIX Two Text + Inter, a duplicate symlink to Courier, a non-font .bak copy, and a symlink cycle.
    symlink(&stix_text, system_dir.join("STIXTwoText-Regular.otf")).unwrap();
    symlink(&inter, system_dir.join("InterVariable.ttf")).unwrap();
    symlink(&courier, system_dir.join("CourierDup.ttf")).unwrap();
    fs::copy(&stix_text, system_dir.join("STIXTwoText-Regular.otf.bak")).unwrap();
    symlink(&system_dir, system_dir.join("recursive_loop")).unwrap();
    symlink(&system_dir, &system_symlink_dir).unwrap();

    // Baseline: Courier Prime alone cannot shape 'Ψ' or '→', yet populates default SansSerif from outlines.
    let empty_conf = tmp.path().join("empty.conf");
    fs::write(&empty_conf, "<?xml version=\"1.0\"?><fontconfig></fontconfig>").unwrap();
    let mut lib_without_sys = FontLibrary::load_from_dir_with_linux_env(
        Some(&bundled_dir),
        &FontDiscoveryEnv {
            fontconfig_file: Some(empty_conf),
            ..Default::default()
        },
    );
    assert!(
        lib_without_sys
            .font_cx
            .collection
            .generic_families(GenericFamily::SansSerif)
            .next()
            .is_some(),
        "outline bundled font must populate default SansSerif generic family when aliases are absent"
    );
    let mut engine_without_sys = ParagraphLayoutEngine::new(lib_without_sys);
    let typo = TypographyConfig {
        article_font: ArticleFont::CourierPrime,
        ..TypographyConfig::default()
    };
    for missing_ch in ["Ψ", "→"] {
        let missing_para = engine_without_sys.layout_plain(missing_ch, &typo);
        assert!(
            missing_para
                .lines
                .iter()
                .flat_map(|l| l.glyphs.iter())
                .all(|g| g.glyph_id == 0),
            "baseline bundled-only Courier Prime must not cover '{missing_ch}'"
        );
    }

    let fonts_conf = tmp.path().join("fonts.conf");
    fs::write(
        &fonts_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <dir>{}</dir>\n\
               <dir>{}</dir>\n\
             </fontconfig>\n",
            system_dir.display(),
            system_symlink_dir.display(),
        ),
    )
    .unwrap();
    let mut lib = FontLibrary::load_from_dir_with_linux_env(
        Some(&bundled_dir),
        &FontDiscoveryEnv {
            fontconfig_file: Some(fonts_conf),
            ..Default::default()
        },
    );

    let stix_id = lib
        .font_cx
        .collection
        .family_id("STIX Two Text")
        .expect("STIX Two Text must be discovered from fonts.conf <dir>");
    let courier_name = lib.family_name(ArticleFont::CourierPrime).to_owned();
    let courier_id = lib
        .font_cx
        .collection
        .family_id(&courier_name)
        .expect("bundled Courier Prime family must exist");
    assert_eq!(
        lib.font_cx.collection.family(courier_id).unwrap().fonts().len(),
        1,
        "symlinked Courier Prime in system_dir must be skipped as already-loaded bundled font"
    );
    assert_eq!(
        lib.font_cx.collection.family(stix_id).unwrap().fonts().len(),
        1,
        "duplicate symlinked <dir> and .bak file must not register STIX Two Text twice"
    );
    assert!(
        lib.font_cx
            .collection
            .fallback_families(FallbackKey::new(Script::COMMON, None))
            .next()
            .is_some(),
        "Script::COMMON fallbacks must be populated for non-emoji symbols"
    );

    let mut engine = ParagraphLayoutEngine::new(lib);
    for ch in ["Ψ", "→"] {
        let resolved_para = engine.layout_plain(ch, &typo);
        let glyph = resolved_para
            .lines
            .iter()
            .flat_map(|l| l.glyphs.iter())
            .next()
            .expect("character must produce a glyph");
        assert_ne!(
            glyph.glyph_id, 0,
            "'{ch}' must resolve via pure-Rust Linux fallback instead of .notdef"
        );
    }
}

#[test]
fn given_multi_family_generic_aliases_when_loading_fonts_then_generic_and_script_fallback_follow_alias_order()
{
    let bundled_src = bundled_font_dir_from_env();
    let stix_text = find_font_file(&bundled_src, "STIXTwoText-Regular.otf");
    let inter = find_font_file(&bundled_src, "InterVariable.ttf");

    let tmp = TempDir::new().unwrap();
    let system_dir = tmp.path().join("system");
    fs::create_dir_all(&system_dir).unwrap();
    symlink(&stix_text, system_dir.join("STIXTwoText-Regular.otf")).unwrap();
    symlink(&inter, system_dir.join("InterVariable.ttf")).unwrap();

    let inter_first_conf = tmp.path().join("inter_first.conf");
    fs::write(
        &inter_first_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <dir>{}</dir>\n\
               <alias>\n\
                 <family>serif</family>\n\
                 <prefer><family>STIX Two Text</family><family>Inter Variable</family></prefer>\n\
               </alias>\n\
               <alias>\n\
                 <family>sans-serif</family>\n\
                 <prefer><family>Inter Variable</family><family>STIX Two Text</family></prefer>\n\
               </alias>\n\
             </fontconfig>\n",
            system_dir.display(),
        ),
    )
    .unwrap();
    let mut lib = FontLibrary::load_from_dir_with_linux_env(
        None,
        &FontDiscoveryEnv {
            fontconfig_file: Some(inter_first_conf),
            ..Default::default()
        },
    );

    let stix_id = lib.font_cx.collection.family_id("STIX Two Text").unwrap();
    let inter_id = lib.font_cx.collection.family_id("Inter Variable").unwrap();
    let serif_ids: Vec<FamilyId> = lib
        .font_cx
        .collection
        .generic_families(GenericFamily::Serif)
        .collect();
    assert_eq!(serif_ids, vec![stix_id, inter_id]);
    let sans_ids: Vec<FamilyId> = lib
        .font_cx
        .collection
        .generic_families(GenericFamily::SansSerif)
        .collect();
    assert_eq!(sans_ids, vec![inter_id, stix_id]);
    let greek_first = lib
        .font_cx
        .collection
        .fallback_families(FallbackKey::new(Script::from_bytes(*b"Grek"), None))
        .next();
    assert_eq!(
        greek_first,
        Some(inter_id),
        "Greek fallback must prefer sans-serif rank-0 Inter Variable over STIX Two Text"
    );

    // Flipping sans-serif alias order flips Greek fallback winner to STIX Two Text.
    let stix_first_conf = tmp.path().join("stix_first.conf");
    fs::write(
        &stix_first_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <dir>{}</dir>\n\
               <alias>\n\
                 <family>sans-serif</family>\n\
                 <prefer><family>STIX Two Text</family><family>Inter Variable</family></prefer>\n\
               </alias>\n\
             </fontconfig>\n",
            system_dir.display(),
        ),
    )
    .unwrap();
    let mut flipped_lib = FontLibrary::load_from_dir_with_linux_env(
        None,
        &FontDiscoveryEnv {
            fontconfig_file: Some(stix_first_conf),
            ..Default::default()
        },
    );
    let flipped_stix = flipped_lib.font_cx.collection.family_id("STIX Two Text").unwrap();
    let flipped_greek = flipped_lib
        .font_cx
        .collection
        .fallback_families(FallbackKey::new(Script::from_bytes(*b"Grek"), None))
        .next();
    assert_eq!(
        flipped_greek,
        Some(flipped_stix),
        "flipping sans-serif alias order must flip Greek fallback priority"
    );
}

#[test]
fn given_no_fontconfig_file_and_missing_system_configs_when_discovering_fonts_then_xdg_and_fallback_dirs_are_used()
{
    let tmp = TempDir::new().unwrap();
    let xdg_data_home = tmp.path().join("xdg_data_home");
    let xdg_data_home_fonts = xdg_data_home.join("fonts");
    let xdg_data_dir = tmp.path().join("xdg_data_dir");
    let xdg_data_dir_fonts = xdg_data_dir.join("fonts");
    let home = tmp.path().join("home");
    let home_fonts = home.join(".fonts");
    let fallback_dir = tmp.path().join("fallback_fonts");

    for d in [
        &xdg_data_home_fonts,
        &xdg_data_dir_fonts,
        &home_fonts,
        &fallback_dir,
    ] {
        fs::create_dir_all(d).unwrap();
    }

    let env = FontDiscoveryEnv {
        fontconfig_file: None,
        xdg_config_home: Some(tmp.path().join("missing_xdg_config")),
        xdg_data_home: Some(xdg_data_home),
        xdg_data_dirs: vec![xdg_data_dir],
        home: Some(home),
        user: Some("testuser".to_string()),
        system_config_paths: vec![tmp.path().join("nonexistent_fonts.conf")],
        fallback_font_dirs: vec![fallback_dir.clone()],
    };

    let parsed = parse_linux_font_config(&env);
    let parsed_set: HashSet<PathBuf> = parsed.font_dirs.iter().cloned().collect();
    assert_eq!(
        parsed_set.len(),
        parsed.font_dirs.len(),
        "fallback font directories must be deduplicated"
    );
    for expected in [
        &xdg_data_home_fonts,
        &xdg_data_dir_fonts,
        &home_fonts,
        &fallback_dir,
    ] {
        let canon = fs::canonicalize(expected).unwrap();
        assert!(
            parsed_set.contains(&canon),
            "expected fallback dir {} in {:?}",
            canon.display(),
            parsed.font_dirs
        );
    }

    // Contrast: an explicit empty FONTCONFIG_FILE must NOT leak host/fallback directories.
    let empty_conf = tmp.path().join("empty.conf");
    fs::write(&empty_conf, "<?xml version=\"1.0\"?><fontconfig></fontconfig>").unwrap();
    let explicit_empty = FontDiscoveryEnv {
        fontconfig_file: Some(empty_conf),
        ..env
    };
    let explicit_parsed = parse_linux_font_config(&explicit_empty);
    assert!(
        explicit_parsed.font_dirs.is_empty(),
        "explicit FONTCONFIG_FILE with no <dir> must not fall back to default OS directories"
    );
}

#[test]
fn given_malformed_or_missing_fontconfig_file_when_parsing_then_returns_empty_without_panicking() {
    let tmp = TempDir::new().unwrap();
    let broken_conf = tmp.path().join("broken.conf");
    fs::write(&broken_conf, "<fontconfig><dir>unclosed").unwrap();

    let broken_env = FontDiscoveryEnv {
        fontconfig_file: Some(broken_conf),
        ..Default::default()
    };
    let parsed_broken = parse_linux_font_config(&broken_env);
    assert!(parsed_broken.font_dirs.is_empty());
    assert!(parsed_broken.generic_aliases.is_empty());

    let missing_env = FontDiscoveryEnv {
        fontconfig_file: Some(tmp.path().join("does_not_exist.conf")),
        ..Default::default()
    };
    let parsed_missing = parse_linux_font_config(&missing_env);
    assert!(parsed_missing.font_dirs.is_empty());
    assert!(parsed_missing.generic_aliases.is_empty());

    // A missing <include ignore_missing="yes"> beside a valid <dir> must still keep the valid <dir>.
    let valid_dir = tmp.path().join("valid_fonts");
    fs::create_dir_all(&valid_dir).unwrap();
    let partial_conf = tmp.path().join("partial.conf");
    fs::write(
        &partial_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <include ignore_missing=\"yes\">{}</include>\n\
               <dir>{}</dir>\n\
             </fontconfig>\n",
            tmp.path().join("missing_include.conf").display(),
            valid_dir.display(),
        ),
    )
    .unwrap();
    let partial_env = FontDiscoveryEnv {
        fontconfig_file: Some(partial_conf),
        ..Default::default()
    };
    let parsed_partial = parse_linux_font_config(&partial_env);
    assert_eq!(
        parsed_partial.font_dirs,
        vec![fs::canonicalize(&valid_dir).unwrap()]
    );
}

#[test]
fn given_host_system_fonts_when_shaping_non_latin_scripts_and_emoji_then_glyphs_resolve_without_notdef()
{
    // Skip in hermetic Nix sandbox where FONTCONFIG_FILE points only at bundled fonts.
    if std::env::var_os("FONTCONFIG_FILE").is_some() || !Path::new("/etc/fonts/fonts.conf").is_file()
    {
        return;
    }

    let env = FontDiscoveryEnv::from_process();
    let parsed = parse_linux_font_config(&env);
    assert!(
        !parsed.font_dirs.is_empty(),
        "host /etc/fonts/fonts.conf must yield at least one font directory"
    );

    let fonts = FontLibrary::load_default();
    let mut engine = ParagraphLayoutEngine::new(fonts);
    let typo = TypographyConfig::default();

    // Verify color emoji resolves and rasterizes as a color bitmap tile when a color emoji font exists.
    let emoji_para = engine.layout_plain("\u{1f525}", &typo);
    let emoji_glyph = emoji_para
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .next()
        .expect("emoji must shape a glyph");
    assert_ne!(emoji_glyph.glyph_id, 0, "emoji 🔥 must not render as .notdef");
    let mut atlas = GlyphAtlas::new(512, 512);
    let (key, _) = GlyphKey::from_position(
        GlyphRequest {
            font_id: emoji_glyph.font_id(),
            font_data: emoji_glyph.font_data.data(),
            font_index: emoji_glyph.font_index,
            glyph_id: emoji_glyph.glyph_id,
            font_size: emoji_glyph.font_size * 2.0,
            normalized_coords: emoji_glyph.normalized_coords.as_slice(),
        },
        0.0,
        RasterMode::Grayscale,
    );
    let tile = atlas
        .get_or_rasterize_with_coords(
            emoji_glyph.font_data.data(),
            key,
            emoji_glyph.normalized_coords.as_slice(),
        )
        .expect("emoji glyph must rasterize");
    assert!(
        tile.is_color,
        "host color emoji font must win over monochrome fallback for 🔥"
    );

    // Even when a monochrome font is aliased ahead of emoji in fonts.conf, color emoji tables
    // (CBDT/sbix/COLR/SVG) must still win GenericFamily::Emoji over monochrome fonts.
    let host_emoji_dir = parsed
        .font_dirs
        .iter()
        .find(|d| d.to_string_lossy().contains("noto-fonts-color-emoji"));
    let host_mono_emoji_dir = parsed
        .font_dirs
        .iter()
        .find(|d| d.to_string_lossy().contains("unifont"));
    if let (Some(color_dir), Some(mono_dir)) = (host_emoji_dir, host_mono_emoji_dir) {
        let tmp = TempDir::new().unwrap();
        let conf = tmp.path().join("emoji_priority.conf");
        fs::write(
            &conf,
            format!(
                "<?xml version=\"1.0\"?>\n\
                 <fontconfig>\n\
                   <dir>{}</dir>\n\
                   <dir>{}</dir>\n\
                   <alias>\n\
                     <family>emoji</family>\n\
                     <prefer>\n\
                       <family>Unifont Upper</family>\n\
                       <family>Unifont</family>\n\
                     </prefer>\n\
                   </alias>\n\
                 </fontconfig>\n",
                mono_dir.display(),
                color_dir.display(),
            ),
        )
        .unwrap();
        let mut prio_lib = FontLibrary::load_from_dir_with_linux_env(
            None,
            &FontDiscoveryEnv {
                fontconfig_file: Some(conf),
                ..Default::default()
            },
        );
        let color_id = prio_lib
            .font_cx
            .collection
            .family_id("Noto Color Emoji")
            .expect("Noto Color Emoji must load");
        let first_emoji = prio_lib
            .font_cx
            .collection
            .generic_families(GenericFamily::Emoji)
            .next();
        assert_eq!(
            first_emoji,
            Some(color_id),
            "color emoji table detection must rank Noto Color Emoji before monochrome Unifont even when Unifont has emoji alias rank 0"
        );

        // A bitmap-only color emoji font (no glyf/CFF outline table) must not become the default
        // outline SansSerif fallback when no aliases exist.
        let color_only_conf = tmp.path().join("color_only.conf");
        fs::write(
            &color_only_conf,
            format!(
                "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
                color_dir.display()
            ),
        )
        .unwrap();
        let mut color_only_lib = FontLibrary::load_from_dir_with_linux_env(
            None,
            &FontDiscoveryEnv {
                fontconfig_file: Some(color_only_conf),
                ..Default::default()
            },
        );
        assert!(
            color_only_lib
                .font_cx
                .collection
                .generic_families(GenericFamily::SansSerif)
                .next()
                .is_none(),
            "bitmap-only Noto Color Emoji must not populate default outline SansSerif family"
        );
    }

    // Verify major non-Latin scripts resolve cleanly on desktop Linux (when Noto/system fonts exist).
    let samples = [
        ("Han", "今"),
        ("Hiragana", "あ"),
        ("Katakana", "ア"),
        ("Hangul", "가"),
        ("Arabic", "ع"),
        ("Hebrew", "א"),
        ("Devanagari", "अ"),
        ("Thai", "ก"),
    ];
    for (label, text) in samples {
        let para = engine.layout_plain(text, &typo);
        let glyph = para
            .lines
            .iter()
            .flat_map(|l| l.glyphs.iter())
            .next()
            .unwrap_or_else(|| panic!("{label} sample must produce a glyph"));
        assert_ne!(
            glyph.glyph_id, 0,
            "{label} ({text}) must resolve via pure-Rust Linux fallback instead of .notdef"
        );
    }
}

#[test]
fn given_user_and_system_fontconfig_files_when_parsing_then_user_config_skips_local_conf_and_keeps_global_conf()
{
    let tmp = TempDir::new().unwrap();
    let user_dir = tmp.path().join("user_fonts");
    let local_dir = tmp.path().join("local_fonts");
    let global_dir = tmp.path().join("global_fonts");
    for d in [&user_dir, &local_dir, &global_dir] {
        fs::create_dir_all(d).unwrap();
    }

    let etc_fonts = tmp.path().join("etc_fonts");
    fs::create_dir_all(&etc_fonts).unwrap();
    let local_conf = etc_fonts.join("local.conf");
    let global_conf = etc_fonts.join("fonts.conf");
    fs::write(
        &local_conf,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            local_dir.display()
        ),
    )
    .unwrap();
    fs::write(
        &global_conf,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            global_dir.display()
        ),
    )
    .unwrap();

    // Case 1: without user config, both local.conf and fonts.conf load.
    let env_without_user = FontDiscoveryEnv {
        xdg_config_home: Some(tmp.path().join("missing_xdg")),
        system_config_paths: vec![local_conf.clone(), global_conf.clone()],
        ..Default::default()
    };
    let parsed_without_user = parse_linux_font_config(&env_without_user);
    assert_eq!(
        parsed_without_user.font_dirs,
        vec![
            fs::canonicalize(&local_dir).unwrap(),
            fs::canonicalize(&global_dir).unwrap(),
        ]
    );

    // Case 2: with $XDG_CONFIG_HOME/fontconfig/fonts.conf present, local.conf is skipped while
    // user config and global fonts.conf both load.
    let xdg_config = tmp.path().join("xdg_config");
    fs::create_dir_all(xdg_config.join("fontconfig")).unwrap();
    fs::write(
        xdg_config.join("fontconfig/fonts.conf"),
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            user_dir.display()
        ),
    )
    .unwrap();
    let env_with_user = FontDiscoveryEnv {
        xdg_config_home: Some(xdg_config),
        system_config_paths: vec![local_conf, global_conf],
        ..Default::default()
    };
    let parsed_with_user = parse_linux_font_config(&env_with_user);
    assert_eq!(
        parsed_with_user.font_dirs,
        vec![
            fs::canonicalize(&user_dir).unwrap(),
            fs::canonicalize(&global_dir).unwrap(),
        ]
    );
}

#[test]
fn given_process_env_lookup_when_building_discovery_env_then_empty_values_fall_back_to_xdg_defaults()
{
    // Empty env vars must be ignored rather than treated as relative paths or empty logins.
    let env_empty = FontDiscoveryEnv::from_lookup(|key| match key {
        "FONTCONFIG_FILE" | "USER" | "XDG_CONFIG_HOME" | "XDG_DATA_HOME" => Some(OsString::new()),
        "HOME" => Some(OsString::from("/home/alice")),
        "XDG_DATA_DIRS" => Some(OsString::from("::/opt/share::/custom/share")),
        _ => None,
    });
    assert_eq!(env_empty.fontconfig_file, None);
    assert_eq!(env_empty.user, None);
    assert_eq!(env_empty.xdg_config_home, Some(PathBuf::from("/home/alice/.config")));
    assert_eq!(env_empty.xdg_data_home, Some(PathBuf::from("/home/alice/.local/share")));
    assert_eq!(
        env_empty.xdg_data_dirs,
        vec![PathBuf::from("/opt/share"), PathBuf::from("/custom/share")]
    );
    assert!(
        !env_empty
            .fallback_font_dirs
            .iter()
            .any(|p| p.to_string_lossy().contains("per-user")),
        "empty USER must not construct a bogus per-user font path"
    );

    // Populated env vars override XDG defaults and include NixOS per-user profile dir.
    let env_set = FontDiscoveryEnv::from_lookup(|key| match key {
        "FONTCONFIG_FILE" => Some(OsString::from("/tmp/custom-fonts.conf")),
        "HOME" => Some(OsString::from("/home/alice")),
        "USER" => Some(OsString::from("alice")),
        "XDG_CONFIG_HOME" => Some(OsString::from("/cfg")),
        "XDG_DATA_HOME" => Some(OsString::from("/data")),
        "XDG_DATA_DIRS" => Some(OsString::from("")),
        _ => None,
    });
    assert_eq!(
        env_set.fontconfig_file,
        Some(PathBuf::from("/tmp/custom-fonts.conf"))
    );
    assert_eq!(env_set.user.as_deref(), Some("alice"));
    assert_eq!(env_set.xdg_config_home, Some(PathBuf::from("/cfg")));
    assert_eq!(env_set.xdg_data_home, Some(PathBuf::from("/data")));
    assert_eq!(
        env_set.xdg_data_dirs,
        vec![PathBuf::from("/usr/local/share"), PathBuf::from("/usr/share")]
    );
    assert!(
        env_set
            .fallback_font_dirs
            .contains(&PathBuf::from("/etc/profiles/per-user/alice/share/fonts"))
    );
}

#[test]
fn given_linux_fallback_cache_when_reloading_unchanged_dirs_then_cache_hit_matches_fresh_scan_and_invalidates_on_change()
{
    use folio_typo::{
        LinuxFallbackCacheOutcome, load_linux_system_fonts_with_cache,
    };

    let tmp = TempDir::new().expect("tempdir");
    let font_dir = tmp.path().join("sysfonts");
    fs::create_dir_all(&font_dir).expect("mkdir sysfonts");

    let bundled = bundled_font_dir_from_env();
    let sample_font = find_font_file(&bundled, "CourierPrime-Regular.ttf");
    let sample_copy = font_dir.join("Sample-Regular.ttf");
    fs::copy(&sample_font, &sample_copy).expect("copy sample font");

    let fc_path = tmp.path().join("fonts.conf");
    fs::write(
        &fc_path,
        format!(
            r#"<?xml version="1.0"?>
<fontconfig>
  <dir>{}</dir>
  <alias>
    <family>monospace</family>
    <prefer><family>Courier Prime</family></prefer>
  </alias>
</fontconfig>"#,
            font_dir.display()
        ),
    )
    .expect("write fonts.conf");

    let cache_path = tmp.path().join("cache").join("linux-font-fallbacks-v1.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(fc_path.clone()),
        ..Default::default()
    };
    let excluded = HashSet::new();

    // 1. Cold start misses the cache, scans once, and writes the disk cache.
    let mut col1 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let first = load_linux_system_fonts_with_cache(&mut col1, &env, &excluded, Some(&cache_path));
    assert_eq!(first, LinuxFallbackCacheOutcome::CacheMissScanned);
    assert!(cache_path.is_file(), "expected fallback cache file to be written");
    assert!(
        col1.generic_families(GenericFamily::Monospace).next().is_some(),
        "monospace generic alias must resolve after cold scan"
    );

    // 2. Warm start hits the disk cache without rescanning and produces identical generic families.
    let mut col2 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let second = load_linux_system_fonts_with_cache(&mut col2, &env, &excluded, Some(&cache_path));
    assert_eq!(second, LinuxFallbackCacheOutcome::CacheHit);
    let mono1_ids: Vec<FamilyId> = col1.generic_families(GenericFamily::Monospace).collect();
    let mono1: Vec<String> = mono1_ids
        .into_iter()
        .filter_map(|id| col1.family_name(id).map(str::to_owned))
        .collect();
    let mono2_ids: Vec<FamilyId> = col2.generic_families(GenericFamily::Monospace).collect();
    let mono2: Vec<String> = mono2_ids
        .into_iter()
        .filter_map(|id| col2.family_name(id).map(str::to_owned))
        .collect();
    assert_eq!(mono1, mono2, "warm cache hit must register identical fallback order");

    // 3. Corrupting the cache file falls back cleanly to a fresh scan.
    fs::write(&cache_path, b"{not valid json").expect("corrupt cache");
    let mut col3 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let third = load_linux_system_fonts_with_cache(&mut col3, &env, &excluded, Some(&cache_path));
    assert_eq!(third, LinuxFallbackCacheOutcome::CacheMissScanned);

    // 4. Updating fonts.conf invalidates the cache fingerprint and triggers a fresh scan.
    fs::write(
        &fc_path,
        format!(
            r#"<?xml version="1.0"?>
<fontconfig>
  <!-- updated config comment to bump file size and mtime -->
  <dir>{}</dir>
  <alias>
    <family>monospace</family>
    <prefer><family>Courier Prime</family></prefer>
  </alias>
</fontconfig>"#,
            font_dir.display()
        ),
    )
    .expect("rewrite fonts.conf");
    let mut col4 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let fourth = load_linux_system_fonts_with_cache(&mut col4, &env, &excluded, Some(&cache_path));
    assert_eq!(fourth, LinuxFallbackCacheOutcome::CacheMissScanned);
}

#[test]
fn regression_linux_fallback_loader_survives_truncating_mutable_system_font() {
    use folio_typo::{LinuxFallbackCacheOutcome, load_linux_system_fonts_with_cache};

    let tmp = TempDir::new().expect("tempdir");
    let font_dir = tmp.path().join("sysfonts");
    fs::create_dir_all(&font_dir).expect("mkdir sysfonts");

    let bundled = bundled_font_dir_from_env();
    let sample_font = find_font_file(&bundled, "STIXTwoText-Regular.otf");
    let expected_bytes = fs::read(&sample_font).expect("read original font bytes");
    let mutable_copy = font_dir.join("MutableSTIX-Regular.otf");
    fs::write(&mutable_copy, &expected_bytes).expect("write mutable font copy");

    let fc_path = tmp.path().join("fonts.conf");
    fs::write(
        &fc_path,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            font_dir.display()
        ),
    )
    .expect("write fonts.conf");
    let cache_path = tmp.path().join("cache").join("fallbacks.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(fc_path),
        ..Default::default()
    };
    let excluded = HashSet::new();

    // Cold scan + warm cache hit both register the mutable font file without unsafe mmap.
    let mut col_cold = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col_cold, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned
    );

    let mut col_warm = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col_warm, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheHit
    );

    // Truncate and delete the mutable font file on disk; reading registered font blobs must stay
    // sound and return the full original bytes without touching the disk or raising SIGBUS.
    fs::write(&mutable_copy, b"").expect("truncate mutable font");
    fs::remove_file(&mutable_copy).expect("delete mutable font");

    for col in [&mut col_cold, &mut col_warm] {
        let fam_id = col
            .family_id("STIX Two Text")
            .expect("STIX Two Text must be registered");
        let family = col.family(fam_id).expect("family info");
        let font = family.fonts().first().expect("at least one font face");
        let mut source_cache = fontique::SourceCache::new_shared();
        let blob = source_cache
            .get(font.source())
            .expect("registered fallback blob must remain readable after backing file deletion");
        assert_eq!(blob.data(), expected_bytes.as_slice());
    }
}

#[test]
fn regression_app_startup_cache_hits_when_bundled_dir_contains_skipped_duplicates() {
    let bundled_src = bundled_font_dir_from_env();
    let courier = find_font_file(&bundled_src, "CourierPrime-Regular.ttf");
    let stix_text = find_font_file(&bundled_src, "STIXTwoText-Regular.otf");
    let inter = find_font_file(&bundled_src, "InterVariable.ttf");

    let tmp = TempDir::new().expect("tempdir");
    let bundled_dir = tmp.path().join("bundled");
    let system_dir = tmp.path().join("system");
    fs::create_dir_all(&bundled_dir).expect("mkdir bundled");
    fs::create_dir_all(&system_dir).expect("mkdir system");

    // Include skipped duplicate filenames alongside a normal bundled face (matches Nix bundledFonts).
    // Use regular files for the skipped duplicates so their canonical paths are distinct from
    // `system_dir`'s `STIXTwoText-Regular.otf`.
    symlink(&courier, bundled_dir.join("CourierPrime-Regular.ttf")).expect("link courier");
    fs::write(
        bundled_dir.join("Inter.ttc"),
        fs::read(&inter).expect("read inter"),
    )
    .expect("write skipped Inter.ttc");
    fs::write(
        bundled_dir.join("STIXTwoText-Regular.ttf"),
        fs::read(&stix_text).expect("read stix"),
    )
    .expect("write skipped stix ttf");
    fs::write(
        bundled_dir.join("iAWriterQuattroS-Regular.ttf"),
        fs::read(&courier).expect("read courier"),
    )
    .expect("write skipped quattro static");

    symlink(&stix_text, system_dir.join("STIXTwoText-Regular.otf")).expect("link sys stix");

    let fc_path = tmp.path().join("fonts.conf");
    fs::write(
        &fc_path,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            system_dir.display()
        ),
    )
    .expect("write fonts.conf");
    let cache_path = tmp.path().join("cache").join("fallbacks.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(fc_path),
        ..Default::default()
    };

    // Launch 1: cold cache miss, followed by background scan persisting the disk cache.
    let (lib1, needs_bg_1) =
        FontLibrary::load_for_app_with_linux_env(Some(&bundled_dir), &env, Some(&cache_path));
    assert!(needs_bg_1, "cold launch with empty cache must request background scan");
    let mut bg = lib1.clone();
    bg.finish_background_linux_system_fonts_with_env(&env, Some(&cache_path));
    assert!(cache_path.is_file(), "background scan must persist cache file");

    // Launch 2: identical bundled dir and system dir MUST hit the on-disk cache immediately.
    let (mut lib2, needs_bg_2) =
        FontLibrary::load_for_app_with_linux_env(Some(&bundled_dir), &env, Some(&cache_path));
    assert!(
        !needs_bg_2,
        "warm launch with skipped duplicates in bundled_dir must hit disk cache (TYPO-02)"
    );
    assert!(
        lib2.font_cx.collection.family_id("STIX Two Text").is_some(),
        "warm cache hit must register system fallback family synchronously"
    );
}

#[test]
fn regression_linux_fallback_cache_invalidates_on_nested_dir_xml_include_and_winning_file() {
    use folio_typo::{LinuxFallbackCacheOutcome, load_linux_system_fonts_with_cache};
    use std::time::{Duration, UNIX_EPOCH};

    let bundled = bundled_font_dir_from_env();
    let courier = find_font_file(&bundled, "CourierPrime-Regular.ttf");
    let stix_text = find_font_file(&bundled, "STIXTwoText-Regular.otf");
    let inter = find_font_file(&bundled, "InterVariable.ttf");

    let tmp = TempDir::new().expect("tempdir");
    let sys_root = tmp.path().join("sysfonts");
    let nested_dir = sys_root.join("nested");
    fs::create_dir_all(&nested_dir).expect("mkdir nested");
    let sample_copy = nested_dir.join("Sample.ttf");
    fs::write(&sample_copy, fs::read(&courier).expect("read courier"))
        .expect("write writable courier copy into nested");
    // Pin nested_dir mtime into the past so later file creation advances it deterministically
    // without sleeping.
    let old_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    fs::File::open(&nested_dir)
        .expect("open nested_dir")
        .set_modified(old_time)
        .expect("set nested_dir mtime");

    let included_conf = tmp.path().join("included.conf");
    fs::write(
        &included_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <dir>{}</dir>\n\
               <alias>\n\
                 <family>sans-serif</family>\n\
                 <prefer><family>Courier Prime</family></prefer>\n\
               </alias>\n\
             </fontconfig>\n",
            sys_root.display()
        ),
    )
    .expect("write included.conf");

    let root_conf = tmp.path().join("root.conf");
    fs::write(
        &root_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <include>{}</include>\n\
             </fontconfig>\n",
            included_conf.display()
        ),
    )
    .expect("write root.conf");

    let cache_path = tmp.path().join("cache").join("fallbacks.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(root_conf),
        ..Default::default()
    };
    let excluded = HashSet::new();

    // Parsed config must expose both root.conf and included.conf.
    let parsed = parse_linux_font_config(&env);
    assert!(
        parsed
            .config_files
            .contains(&fs::canonicalize(&included_conf).unwrap()),
        "parsed.config_files must include XML <include> targets"
    );

    let new_col = || {
        fontique::Collection::new(fontique::CollectionOptions {
            shared: false,
            system_fonts: false,
        })
    };

    // Cold scan + warm hit baseline.
    let mut col = new_col();
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned
    );
    let mut col = new_col();
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheHit
    );

    // Subcase A: Adding a font inside a nested subdirectory must invalidate the cache.
    fs::copy(&stix_text, nested_dir.join("STIXTwoText-Regular.otf"))
        .expect("copy stix into nested");
    let mut col = new_col();
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned,
        "adding a font in a nested subdirectory must invalidate the cache"
    );
    assert!(
        col.family_id("STIX Two Text").is_some(),
        "rescanned collection must contain font added to nested subdirectory"
    );

    // Subcase B: Editing an <include> target (without touching root.conf) must invalidate cache.
    fs::copy(&inter, nested_dir.join("InterVariable.ttf")).expect("copy inter into nested");
    let mut col = new_col();
    let _ = load_linux_system_fonts_with_cache(&mut col, &env, &excluded, Some(&cache_path));
    fs::write(
        &included_conf,
        format!(
            "<?xml version=\"1.0\"?>\n\
             <fontconfig>\n\
               <!-- comment bumping included.conf size -->\n\
               <dir>{}</dir>\n\
               <alias>\n\
                 <family>sans-serif</family>\n\
                 <prefer><family>Inter Variable</family><family>STIX Two Text</family></prefer>\n\
               </alias>\n\
             </fontconfig>\n",
            sys_root.display()
        ),
    )
    .expect("edit included.conf");
    let mut col = new_col();
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned,
        "editing an XML <include> file must invalidate the cache"
    );

    // Subcase C: Overwriting a winning font file in place without changing parent dir mtime
    // must invalidate the cache.
    let stix_bytes = fs::read(&stix_text).expect("read stix");
    fs::write(&sample_copy, &stix_bytes).expect("overwrite winning Sample.ttf in place");
    let mut col = new_col();
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned,
        "overwriting a winning font file in place must invalidate the cache"
    );
}

#[test]
fn regression_linux_fallback_cache_invalidates_on_generic_aliases_change_with_identical_stamp() {
    use folio_typo::{LinuxFallbackCacheOutcome, load_linux_system_fonts_with_cache};
    use std::time::{Duration, UNIX_EPOCH};

    let bundled = bundled_font_dir_from_env();
    let stix_text = find_font_file(&bundled, "STIXTwoText-Regular.otf");
    let inter = find_font_file(&bundled, "InterVariable.ttf");

    let tmp = TempDir::new().expect("tempdir");
    let sys_root = tmp.path().join("sysfonts");
    fs::create_dir_all(&sys_root).expect("mkdir sysfonts");
    symlink(&stix_text, sys_root.join("STIXTwoText-Regular.otf")).expect("link stix");
    symlink(&inter, sys_root.join("InterVariable.ttf")).expect("link inter");

    let old_time = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let conf_path = tmp.path().join("fonts.conf");
    let alias_a = format!(
        "<?xml version=\"1.0\"?>\n\
         <fontconfig>\n\
           <dir>{}</dir>\n\
           <alias>\n\
             <family>sans-serif</family>\n\
             <prefer><family>Inter Variable</family><family>STIX Two Text</family></prefer>\n\
           </alias>\n\
         </fontconfig>\n",
        sys_root.display()
    );
    let alias_b = format!(
        "<?xml version=\"1.0\"?>\n\
         <fontconfig>\n\
           <dir>{}</dir>\n\
           <alias>\n\
             <family>sans-serif</family>\n\
             <prefer><family>STIX Two Text</family><family>Inter Variable</family></prefer>\n\
           </alias>\n\
         </fontconfig>\n",
        sys_root.display()
    );
    assert_eq!(
        alias_a.len(),
        alias_b.len(),
        "test setup requires identical XML byte length"
    );

    let cache_path = tmp.path().join("cache").join("fallbacks.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(conf_path.clone()),
        ..Default::default()
    };
    let excluded = HashSet::new();

    fs::write(&conf_path, &alias_a).expect("write alias_a");
    fs::File::open(&conf_path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    let mut col1 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col1, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned
    );

    fs::write(&conf_path, &alias_b).expect("write alias_b");
    fs::File::open(&conf_path)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    let mut col2 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col2, &env, &excluded, Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned,
        "changing generic_aliases with identical mtime and byte length must invalidate the cache"
    );
    let stix_id = col2.family_id("STIX Two Text").unwrap();
    let greek_first = col2
        .fallback_families(FallbackKey::new(Script::from_bytes(*b"Grek"), None))
        .next();
    assert_eq!(
        greek_first,
        Some(stix_id),
        "rescanned fallback priority must reflect updated generic_aliases order"
    );
}

#[test]
fn regression_background_system_fonts_invalidate_paragraph_layout_para_cache() {
    let bundled_src = bundled_font_dir_from_env();
    let courier = find_font_file(&bundled_src, "CourierPrime-Regular.ttf");
    let stix_text = find_font_file(&bundled_src, "STIXTwoText-Regular.otf");

    let tmp = TempDir::new().expect("tempdir");
    let bundled_dir = tmp.path().join("bundled");
    let system_dir = tmp.path().join("system");
    fs::create_dir_all(&bundled_dir).expect("mkdir bundled");
    fs::create_dir_all(&system_dir).expect("mkdir system");
    symlink(&courier, bundled_dir.join("CourierPrime-Regular.ttf")).expect("link courier");
    symlink(&stix_text, system_dir.join("STIXTwoText-Regular.otf")).expect("link stix");

    let fc_path = tmp.path().join("fonts.conf");
    fs::write(
        &fc_path,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            system_dir.display()
        ),
    )
    .expect("write fonts.conf");
    let cache_path = tmp.path().join("cache").join("fallbacks.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(fc_path),
        ..Default::default()
    };

    let (lib, needs_bg) =
        FontLibrary::load_for_app_with_linux_env(Some(&bundled_dir), &env, Some(&cache_path));
    assert!(needs_bg);
    let epoch_before = lib.font_epoch();

    let typo = TypographyConfig {
        article_font: ArticleFont::CourierPrime,
        ..TypographyConfig::default()
    };
    let mut engine_auto = ParagraphLayoutEngine::new(lib.clone());
    let mut engine_explicit = ParagraphLayoutEngine::new(lib.clone());

    // Prime para_cache on both engines before background system fonts finish loading.
    let before_auto = engine_auto.layout_plain_cached("Ψ", &typo);
    assert!(
        before_auto
            .lines
            .iter()
            .flat_map(|l| l.glyphs.iter())
            .all(|g| g.glyph_id == 0),
        "pre-scan bundled Courier Prime must produce .notdef for 'Ψ'"
    );
    let _ = engine_explicit.layout_plain_cached("Ψ", &typo);

    // Background scan registers STIX Two Text into the shared Collection and bumps font_epoch.
    let mut bg = lib.clone();
    bg.finish_background_linux_system_fonts_with_env(&env, Some(&cache_path));
    assert!(
        lib.font_epoch() > epoch_before,
        "finish_background_linux_system_fonts must increment shared font_epoch"
    );

    // Engine 1 (e.g. HeightConvergenceWorker) automatically invalidates para_cache via font_epoch.
    let after_auto = engine_auto.layout_plain_cached("Ψ", &typo);
    let auto_gid = after_auto
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .next()
        .expect("glyph after background load")
        .glyph_id;
    assert_ne!(
        auto_gid, 0,
        "layout_plain_cached must not return stale pre-scan .notdef from para_cache"
    );

    // Engine 2 explicitly cleared on SystemFontsReady also resolves 'Ψ' cleanly.
    engine_explicit.clear_caches();
    let after_explicit = engine_explicit.layout_plain_cached("Ψ", &typo);
    let explicit_gid = after_explicit
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .next()
        .expect("glyph after explicit clear_caches")
        .glyph_id;
    assert_ne!(
        explicit_gid, 0,
        "clear_caches must evict stale pre-scan entries from para_cache"
    );

    // Verify clear_caches itself invalidates para_cache even when collection mutates directly
    // without incrementing font_epoch.
    let (direct_lib, _) =
        FontLibrary::load_for_app_with_linux_env(Some(&bundled_dir), &env, None);
    let mut direct_engine = ParagraphLayoutEngine::new(direct_lib.clone());
    let direct_before = direct_engine.layout_plain_cached("Ψ", &typo);
    assert!(
        direct_before
            .lines
            .iter()
            .flat_map(|l| l.glyphs.iter())
            .all(|g| g.glyph_id == 0)
    );
    let mut direct_bg = direct_lib;
    folio_typo::load_linux_system_fonts(
        &mut direct_bg.font_cx.collection,
        &env,
        &HashSet::new(),
    );
    direct_engine.clear_caches();
    let direct_after = direct_engine.layout_plain_cached("Ψ", &typo);
    let direct_gid = direct_after
        .lines
        .iter()
        .flat_map(|l| l.glyphs.iter())
        .next()
        .expect("glyph after direct mutation + clear_caches")
        .glyph_id;
    assert_ne!(
        direct_gid, 0,
        "explicit clear_caches must clear para_cache independently of font_epoch"
    );
}

#[test]
fn regression_cache_writes_are_race_free_and_clean_up_tmp_files_on_error() {
    use folio_typo::load_linux_system_fonts_with_cache;

    let bundled = bundled_font_dir_from_env();
    let courier = find_font_file(&bundled, "CourierPrime-Regular.ttf");

    let tmp = TempDir::new().expect("tempdir");
    let sys_dir = tmp.path().join("sysfonts");
    fs::create_dir_all(&sys_dir).expect("mkdir sysfonts");
    symlink(&courier, sys_dir.join("CourierPrime-Regular.ttf")).expect("link courier");

    let fc_path = tmp.path().join("fonts.conf");
    fs::write(
        &fc_path,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            sys_dir.display()
        ),
    )
    .expect("write fonts.conf");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(fc_path),
        ..Default::default()
    };

    // Part 1: When rename fails (cache_path is an existing directory), no orphan .tmp file leaks.
    let err_parent = tmp.path().join("err_cache_parent");
    let dir_blocking_cache = err_parent.join("fallbacks.json");
    fs::create_dir_all(&dir_blocking_cache).expect("mkdir blocking dir");
    let mut col = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    let _ = load_linux_system_fonts_with_cache(
        &mut col,
        &env,
        &HashSet::new(),
        Some(&dir_blocking_cache),
    );
    let leaked_tmps: Vec<PathBuf> = fs::read_dir(&err_parent)
        .expect("read err_parent")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".tmp"))
        })
        .collect();
    assert!(
        leaked_tmps.is_empty(),
        "failed atomic cache write must remove its temporary file; found: {leaked_tmps:?}"
    );

    // Part 2: Concurrent same-PID threads writing the same cache path never corrupt JSON or leak
    // temporary files.
    let race_dir = tmp.path().join("race_cache");
    let cache_path = race_dir.join("fallbacks.json");
    for _round in 0..4 {
        let _ = fs::remove_file(&cache_path);
        std::thread::scope(|scope| {
            for _ in 0..6 {
                let env_ref = &env;
                let cache_ref = &cache_path;
                scope.spawn(move || {
                    let mut col = fontique::Collection::new(fontique::CollectionOptions {
                        shared: false,
                        system_fonts: false,
                    });
                    let _ = load_linux_system_fonts_with_cache(
                        &mut col,
                        env_ref,
                        &HashSet::new(),
                        Some(cache_ref),
                    );
                });
            }
        });
        let raw = fs::read(&cache_path).expect("cache file must exist after concurrent writes");
        let parsed: serde_json::Value =
            serde_json::from_slice(&raw).expect("cache file must remain valid JSON");
        assert!(parsed.is_object());
    }
    let race_tmps: Vec<PathBuf> = fs::read_dir(&race_dir)
        .expect("read race_dir")
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".tmp"))
        })
        .collect();
    assert!(
        race_tmps.is_empty(),
        "concurrent cache writes must leave no orphan .tmp files; found: {race_tmps:?}"
    );
}

#[test]
fn regression_bundled_and_system_font_dir_symlink_cycles_do_not_overflow_stack() {
    use folio_typo::{LinuxFallbackCacheOutcome, load_linux_system_fonts_with_cache};

    let bundled_src = bundled_font_dir_from_env();
    let courier = find_font_file(&bundled_src, "CourierPrime-Regular.ttf");

    let tmp = TempDir::new().expect("tempdir");
    let bundled_dir = tmp.path().join("bundled");
    let sys_dir = tmp.path().join("sysfonts");
    fs::create_dir_all(&bundled_dir).expect("mkdir bundled");
    fs::create_dir_all(&sys_dir).expect("mkdir sysfonts");

    symlink(&courier, bundled_dir.join("CourierPrime-Regular.ttf")).expect("link courier");
    symlink(&bundled_dir, bundled_dir.join("self_loop")).expect("create bundled symlink cycle");

    symlink(&courier, sys_dir.join("SysCourier.ttf")).expect("link sys courier");
    symlink(&sys_dir, sys_dir.join("sys_loop")).expect("create system symlink cycle");

    let empty_conf = tmp.path().join("empty.conf");
    fs::write(&empty_conf, "<?xml version=\"1.0\"?><fontconfig></fontconfig>").unwrap();
    let lib = FontLibrary::load_from_dir_with_linux_env(
        Some(&bundled_dir),
        &FontDiscoveryEnv {
            fontconfig_file: Some(empty_conf),
            ..Default::default()
        },
    );
    assert_eq!(
        lib.family_name(ArticleFont::CourierPrime),
        "Courier Prime",
        "bundled directory with symlink cycle must still discover Courier Prime without overflowing stack"
    );
    assert_eq!(
        lib.faces.len(),
        1,
        "symlink cycle in bundled_dir must not revisit directory or register duplicate faces"
    );

    let sys_conf = tmp.path().join("sys.conf");
    fs::write(
        &sys_conf,
        format!(
            "<?xml version=\"1.0\"?><fontconfig><dir>{}</dir></fontconfig>",
            sys_dir.display()
        ),
    )
    .unwrap();
    let cache_path = tmp.path().join("cache").join("fallbacks.json");
    let env = FontDiscoveryEnv {
        fontconfig_file: Some(sys_conf),
        ..Default::default()
    };
    let mut col1 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col1, &env, &HashSet::new(), Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheMissScanned
    );
    let mut col2 = fontique::Collection::new(fontique::CollectionOptions {
        shared: false,
        system_fonts: false,
    });
    assert_eq!(
        load_linux_system_fonts_with_cache(&mut col2, &env, &HashSet::new(), Some(&cache_path)),
        LinuxFallbackCacheOutcome::CacheHit
    );
}
