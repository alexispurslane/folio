use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::KeymapMode;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{AlignmentMode, ArticleFont, FontLibrary, HeadingAlignment, RasterMode};
use folio_ui::app::{
    FolioBootConfig, HeadingAlignmentChoice, LeftDrawer, Message, RightDrawer, ThemeChoice,
};
use folio_ui::settings::{
    AppSettings, AuthorField, AuthorProfile, DocumentCitationSettings, IntegrationSettings,
    MAX_RECENT_FILES, OpenTypeSettings, PanelSettings, SETTINGS_SCHEMA_VERSION,
    default_settings_path,
};
use folio_ui::{FocusDimmingMode, FolioApp, PaperTheme, SystemAppearance, ThemePreference};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use tempfile::tempdir;

fn assert_default_integration_settings(i: &IntegrationSettings) {
    assert!(!i.local_firefox_archive_enabled);
    assert!(!i.local_chrome_archive_enabled);
    assert!(i.firefox_sync_enabled);
    assert!(i.publishing.atproto_publishing_enabled);
    assert!(i.publishing.substack_publishing_enabled);
    assert!(i.updates.auto_check_updates);
    assert!(i.updates.skipped_update_version.is_none());
    assert!(i.default_publish_publications.is_empty());
}

#[test]
fn settings_default_to_cua_keymap_and_spellcheck_enabled() {
    let s = AppSettings::default();
    assert_eq!(s.version, SETTINGS_SCHEMA_VERSION);
    assert_eq!(s.keymap_mode, KeymapMode::Cua);
    assert!(s.spellcheck_enabled);
    assert_eq!(s.ghost_min_chars, 3);
    assert_eq!(s.theme, ThemePreference::SystemDark);
    assert_eq!(s.article_font, ArticleFont::IaWriterQuattro);
    assert_eq!(s.alignment, AlignmentMode::Justified);
    assert_eq!(s.heading_alignment, HeadingAlignment::Left);
    assert_eq!(s.raster_mode, RasterMode::Grayscale);
    assert_eq!(s.focus_dimming, FocusDimmingMode::Off);
    assert!(!s.typewriter_scroll);
    assert!(s.show_status_bar);
    assert!(s.focus_chrome.hide_status_bar_in_focus);
    assert_eq!(s.citation_style, CitationStyle::Mla);
    assert_eq!(s.placement, BibliographyPlacement::Bibliography);
    assert!(!s.panels.outline_open);
    assert!(!s.panels.right_panel_open);
    assert!(!s.writing.reduce_motion);
    assert!(s.confirmations.confirm_block_delete);
    assert_eq!(s.right_drawer_tab, RightDrawer::DocumentCitations);
    assert!(s.recent_files.is_empty());
    assert!(s.document_citations.is_empty());
    assert_default_integration_settings(&s.integrations);
}

#[test]
fn settings_round_trip_every_field_through_json_file_atomically() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("folio").join("settings.json");

    let custom = AppSettings {
        version: SETTINGS_SCHEMA_VERSION,
        theme: ThemePreference::DarkInk,
        article_font: ArticleFont::StixTwoText,
        font_size_px: 21.0,
        line_height_mult: 1.8,
        measure_px: 760.0,
        alignment: AlignmentMode::RaggedRight,
        heading_alignment: HeadingAlignment::Centered,
        opentype: OpenTypeSettings {
            enable_ligatures: false,
            enable_hyphenation: false,
            enable_hanging_punctuation: false,
        },
        raster_mode: RasterMode::LcdSubpixel,
        focus_dimming: FocusDimmingMode::Sentence,
        typewriter_scroll: true,
        show_status_bar: false,
        focus_chrome: folio_ui::FocusChromeSettings {
            hide_status_bar_in_focus: false,
        },
        keymap_mode: KeymapMode::Emacs,
        wordstar_ring: folio_ui::WordStarRingMode::Minimal,
        citation_style: CitationStyle::ChicagoAuthorDate,
        placement: BibliographyPlacement::Footnote,
        spellcheck_enabled: false,
        ghost_min_chars: 5,
        panels: PanelSettings {
            outline_open: true,
            right_panel_open: true,
        },
        canvas_guides: folio_ui::CanvasGuideSettings {
            show_page_breaks: true,
            show_script_page_breaks: false,
        },
        writing: folio_ui::WritingBehaviorSettings {
            smart_quotes: false,
            autosave_enabled: false,
            reduce_motion: true,
        },
        confirmations: folio_ui::ConfirmationSettings {
            confirm_block_delete: false,
        },
        integrations: IntegrationSettings {
            local_firefox_archive_enabled: true,
            local_chrome_archive_enabled: true,
            firefox_sync_enabled: false,
            publishing: folio_ui::PublishIntegrationSettings {
                atproto_publishing_enabled: false,
                substack_publishing_enabled: false,
            },
            updates: folio_ui::UpdateSettings {
                auto_check_updates: false,
                skipped_update_version: Some("v0.5.0".into()),
            },
            default_publish_publications: vec![
                "at://did:plc:alice/site.standard.publication/leaflet".into(),
                "at://did:plc:alice/site.standard.publication/offprint".into(),
                "substack:https://alice.substack.com".into(),
            ],
        },
        left_drawer_tab: LeftDrawer::Spelling,
        right_drawer_tab: RightDrawer::AllBookmarks,
        recent_files: vec![PathBuf::from("/tmp/a.md"), PathBuf::from("/tmp/b.md")],
        author: AuthorProfile {
            name: "Alexis Purslane".into(),
            email: "alexis@example.org".into(),
            affiliation: "Independent Researcher".into(),
            orcid: "0000-0002-1825-0097".into(),
            website: "https://example.org".into(),
        },
        document_citations: BTreeMap::from([(
            PathBuf::from("/tmp/a.md"),
            DocumentCitationSettings {
                citation_style: CitationStyle::ChicagoNotes,
                placement: BibliographyPlacement::Footnote,
            },
        )]),
        command_palette_usage: BTreeMap::new(),
        block_type_usage: BTreeMap::new(),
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
    assert_eq!(typo.heading_alignment, HeadingAlignment::Centered);
    assert!(!typo.enable_ligatures);
    assert!(!typo.enable_hyphenation);
    assert!(!typo.enable_hanging_punctuation);
}

