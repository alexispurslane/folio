use folio_core::BlockType;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    BLOCK_EXPORT_DROPDOWN_ID, BLOCK_EXPORT_TRIGGER_ID, BibExportFormat, BlockExportAction,
    BlockExportKind, FolioBootConfig, Message, TableExportFormat,
};
use folio_ui::{DocumentSignal, FolioApp, VisibleBlockRect};
use iced::Size;
use iced_test::{Simulator, selector};
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn boot_with_markdown(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("export_test.md");
    std::fs::write(&path, md).expect("write md");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (dir, app)
}

#[test]
fn hovering_table_shows_export_trigger_that_turns_into_csv_and_excel_dropdown_and_writes_files() {
    let (dir, mut app) = boot_with_markdown("| City | Pop |\n| --- | --- |\n| Kyoto | 1465000 |\n");
    let pane_id = app.inspect_ui_state().focused_pane;

    let table_rect = VisibleBlockRect {
        block_idx: 0,
        block_type: BlockType::Table,
        x: 200.0,
        y: 80.0,
        width: 640.0,
        height: 120.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: 80.0,
    };
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane_id.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(table_rect)),
        pointer_window_y: 0.0,
    }));

    // 1. Trigger appears in upper-right when hovering the Table block.
    let mut open_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_EXPORT_TRIGGER_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_EXPORT_DROPDOWN_ID)).is_err());
        let _ = sim.click(selector::id(BLOCK_EXPORT_TRIGGER_ID));
        open_msgs.extend(sim.into_messages());
    }
    assert!(
        open_msgs
            .iter()
            .any(|m| matches!(m, Message::BlockExport(BlockExportAction::Open { kind: BlockExportKind::Table, .. }))),
        "clicking Export trigger must emit BlockExportAction::Open for Table, got {open_msgs:?}"
    );
    for m in open_msgs {
        let _ = app.update(m);
    }

    // 2. Trigger has turned into the dropdown showing CSV and Excel options.
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_EXPORT_DROPDOWN_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_EXPORT_TRIGGER_ID)).is_err());
        assert!(sim.find("Save as CSV (.csv)").is_ok());
        assert!(sim.find("Save as Excel (.xlsx)").is_ok());
    }

    // 3. Headless save writes valid CSV and XLSX files.
    let csv_path = dir.path().join("cities.csv");
    app.export_table_block_to_path(pane_id, 0, TableExportFormat::Csv, &csv_path)
        .expect("csv export");
    let csv_text = std::fs::read_to_string(&csv_path).expect("read csv");
    assert_eq!(csv_text, "City,Pop\r\nKyoto,1465000\r\n");

    let xlsx_path = dir.path().join("cities.xlsx");
    app.export_table_block_to_path(pane_id, 0, TableExportFormat::Xlsx, &xlsx_path)
        .expect("xlsx export");
    let xlsx_bytes = std::fs::read(&xlsx_path).expect("read xlsx");
    assert_eq!(&xlsx_bytes[..4], &[0x50, 0x4b, 0x03, 0x04]);

    // 4. Escape dismisses the open dropdown cleanly.
    let _ = app.update(Message::DismissOverlay);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_EXPORT_DROPDOWN_ID)).is_err());
    }
}

