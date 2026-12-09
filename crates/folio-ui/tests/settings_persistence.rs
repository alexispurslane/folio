use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::KeymapMode;
use folio_typo::{AlignmentMode, ArticleFont, RasterMode};
use folio_ui::app::RightDrawer;
use folio_ui::settings::{AppSettings, SETTINGS_SCHEMA_VERSION, default_settings_path};
use folio_ui::{FocusDimmingMode, PaperTheme};
use std::fs;
use tempfile::tempdir;

#[test]
fn settings_default_to_cua_keymap_and_spellcheck_enabled() {
    let s = AppSettings::default();
    assert_eq!(s.version, SETTINGS_SCHEMA_VERSION);
    assert_eq!(s.keymap_mode, KeymapMode::Cua);
    assert!(s.spellcheck_enabled);
    assert_eq!(s.theme, PaperTheme::PaperLight);
    assert_eq!(s.article_font, ArticleFont::IaWriterQuattro);
    assert_eq!(s.alignment, AlignmentMode::Justified);
    assert_eq!(s.raster_mode, RasterMode::Grayscale);
    assert_eq!(s.focus_dimming, FocusDimmingMode::Off);
    assert!(!s.typewriter_scroll);
    assert_eq!(s.citation_style, CitationStyle::Mla);
    assert_eq!(s.placement, BibliographyPlacement::Bibliography);
    assert_eq!(s.active_drawer, None);
}

#[test]
fn settings_round_trip_every_field_through_json_file_atomically() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("folio").join("settings.json");

    let custom = AppSettings {
        version: SETTINGS_SCHEMA_VERSION,
        theme: PaperTheme::DarkInk,
        article_font: ArticleFont::StixTwoText,
        font_size_px: 21.0,
        line_height_mult: 1.8,
        measure_px: 760.0,
        alignment: AlignmentMode::RaggedRight,
        enable_ligatures: false,
        enable_hyphenation: false,
        enable_hanging_punctuation: false,
        raster_mode: RasterMode::LcdSubpixel,
        focus_dimming: FocusDimmingMode::Sentence,
        typewriter_scroll: true,
        keymap_mode: KeymapMode::Emacs,
        citation_style: CitationStyle::ChicagoAuthorDate,
        placement: BibliographyPlacement::Footnote,
        spellcheck_enabled: false,
        active_drawer: Some(RightDrawer::HeadingOutline),
    };

    custom.save_to_path(&path).expect("save settings");
    assert!(path.exists(), "settings file must exist after save");

    // Ensure no leftover temporary files remain in the config directory.
    let entries: Vec<_> = fs::read_dir(path.parent().expect("parent"))
        .expect("read_dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["settings.json"]);

    let loaded = AppSettings::load_from_path(&path);
    assert_eq!(loaded, custom);

    let typo = loaded.to_typography_config();
    assert_eq!(typo.article_font, ArticleFont::StixTwoText);
    assert_eq!(typo.font_size_px, 21.0);
    assert_eq!(typo.line_height_mult, 1.8);
    assert_eq!(typo.measure_px, 760.0);
    assert_eq!(typo.alignment, AlignmentMode::RaggedRight);
    assert!(!typo.enable_ligatures);
    assert!(!typo.enable_hyphenation);
    assert!(!typo.enable_hanging_punctuation);
}

#[test]
fn settings_load_recovers_missing_partial_and_corrupt_files_with_defaults() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist.json");
    assert_eq!(AppSettings::load_from_path(&missing), AppSettings::default());

    let partial = dir.path().join("partial.json");
    fs::write(&partial, r#"{"theme":"WarmSepia","font_size_px":22.0}"#).expect("write partial");
    let loaded_partial = AppSettings::load_from_path(&partial);
    assert_eq!(loaded_partial.theme, PaperTheme::WarmSepia);
    assert_eq!(loaded_partial.font_size_px, 22.0);
    assert_eq!(loaded_partial.keymap_mode, KeymapMode::Cua);
    assert!(loaded_partial.spellcheck_enabled);

    let corrupt = dir.path().join("corrupt.json");
    fs::write(&corrupt, "{ not valid json").expect("write corrupt");
    assert_eq!(AppSettings::load_from_path(&corrupt), AppSettings::default());
}

#[test]
fn settings_load_clamps_out_of_range_and_non_finite_typography_values() {
    let dir = tempdir().expect("tempdir");
    let extreme = dir.path().join("extreme.json");
    fs::write(
        &extreme,
        r#"{"font_size_px":999.0,"measure_px":10.0,"line_height_mult":0.1}"#,
    )
    .expect("write extreme");
    let loaded = AppSettings::load_from_path(&extreme);
    assert_eq!(loaded.font_size_px, 28.0);
    assert_eq!(loaded.measure_px, 440.0);
    assert_eq!(loaded.line_height_mult, 1.1);

    let lower_and_upper = AppSettings {
        font_size_px: 2.0,
        measure_px: 4000.0,
        line_height_mult: 9.0,
        ..AppSettings::default()
    }
    .sanitized();
    assert_eq!(lower_and_upper.font_size_px, 12.0);
    assert_eq!(lower_and_upper.measure_px, 960.0);
    assert_eq!(lower_and_upper.line_height_mult, 2.4);

    let defaults = AppSettings::default();
    let non_finite = AppSettings {
        version: 999,
        font_size_px: f32::NAN,
        measure_px: f32::INFINITY,
        line_height_mult: f32::NEG_INFINITY,
        ..AppSettings::default()
    }
    .sanitized();
    assert_eq!(non_finite.version, SETTINGS_SCHEMA_VERSION);
    assert_eq!(non_finite.font_size_px, defaults.font_size_px);
    assert_eq!(non_finite.measure_px, defaults.measure_px);
    assert_eq!(non_finite.line_height_mult, defaults.line_height_mult);
}

#[test]
fn settings_default_path_uses_xdg_config_directory_layout() {
    let path = default_settings_path().expect("xdg config path resolves");
    assert!(
        path.ends_with("folio/settings.json"),
        "expected path ending in folio/settings.json, got {}",
        path.display()
    );
}