#[test]
fn settings_migrates_legacy_active_drawer_and_deduplicates_capped_recent_files() {
    let dir = tempdir().expect("tempdir");

    // Legacy `"active_drawer": "HeadingOutline"` opens the left Outline panel.
    let legacy_outline = dir.path().join("legacy_outline.json");
    fs::write(&legacy_outline, r#"{"active_drawer":"HeadingOutline"}"#).expect("write");
    let loaded_outline = AppSettings::load_from_path(&legacy_outline);
    assert!(loaded_outline.panels.outline_open);
    assert!(!loaded_outline.panels.right_panel_open);
    assert_eq!(
        loaded_outline.right_drawer_tab,
        RightDrawer::DocumentCitations
    );

    // Legacy `"active_drawer": "Spelling"` opens the left Document panel on Spelling.
    let legacy_spell = dir.path().join("legacy_spell.json");
    fs::write(&legacy_spell, r#"{"active_drawer":"Spelling"}"#).expect("write");
    let loaded_spell = AppSettings::load_from_path(&legacy_spell);
    assert!(loaded_spell.panels.outline_open);
    assert!(!loaded_spell.panels.right_panel_open);
    assert_eq!(loaded_spell.left_drawer_tab, LeftDrawer::Spelling);

    // Pre-split `"right_drawer_tab": "Search"` / `"Spelling"` migrates onto `left_drawer_tab`.
    let legacy_right_search = dir.path().join("legacy_right_search.json");
    fs::write(
        &legacy_right_search,
        r#"{"right_panel_open":true,"right_drawer_tab":"Search"}"#,
    )
    .expect("write");
    let migrated = AppSettings::load_from_path(&legacy_right_search);
    assert!(migrated.panels.outline_open);
    assert!(!migrated.panels.right_panel_open);
    assert_eq!(migrated.left_drawer_tab, LeftDrawer::Search);
    assert_eq!(migrated.right_drawer_tab, RightDrawer::DocumentCitations);

    // Recent files stay newest-first, deduplicated, and capped at MAX_RECENT_FILES.
    let mut s = AppSettings::default();
    for i in 0..(MAX_RECENT_FILES + 4) {
        s.record_recent_file(PathBuf::from(format!("/tmp/doc_{i}.md")));
    }
    assert_eq!(s.recent_files.len(), MAX_RECENT_FILES);
    assert_eq!(
        s.recent_files.first(),
        Some(&PathBuf::from(format!(
            "/tmp/doc_{}.md",
            MAX_RECENT_FILES + 3
        )))
    );
    // Re-recording an existing entry promotes it to index 0 without duplicating it.
    let promoted = PathBuf::from(format!("/tmp/doc_{}.md", MAX_RECENT_FILES));
    s.record_recent_file(promoted.clone());
    assert_eq!(s.recent_files.len(), MAX_RECENT_FILES);
    assert_eq!(s.recent_files.first(), Some(&promoted));
    assert_eq!(s.recent_files.iter().filter(|p| *p == &promoted).count(), 1);

    s.clear_recent_files();
    assert!(s.recent_files.is_empty());
    assert!(s.document_citations.is_empty());
    assert_default_integration_settings(&s.integrations);
}

#[test]
fn settings_load_recovers_missing_partial_and_corrupt_files_with_defaults() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist.json");
    assert_eq!(
        AppSettings::load_from_path(&missing),
        AppSettings::default()
    );

    let partial = dir.path().join("partial.json");
    fs::write(&partial, r#"{"theme":"WarmSepia","font_size_px":22.0}"#).expect("write partial");
    let loaded_partial = AppSettings::load_from_path(&partial);
    assert_eq!(loaded_partial.theme, ThemePreference::WarmSepia);
    assert_eq!(loaded_partial.font_size_px, 22.0);
    assert_eq!(loaded_partial.heading_alignment, HeadingAlignment::Left);
    assert_eq!(loaded_partial.keymap_mode, KeymapMode::Cua);
    assert!(loaded_partial.spellcheck_enabled);

    let corrupt = dir.path().join("corrupt.json");
    fs::write(&corrupt, "{ not valid json").expect("write corrupt");
    assert_eq!(
        AppSettings::load_from_path(&corrupt),
        AppSettings::default()
    );

    let unknown_tabs = dir.path().join("unknown_tabs.json");
    fs::write(
        &unknown_tabs,
        r#"{"theme":"DarkInk","outline_open":true,"right_panel_open":true,"left_drawer_tab":"Bogus","right_drawer_tab":"Citations"}"#,
    )
    .expect("write unknown tabs");
    let loaded_unknown = AppSettings::load_from_path(&unknown_tabs);
    assert_eq!(
        loaded_unknown.theme,
        ThemePreference::DarkInk,
        "unknown drawer tab values must not discard the rest of settings.json"
    );
    assert!(loaded_unknown.panels.outline_open);
    assert!(loaded_unknown.panels.right_panel_open);
    assert_eq!(loaded_unknown.left_drawer_tab, LeftDrawer::Outline);
    assert_eq!(
        loaded_unknown.right_drawer_tab,
        RightDrawer::DocumentCitations
    );
}

#[test]
fn settings_load_clamps_out_of_range_and_non_finite_typography_values() {
    let dir = tempdir().expect("tempdir");
    let extreme = dir.path().join("extreme.json");
    fs::write(
        &extreme,
        r#"{"font_size_px":999.0,"measure_px":10.0,"line_height_mult":0.1,"ghost_min_chars":50}"#,
    )
    .expect("write extreme");
    let loaded = AppSettings::load_from_path(&extreme);
    assert_eq!(loaded.font_size_px, 28.0);
    assert_eq!(loaded.measure_px, 440.0);
    assert_eq!(loaded.line_height_mult, 1.1);
    assert_eq!(loaded.ghost_min_chars, 12);

    let lower_and_upper = AppSettings {
        font_size_px: 2.0,
        measure_px: 4000.0,
        line_height_mult: 9.0,
        ghost_min_chars: 0,
        ..AppSettings::default()
    }
    .sanitized();
    assert_eq!(lower_and_upper.font_size_px, 12.0);
    assert_eq!(lower_and_upper.measure_px, 960.0);
    assert_eq!(lower_and_upper.line_height_mult, 2.4);
    assert_eq!(lower_and_upper.ghost_min_chars, 1);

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
fn settings_resolves_per_document_citations_separately_from_new_document_defaults() {
    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_a = PathBuf::from("/tmp/essay-a.md");
    let doc_b = PathBuf::from("/tmp/essay-b.md");

    let mut s = AppSettings::default();
    assert_eq!(
        s.citation_settings_for_path(Some(&doc_a)),
        DocumentCitationSettings {
            citation_style: CitationStyle::Mla,
            placement: BibliographyPlacement::Bibliography,
        }
    );

    // Override only doc_a; doc_b and untitled documents still inherit defaults.
    let custom_a = DocumentCitationSettings {
        citation_style: CitationStyle::ChicagoNotes,
        placement: BibliographyPlacement::Footnote,
    };
    s.set_document_citation_settings(doc_a.clone(), custom_a);

    // Changing global defaults for new documents must NOT clobber doc_a's override.
    s.citation_style = CitationStyle::ChicagoAuthorDate;
    s.placement = BibliographyPlacement::Bibliography;

    s.save_to_path(&settings_path).expect("save");
    let loaded = AppSettings::load_from_path(&settings_path);

    assert_eq!(loaded.citation_settings_for_path(Some(&doc_a)), custom_a);
    assert_eq!(
        loaded.citation_settings_for_path(Some(&doc_b)),
        DocumentCitationSettings {
            citation_style: CitationStyle::ChicagoAuthorDate,
            placement: BibliographyPlacement::Bibliography,
        }
    );
    assert_eq!(
        loaded.citation_settings_for_path(None),
        DocumentCitationSettings {
            citation_style: CitationStyle::ChicagoAuthorDate,
            placement: BibliographyPlacement::Bibliography,
        }
    );

    // Clearing doc_a's override restores inheritance from the global defaults.
    let mut cleared = loaded;
    cleared.clear_document_citation_settings(&doc_a);
    assert_eq!(
        cleared.citation_settings_for_path(Some(&doc_a)),
        DocumentCitationSettings {
            citation_style: CitationStyle::ChicagoAuthorDate,
            placement: BibliographyPlacement::Bibliography,
        }
    );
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

#[test]
fn app_persists_font_size_and_ghost_min_chars_across_relaunch() {
    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("note.md");
    fs::write(&doc_path, "Alpha beta gamma.\n").expect("write note");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(app.settings.ghost_min_chars, 3);
    let initial_size = app.typo.font_size_px;

    let _ = app.update(Message::StepFontSize(3.0));
    let _ = app.update(Message::StepGhostMinChars(2));
    assert_eq!(app.typo.font_size_px, initial_size + 3.0);
    assert_eq!(app.settings.ghost_min_chars, 5);
    assert_eq!(
        app.services
            .ghost_min_chars
            .load(std::sync::atomic::Ordering::Acquire),
        5
    );

    // Relaunch with the same settings file and confirm both preferences survive.
    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched.typo.font_size_px, initial_size + 3.0);
    assert_eq!(relaunched.settings.ghost_min_chars, 5);
    assert_eq!(
        relaunched
            .services
            .ghost_min_chars
            .load(std::sync::atomic::Ordering::Acquire),
        5
    );
}

#[test]
fn settings_heading_alignment_dropdown_toggles_between_left_and_centered_and_persists() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, "# Centered Chapter\n\nBody paragraph.\n").expect("write essay");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(app.typo.heading_alignment, HeadingAlignment::Left);

    let _ = app.update(Message::ToggleSettings);

    // Open the Heading alignment dropdown through the real Settings UI and pick "Centered".
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-heading-alignment"))
            .expect("heading alignment dropdown trigger must exist");
        assert!(sim.find("Left aligned").is_ok());
        assert!(sim.find("Centered").is_ok());
        sim.click("Centered").expect("Centered option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(
                m,
                Message::SetHeadingAlignment(HeadingAlignmentChoice(HeadingAlignment::Centered))
            )),
            "clicking Centered must emit SetHeadingAlignment(Centered), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }

    assert_eq!(app.typo.heading_alignment, HeadingAlignment::Centered);

    // Relaunch with the same settings file and confirm Centered heading alignment persists.
    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched.typo.heading_alignment, HeadingAlignment::Centered);
}