#[test]
fn hovering_bibliography_shows_export_dropdown_with_all_supported_formats_and_writes_files() {
    let (dir, mut app) = boot_with_markdown("Essay body.\n");
    let pane_id = app.inspect_ui_state().focused_pane;
    // Append a bibliography block directly into the open document to exercise hover & export.
    app.append_bibliography_entry_in_active_pane(
        "bringhurst_2004",
        "Bringhurst, Robert. The Elements of Typographic Style. 2004.",
    );

    let bib_rect = VisibleBlockRect {
        block_idx: 1,
        block_type: BlockType::BibliographyEntry,
        x: 200.0,
        y: 220.0,
        width: 640.0,
        height: 44.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: 220.0,
    };
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane_id.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(bib_rect)),
        pointer_window_y: 0.0,
    }));

    let mut open_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_EXPORT_TRIGGER_ID)).is_ok());
        // Bibliography blocks must NOT show a `+` insert bar when hovered.
        assert!(sim.find("+").is_err());
        let _ = sim.click(selector::id(BLOCK_EXPORT_TRIGGER_ID));
        open_msgs.extend(sim.into_messages());
    }
    for m in open_msgs {
        let _ = app.update(m);
    }

    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_EXPORT_DROPDOWN_ID)).is_ok());
        for label in [
            "BibTeX (.bib)",
            "CSL-JSON (.json)",
            "Hayagriva YAML (.yaml)",
            "Markdown (.md)",
            "HTML (.html)",
            "Plain Text (.txt)",
        ] {
            assert!(sim.find(label).is_ok(), "missing bibliography format {label}");
        }
    }

    for (fmt, ext) in [
        (BibExportFormat::Bibtex, "bib"),
        (BibExportFormat::CslJson, "json"),
        (BibExportFormat::HayagrivaYaml, "yaml"),
        (BibExportFormat::Markdown, "md"),
        (BibExportFormat::Html, "html"),
        (BibExportFormat::PlainText, "txt"),
    ] {
        let out = dir.path().join(format!("refs.{ext}"));
        app.export_bibliography_to_path(pane_id, fmt, &out)
            .expect("bib export");
        assert!(out.exists(), "expected {out:?} to be written");
    }
}

#[test]
fn table_export_trigger_clears_raw_edit_badge_and_blocks_click_fallthrough() {
    use folio_core::DocPos;

    let (_dir, mut app) = boot_with_markdown(
        "Intro paragraph.\n\n| City | Pop |\n| --- | --- |\n| Kyoto | 1465000 |\n",
    );
    let pane_id = app.inspect_ui_state().focused_pane;
    let table_rect = VisibleBlockRect {
        block_idx: 1,
        block_type: BlockType::Table,
        x: 200.0,
        y: 120.0,
        width: 640.0,
        height: 120.0,
        content_indent_x: 0.0,
        content_top_pad_y: 0.0,
        grip_y: 120.0,
    };

    // 1. Rendered table (cursor on block 0): measure trigger X and confirm clicking it
    //    opens the export dropdown without leaking Focus/edit into DocumentWidget.
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane_id.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(table_rect)),
        pointer_window_y: 0.0,
    }));
    let rendered_x;
    let mut click_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let bounds = sim
            .find(selector::id(BLOCK_EXPORT_TRIGGER_ID))
            .expect("rendered trigger")
            .visible_bounds()
            .expect("rendered trigger bounds");
        rendered_x = bounds.x;
        let _ = sim.click(selector::id(BLOCK_EXPORT_TRIGGER_ID));
        click_msgs.extend(sim.into_messages());
    }
    assert!(
        click_msgs.iter().any(|m| matches!(
            m,
            Message::BlockExport(BlockExportAction::Open {
                kind: BlockExportKind::Table,
                ..
            })
        )),
        "clicking Export trigger must open dropdown, got {click_msgs:?}"
    );
    assert!(
        !click_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::Focused { .. }))),
        "clicking Export trigger must not leak through to DocumentWidget, got {click_msgs:?}"
    );

    // 2. Active raw-edit table (cursor on block 1): Export trigger shifts left to clear
    //    the upper-right "Table" badge cleanly.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let raw_edit_x;
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        raw_edit_x = sim
            .find(selector::id(BLOCK_EXPORT_TRIGGER_ID))
            .expect("raw-edit trigger")
            .visible_bounds()
            .expect("raw-edit trigger bounds")
            .x;
    }
    assert!(
        rendered_x - raw_edit_x >= 48.0,
        "when Table is in raw-edit mode, Export trigger must shift left to clear the Table badge (rendered_x={rendered_x}, raw_edit_x={raw_edit_x})"
    );
}