#[test]
fn settings_author_tab_edits_and_persists_author_profile_across_relaunch() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("note.md");
    fs::write(&doc_path, "Opening paragraph.\n").expect("write note");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert!(app.settings.author.is_empty());

    let _ = app.update(Message::ToggleSettings);

    // Click the Author sidebar nav item through the real Settings UI.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-nav-author"))
            .expect("Settings Author nav button must exist");
        for m in sim.into_messages() {
            let _ = app.update(m);
        }
    }

    // All 5 author inputs must render inside the Author settings tab.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        for id in [
            "settings-author-name",
            "settings-author-email",
            "settings-author-affiliation",
            "settings-author-orcid",
            "settings-author-website",
        ] {
            assert!(
                sim.find(iced_test::selector::id(id)).is_ok(),
                "expected author field {id} on Author settings tab"
            );
        }
    }

    let _ = app.update(Message::SetAuthorField(
        AuthorField::Name,
        "  Alexis Purslane  ".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Email,
        "alexis@example.org".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Affiliation,
        "Folio Press".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Orcid,
        "0000-0002-1825-0097".into(),
    ));
    let _ = app.update(Message::SetAuthorField(
        AuthorField::Website,
        "https://folio.example".into(),
    ));

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(
        relaunched.settings.author,
        AuthorProfile {
            name: "Alexis Purslane".into(),
            email: "alexis@example.org".into(),
            affiliation: "Folio Press".into(),
            orcid: "0000-0002-1825-0097".into(),
            website: "https://folio.example".into(),
        }
    );
}

#[test]
fn settings_theme_dropdown_lists_themes_emits_message_and_persists() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, "Opening paragraph.\n").expect("write essay");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(app.settings.theme, ThemePreference::SystemDark);
    assert_eq!(app.active_theme(), PaperTheme::PaperLight);

    let _ = app.update(Message::ToggleSettings);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-theme"))
            .expect("theme dropdown trigger must exist");
        assert!(sim.find("System (Light / Dark Ink)").is_ok());
        assert!(sim.find("System (Light / OLED Black)").is_ok());
        assert!(sim.find("Paper Light").is_ok());
        assert!(sim.find("Warm Sepia").is_ok());
        assert!(sim.find("Dark Ink").is_ok());
        assert!(sim.find("OLED Black").is_ok());
        sim.click("Warm Sepia")
            .expect("Warm Sepia option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(
                m,
                Message::SelectTheme(ThemeChoice(ThemePreference::WarmSepia))
            )),
            "clicking Warm Sepia must emit SelectTheme(WarmSepia), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert_eq!(app.settings.theme, ThemePreference::WarmSepia);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-theme"))
            .expect("theme dropdown trigger must exist");
        sim.click("System (Light / OLED Black)")
            .expect("System (Light / OLED Black) option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(
                m,
                Message::SelectTheme(ThemeChoice(ThemePreference::SystemOled))
            )),
            "clicking System (Light / OLED Black) must emit SelectTheme(SystemOled), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert_eq!(app.settings.theme, ThemePreference::SystemOled);

    let (relaunched_oled, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched_oled.settings.theme, ThemePreference::SystemOled);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-theme"))
            .expect("theme dropdown trigger must exist");
        sim.click("Dark Ink").expect("Dark Ink option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::SelectTheme(ThemeChoice(ThemePreference::DarkInk)))),
            "clicking Dark Ink must emit SelectTheme(DarkInk), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert_eq!(app.settings.theme, ThemePreference::DarkInk);

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched.settings.theme, ThemePreference::DarkInk);
}

#[test]
fn settings_alignment_dropdown_lists_body_modes_emits_message_and_persists() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, "Opening paragraph.\n").expect("write essay");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(app.typo.alignment, AlignmentMode::Justified);

    let _ = app.update(Message::ToggleSettings);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-alignment"))
            .expect("alignment dropdown trigger must exist");
        assert!(sim.find("Justified").is_ok());
        assert!(sim.find("Ragged right").is_ok());
        assert!(
            sim.find("Centered").is_err(),
            "body alignment dropdown must expose only Justified and Ragged right"
        );
        sim.click("Ragged right")
            .expect("Ragged right option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::SetAlignment(AlignmentMode::RaggedRight))),
            "clicking Ragged right must emit SetAlignment(RaggedRight), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert_eq!(app.typo.alignment, AlignmentMode::RaggedRight);

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched.typo.alignment, AlignmentMode::RaggedRight);
}

#[test]
fn settings_keymap_dropdown_switches_mode_updates_description_and_persists() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, "Opening paragraph.\n").expect("write essay");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(app.settings.keymap_mode, KeymapMode::Cua);

    let _ = app.update(Message::ToggleSettings);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-nav-writing"))
            .expect("Writing nav button must exist");
        for m in sim.into_messages() {
            let _ = app.update(m);
        }
    }

    let cua_desc = "Standard CUA bindings: Ctrl+C/X/V/Z/Y clipboard and undo, Ctrl+A select all, Ctrl+F find, Ctrl+H replace, and Ctrl+B/I/U/K formatting.";
    let emacs_desc = "Full Emacs bindings: C-x/C-c chords, kill ring C-k/C-w/M-w/C-y/M-y, Alt+% replace, and lossless C-/ undo.";

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        assert!(sim.find("Keymap").is_ok());
        assert!(sim.find(cua_desc).is_ok());
        assert!(sim.find(emacs_desc).is_err());

        sim.click(iced_test::selector::id("settings-keymap"))
            .expect("keymap dropdown trigger must exist");
        assert!(sim.find("CUA").is_ok());
        assert!(sim.find("Emacs").is_ok());
        sim.click("Emacs").expect("Emacs option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::SetKeymap(KeymapMode::Emacs))),
            "clicking Emacs must emit SetKeymap(Emacs), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert_eq!(app.settings.keymap_mode, KeymapMode::Emacs);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        assert!(sim.find(emacs_desc).is_ok());
        assert!(sim.find(cua_desc).is_err());
    }

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched.settings.keymap_mode, KeymapMode::Emacs);
}

#[test]
fn settings_default_placement_dropdown_switches_placement_and_persists() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, "Opening paragraph.\n").expect("write essay");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(
        app.inspect_ui_state().default_placement,
        BibliographyPlacement::Bibliography
    );

    let _ = app.update(Message::ToggleSettings);

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-nav-citations"))
            .expect("Citations nav button must exist");
        for m in sim.into_messages() {
            let _ = app.update(m);
        }
    }

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        assert!(sim.find("Default placement").is_ok());
        sim.click(iced_test::selector::id("settings-default-placement"))
            .expect("default placement dropdown trigger must exist");
        assert!(sim.find(BibliographyPlacement::Bibliography.display_name()).is_ok());
        assert!(sim.find(BibliographyPlacement::Footnote.display_name()).is_ok());
        sim.click(BibliographyPlacement::Footnote.display_name())
            .expect("Footnote placement option must exist");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(
                m,
                Message::SelectDefaultPlacement(BibliographyPlacement::Footnote)
            )),
            "clicking Superscript Footnotes must emit SelectDefaultPlacement(Footnote), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert_eq!(
        app.inspect_ui_state().default_placement,
        BibliographyPlacement::Footnote
    );

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(
        relaunched.inspect_ui_state().default_placement,
        BibliographyPlacement::Footnote
    );
}

#[test]
fn oled_black_theme_selectable_in_settings_has_pure_black_canvas_and_persists() {
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("night.md");
    fs::write(&doc_path, "# Night\n\nBody copy.\n").expect("write night.md");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });

    // Given the user opens Settings -> Typography
    let _ = app.update(Message::ToggleSettings);

    // When they pick "OLED Black" from the theme dropdown
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-theme"))
            .expect("theme dropdown trigger must exist");
        sim.click("OLED Black")
            .expect("OLED Black option must appear in settings-theme");
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter().any(|m| matches!(
                m,
                Message::SelectTheme(ThemeChoice(ThemePreference::OledBlack))
            )),
            "clicking OLED Black must emit SelectTheme(OledBlack), got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }

    // Then the theme is active, its canvas paper is true black (#000000), ink is high contrast,
    // and the choice persists across relaunch.
    assert_eq!(app.settings.theme, ThemePreference::OledBlack);
    assert_eq!(app.active_theme(), PaperTheme::OledBlack);
    let pal = PaperTheme::OledBlack.palette();
    assert_eq!(pal.paper, [0.0, 0.0, 0.0, 1.0]);
    assert!(pal.ink[0] > 0.85 && pal.ink[1] > 0.85 && pal.ink[2] > 0.85);
    assert!(pal.border[0] > 0.08 && pal.chrome_bg[0] > 0.01 && pal.chrome_bg[0] < 0.08);

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert_eq!(relaunched.settings.theme, ThemePreference::OledBlack);
}

#[test]
fn global_save_and_save_as_shortcuts_follow_cua_and_emacs_rules() {
    use folio_core::KeymapMode;
    use folio_ui::app::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
    use iced::keyboard;
    use iced_test::Simulator;

    let key_s = |modifiers: keyboard::Modifiers, repeat: bool| {
        iced::Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("s".into()),
            modified_key: keyboard::Key::Character(if modifiers.shift() { "S" } else { "s" }.into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyS),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat,
        })
    };

    let cua_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Cua,
        overlay: ShortcutOverlayState::None,
    };
    let emacs_ctx = ShortcutContext {
        keymap_mode: KeymapMode::Emacs,
        ..cua_ctx
    };

    // CUA: Ctrl+S saves globally, Ctrl+Shift+S opens Save As globally, repeats are suppressed.
    assert!(matches!(
        map_global_shortcut(&key_s(keyboard::Modifiers::CTRL, false), cua_ctx),
        ShortcutDispatch::Intercept(Message::SaveActiveDocument)
    ));
    assert!(matches!(
        map_global_shortcut(&key_s(keyboard::Modifiers::CTRL, true), cua_ctx),
        ShortcutDispatch::Suppress
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_s(keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT, false),
            cua_ctx
        ),
        ShortcutDispatch::Intercept(Message::SaveAsActiveDocument)
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_s(keyboard::Modifiers::CTRL | keyboard::Modifiers::ALT, false),
            cua_ctx
        ),
        ShortcutDispatch::PassThrough
    ));

    // Emacs: Ctrl+S stays I-search (PassThrough), while Ctrl+Shift+S opens Save As globally.
    assert!(matches!(
        map_global_shortcut(&key_s(keyboard::Modifiers::CTRL, false), emacs_ctx),
        ShortcutDispatch::PassThrough
    ));
    assert!(matches!(
        map_global_shortcut(
            &key_s(keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT, false),
            emacs_ctx
        ),
        ShortcutDispatch::Intercept(Message::SaveAsActiveDocument)
    ));

    // End-to-end CUA: Ctrl+S saves a dirty file even when focus is in the Search sidebar input.
    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("draft.md");
    fs::write(&doc_path, "Before edit.\n").expect("write draft.md");
    let fonts = FontLibrary::load_default();
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.insert_text_in_active_pane(" After edit.");
    assert!(app.inspect_ui_state().panes[0].tabs[0].1);

    // Move focus to the Search sidebar so the editor widget does not have focus.
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        let _ = sim.simulate([key_s(keyboard::Modifiers::CTRL, false)]);
        let msgs: Vec<Message> = sim.into_messages().collect();
        assert!(
            msgs.iter()
                .any(|m| matches!(m, Message::SaveActiveDocument)),
            "Ctrl+S in CUA mode must emit SaveActiveDocument even from Search sidebar, got {msgs:?}"
        );
        for m in msgs {
            let _ = app.update(m);
        }
    }
    assert!(!app.inspect_ui_state().panes[0].tabs[0].1);
    let saved = fs::read_to_string(&doc_path).expect("read saved draft.md");
    assert!(saved.contains("After edit."));
}

#[test]
fn smart_quotes_setting_toggles_in_writing_tab_persists_and_controls_live_typing() {
    use folio_core::{Key, KeyStroke, Modifiers};
    use iced_test::Simulator;

    let dir = tempdir().expect("tempdir");
    let settings_path = dir.path().join("settings.json");
    let doc_path = dir.path().join("prose.md");
    fs::write(&doc_path, "").expect("write prose.md");
    let fonts = FontLibrary::load_default();

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: fonts.clone(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path.clone()],
        settings_path: Some(settings_path.clone()),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });

    // Given smart quotes and dashes are enabled by default
    assert!(app.settings.writing.smart_quotes);

    // When the user types straight quotes and dashes in the editor
    for ch in "\"Hi\" -- ---".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "\u{201c}Hi\u{201d} \u{2013} \u{2014}"
    );

    // When the user toggles Smart quotes and dashes OFF in Settings -> Writing
    let _ = app.update(Message::OpenSettingsTab(folio_ui::app::SettingsTab::Writing));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            iced::Size::new(1380.0, 900.0),
            app.view(),
        );
        sim.click(iced_test::selector::id("settings-smart-quotes"))
            .expect("settings-smart-quotes checkbox must render in Writing tab");
        let msgs: Vec<Message> = sim.into_messages().collect();
        for m in msgs {
            let _ = app.update(m);
        }
    }
    let _ = app.update(Message::CloseSettings);
    assert!(!app.settings.writing.smart_quotes);

    // Then newly typed quotes and dashes stay straight ASCII, and the setting persists on relaunch.
    for ch in " \"raw\" -- ---".chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
    }
    assert!(
        app.inspect_ui_state().active_doc_blocks[0]
            .1
            .ends_with(" \"raw\" -- ---")
    );

    let (relaunched, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![doc_path],
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    assert!(!relaunched.settings.writing.smart_quotes);
}

#[test]
fn integration_settings_skip_empty_defaults_and_sanitize_order() {
    let default_json = serde_json::to_string(&AppSettings::default()).expect("serialize default");
    assert!(
        !default_json.contains("default_publish_publications"),
        "empty default_publish_publications must be skipped in JSON: {default_json}"
    );
    assert!(default_json.contains("\"local_firefox_archive_enabled\":false"));
    assert!(default_json.contains("\"local_chrome_archive_enabled\":false"));
    assert!(default_json.contains("\"firefox_sync_enabled\":true"));
    assert!(default_json.contains("\"atproto_publishing_enabled\":true"));
    assert!(default_json.contains("\"substack_publishing_enabled\":true"));
    assert!(default_json.contains("\"auto_check_updates\":true"));
    assert!(
        !default_json.contains("skipped_update_version"),
        "unset skipped_update_version must be omitted in JSON: {default_json}"
    );

    let dir = tempdir().expect("tempdir");
    let legacy_path = dir.path().join("legacy.json");
    fs::write(&legacy_path, r#"{"theme":"DarkInk"}"#).expect("write legacy");
    let loaded = AppSettings::load_from_path(&legacy_path);
    assert_eq!(loaded.integrations, IntegrationSettings::default());
    assert!(!loaded.integrations.local_firefox_archive_enabled);
    assert!(!loaded.integrations.local_chrome_archive_enabled);
    assert!(loaded.integrations.updates.auto_check_updates);

    let dirty = AppSettings {
        integrations: IntegrationSettings {
            local_firefox_archive_enabled: true,
            local_chrome_archive_enabled: true,
            firefox_sync_enabled: true,
            publishing: folio_ui::PublishIntegrationSettings {
                atproto_publishing_enabled: false,
                substack_publishing_enabled: false,
            },
            updates: folio_ui::UpdateSettings {
                auto_check_updates: true,
                skipped_update_version: Some("   ".into()),
            },
            default_publish_publications: vec![
                "  ".into(),
                " at://did:plc:a/site.standard.publication/one ".into(),
                "substack:https://alice.substack.com".into(),
                "at://did:plc:a/site.standard.publication/two".into(),
                "at://did:plc:a/site.standard.publication/one".into(),
                "substack:https://alice.substack.com".into(),
                "".into(),
            ],
        },
        ..AppSettings::default()
    }
    .sanitized();
    assert_eq!(
        dirty.integrations.updates.skipped_update_version,
        None,
        "blank skipped_update_version must sanitize to None"
    );
    assert_eq!(
        dirty.integrations.default_publish_publications,
        vec![
            "at://did:plc:a/site.standard.publication/one".to_owned(),
            "substack:https://alice.substack.com".to_owned(),
            "at://did:plc:a/site.standard.publication/two".to_owned(),
        ]
    );
}

mod integration_settings_pbt {
    use super::*;
    use folio_integrations::atproto::{PathPattern, PublicationFormat, ScannedPublication};
    use folio_ui::app::resolve_initial_checked_publications;
    use proptest::prelude::*;
    use std::collections::HashSet;

    fn mk_pub(uri: &str) -> ScannedPublication {
        ScannedPublication {
            at_uri: uri.to_owned(),
            rkey: uri.rsplit('/').next().unwrap_or("r").to_owned(),
            name: uri.to_owned(),
            url: "https://example.com".to_owned(),
            description: None,
            detected_format: PublicationFormat::Leaflet,
            format_inferred_by_fallback: false,
            path_pattern: PathPattern::RkeyOnly,
            icon_bytes: None,
            format_override: None,
        }
    }

    #[test]
    fn integration_paths_isolate_temp_settings_and_fall_back_to_defaults() {
        use folio_integrations::atproto::{AtprotoAccountSession, AtprotoClientConfig};
        use folio_integrations::firefox_sync::FirefoxSyncCredentials;
        use folio_ui::app::{
            resolve_atproto_account_path, resolve_atproto_client_config, resolve_firefox_sync_path,
        };

        let dir = tempdir().expect("tempdir");
        let isolated = dir.path().join("settings.json");

        assert_eq!(
            resolve_firefox_sync_path(Some(&isolated)),
            Some(dir.path().join("firefox_sync.json"))
        );
        assert_eq!(
            resolve_firefox_sync_path(None),
            FirefoxSyncCredentials::default_path()
        );
        assert_eq!(
            resolve_firefox_sync_path(folio_ui::settings::default_settings_path().as_deref()),
            FirefoxSyncCredentials::default_path()
        );

        assert_eq!(
            resolve_atproto_account_path(Some(&isolated)),
            Some(dir.path().join("atproto_account.json"))
        );
        assert_eq!(
            resolve_atproto_account_path(None),
            AtprotoAccountSession::default_path()
        );

        let override_cfg = AtprotoClientConfig {
            plc_directory_url: "http://127.0.0.1:41234".into(),
            public_api_url: "http://127.0.0.1:41235".into(),
            ..AtprotoClientConfig::default()
        };
        assert_eq!(
            resolve_atproto_client_config(Some(&override_cfg)),
            override_cfg
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        #[test]
        fn pbt_integration_settings_sanitized_and_initial_checked_publications(
            raw_defaults in prop::collection::vec(
                prop_oneof![
                    Just("".to_owned()),
                    Just("   ".to_owned()),
                    Just("at://did:plc:x/site.standard.publication/a".to_owned()),
                    Just(" at://did:plc:x/site.standard.publication/a ".to_owned()),
                    Just("at://did:plc:x/site.standard.publication/b".to_owned()),
                    Just("at://did:plc:x/site.standard.publication/c".to_owned()),
                    Just("at://did:plc:x/site.standard.publication/stale".to_owned()),
                ],
                0..8
            ),
            pub_mask in 0u8..8u8,
        ) {
            let cfg = IntegrationSettings {
                local_firefox_archive_enabled: true,
                local_chrome_archive_enabled: false,
                firefox_sync_enabled: true,
                publishing: folio_ui::PublishIntegrationSettings {
                    atproto_publishing_enabled: true,
                    substack_publishing_enabled: true,
                },
                updates: folio_ui::UpdateSettings::default(),
                default_publish_publications: raw_defaults.clone(),
            };
            let cleaned = cfg.clone().sanitized();
            prop_assert_eq!(cleaned.clone().sanitized(), cleaned.clone());
            let mut seen = HashSet::new();
            let mut expected_clean = Vec::new();
            for s in &raw_defaults {
                let t = s.trim();
                if !t.is_empty() && seen.insert(t.to_owned()) {
                    expected_clean.push(t.to_owned());
                }
            }
            prop_assert_eq!(&cleaned.default_publish_publications, &expected_clean);

            let candidates = [
                "at://did:plc:x/site.standard.publication/a",
                "at://did:plc:x/site.standard.publication/b",
                "at://did:plc:x/site.standard.publication/c",
            ];
            let pubs: Vec<ScannedPublication> = candidates
                .iter()
                .enumerate()
                .filter(|(i, _)| (pub_mask & (1 << i)) != 0)
                .map(|(_, u)| mk_pub(u))
                .collect();

            let checked = resolve_initial_checked_publications(
                &pubs,
                &cleaned.default_publish_publications,
            );
            let all_uris: HashSet<String> = pubs.iter().map(|p| p.at_uri.clone()).collect();
            let intersection: HashSet<String> = cleaned
                .default_publish_publications
                .iter()
                .filter(|u| all_uris.contains(*u))
                .cloned()
                .collect();
            let expected = if intersection.is_empty() {
                all_uris
            } else {
                intersection
            };
            prop_assert_eq!(checked, expected);
        }
    }
}

#[test]
fn settings_files_without_hide_status_bar_in_focus_key_default_to_hiding_it() {
    let dir = tempdir().expect("tempdir");
    let old = dir.path().join("old.json");
    fs::write(&old, r#"{"show_status_bar":true}"#).expect("write");
    let loaded = AppSettings::load_from_path(&old);
    assert!(loaded.focus_chrome.hide_status_bar_in_focus);

    let explicit = dir.path().join("explicit.json");
    fs::write(&explicit, r#"{"hide_status_bar_in_focus":false}"#).expect("write");
    assert!(!AppSettings::load_from_path(&explicit).focus_chrome.hide_status_bar_in_focus);
}

#[test]
fn legacy_fixed_theme_json_deserializes_cleanly_and_stays_fixed_across_os_flips() {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("essay.md");
    fs::write(&doc_path, "Legacy theme check.\n").expect("write essay");
    let fonts = FontLibrary::load_default();

    for (raw_name, expected_pref, expected_paper) in [
        ("PaperLight", ThemePreference::PaperLight, PaperTheme::PaperLight),
        ("WarmSepia", ThemePreference::WarmSepia, PaperTheme::WarmSepia),
        ("DarkInk", ThemePreference::DarkInk, PaperTheme::DarkInk),
        ("OledBlack", ThemePreference::OledBlack, PaperTheme::OledBlack),
    ] {
        let settings_path = dir.path().join(format!("{raw_name}.json"));
        fs::write(&settings_path, format!(r#"{{"theme":"{raw_name}"}}"#)).expect("write legacy");
        let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
            fonts: fonts.clone(),
            spell_dict: Arc::new(SpellDictionary::empty()),
            personal_dict: PersonalDictionary::default(),
            cli_paths: vec![doc_path.clone()],
            settings_path: Some(settings_path),
            citations_db_path: None,
            enable_firefox_watcher: false,
            load_sync_creds: false,
        });
        assert_eq!(app.settings.theme, expected_pref);
        assert_eq!(app.active_theme(), expected_paper);
        let _ = app.update(Message::SystemAppearanceChanged(SystemAppearance::Dark));
        assert_eq!(app.active_theme(), expected_paper);
        let _ = app.update(Message::SystemAppearanceChanged(SystemAppearance::Light));
        assert_eq!(app.active_theme(), expected_paper);
    }
}

mod theme_preference_specs {
    use super::*;
    use proptest::prelude::*;

    fn independent_resolve(pref: ThemePreference, sys: SystemAppearance) -> PaperTheme {
        match (pref, sys) {
            (ThemePreference::SystemDark, SystemAppearance::Light) => PaperTheme::PaperLight,
            (ThemePreference::SystemDark, SystemAppearance::Dark) => PaperTheme::DarkInk,
            (ThemePreference::SystemOled, SystemAppearance::Light) => PaperTheme::PaperLight,
            (ThemePreference::SystemOled, SystemAppearance::Dark) => PaperTheme::OledBlack,
            (ThemePreference::PaperLight, _) => PaperTheme::PaperLight,
            (ThemePreference::WarmSepia, _) => PaperTheme::WarmSepia,
            (ThemePreference::DarkInk, _) => PaperTheme::DarkInk,
            (ThemePreference::OledBlack, _) => PaperTheme::OledBlack,
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn pbt_theme_preference_resolve_and_serde_round_trip(
            pref_idx in 0usize..6,
            dark in any::<bool>(),
            legacy_idx in 0usize..4,
        ) {
            let pref = ThemePreference::all()[pref_idx];
            let appearance = if dark {
                SystemAppearance::Dark
            } else {
                SystemAppearance::Light
            };
            prop_assert_eq!(pref.resolve(appearance), independent_resolve(pref, appearance));
            prop_assert_eq!(
                pref.follows_system(),
                pref.resolve(SystemAppearance::Light) != pref.resolve(SystemAppearance::Dark)
            );
            let encoded = serde_json::to_string(&pref).expect("serialize ThemePreference");
            let decoded: ThemePreference =
                serde_json::from_str(&encoded).expect("deserialize ThemePreference");
            prop_assert_eq!(decoded, pref);

            let legacy_paper = PaperTheme::all()[legacy_idx];
            let legacy_json = serde_json::to_string(&legacy_paper).expect("serialize PaperTheme");
            let migrated: ThemePreference =
                serde_json::from_str(&legacy_json).expect("deserialize legacy PaperTheme");
            prop_assert_eq!(migrated, ThemePreference::from(legacy_paper));
            prop_assert_eq!(migrated.resolve(SystemAppearance::Light), legacy_paper);
            prop_assert_eq!(migrated.resolve(SystemAppearance::Dark), legacy_paper);
        }
    }
}
