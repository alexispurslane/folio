//! Level 1 BDD scenario specs and Level 2 stateless PBTs for Story #23:
//! platform surrounding-text IME bridge (`SurroundingEdit` -> `FolioApp` and `SurroundingText`
//! sync), hardware/platform Back navigation, theme background hex & darkness sync, in-memory/VFS
//! file open/save/export flows, and WebGL2 glyph atlas dimension clamping.

use folio_core::vfs::WasmVfs;
use folio_core::{BlockType, DocPos, build_zip_archive};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{AtlasDirtyRegion, FontLibrary};
use folio_ui::app::{FolioBootConfig, LeftDrawer, Message, RightDrawer};
use folio_ui::doc_widget::DocumentSignal;
use folio_ui::platform::{WASM_FILES_DIR, theme_background_spec, wasm_vfs_document_path};
use folio_ui::wgpu_doc::{clamp_atlas_dimensions, clip_dirty_region};
use folio_ui::{FolioApp, PaperTheme};
use iced_winit::platform_ime::{SurroundingEdit, SurroundingText};
use proptest::prelude::*;
use std::collections::HashSet;
use std::path::Path;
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

fn boot_app_with_text(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, md).expect("write fixture");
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

fn naive_replace_chars(
    text: &str,
    sel_bytes: std::ops::Range<usize>,
    delete_before_chars: usize,
    delete_after_chars: usize,
    replacement: &str,
) -> String {
    let lo = sel_bytes.start.min(sel_bytes.end);
    let hi = sel_bytes.start.max(sel_bytes.end);
    let before: Vec<char> = text[..lo].chars().collect();
    let after: Vec<char> = text[hi..].chars().collect();
    let keep_before = before.len().saturating_sub(delete_before_chars);
    let skip_after = delete_after_chars.min(after.len());
    let mut out: String = before[..keep_before].iter().collect();
    out.push_str(replacement);
    for ch in &after[skip_after..] {
        out.push(*ch);
    }
    out
}

fn arb_unicode_piece() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("a"),
        Just(" "),
        Just("teh"),
        Just("the"),
        Just("é"),
        Just("日"),
        Just("本"),
        Just("🚀"),
        Just("😀"),
        Just("👨‍👩‍👧‍👦"),
    ]
}

fn arb_unicode_line(max_pieces: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(arb_unicode_piece(), 1..=max_pieces).prop_map(|v| v.concat())
}

// --- Level 1 BDD Scenario Specs ---

#[test]
fn surrounding_edits_apply_autocorrect_block_split_and_block_merge_through_folio_app() {
    // Given an active editor focused on a paragraph containing a typo
    let (_dir, mut app) = boot_app_with_text("Hello teh world");
    app.set_active_cursor_and_mark(DocPos::new(0, "Hello teh".len()), None);

    // When a mobile keyboard commits an autocorrect SurroundingEdit::Replace ("teh" -> "the")
    let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::Replace {
        delete_before_chars: 2,
        delete_after_chars: 0,
        text: "he".into(),
    }]);

    // Then the paragraph updates cleanly and marks the document dirty
    let snap = app.inspect_ui_state();
    assert_eq!(snap.active_doc_blocks, vec![(BlockType::Text, "Hello the world".into())]);
    assert!(snap.active_doc_dirty);

    // When the soft keyboard emits InsertBlockBreak at the caret ("Hello the| world")
    let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::InsertBlockBreak]);
    let after_split = app.inspect_ui_state();
    assert_eq!(
        after_split.active_doc_blocks,
        vec![
            (BlockType::Text, "Hello the".into()),
            (BlockType::Text, " world".into()),
        ]
    );
    let (cur_after_split, _) = app.active_tab_cursor_and_mark().expect("active tab");
    assert_eq!(cur_after_split, DocPos::new(1, 0));

    // When the soft keyboard deletes the leading sentinel at block 1 offset 0 (MergePreviousBlock)
    let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::MergePreviousBlock]);
    let after_merge = app.inspect_ui_state();
    assert_eq!(
        after_merge.active_doc_blocks,
        vec![(BlockType::Text, "Hello the world".into())]
    );

    // And when a keyboard-blocking modal (Settings) is open, stray surrounding edits do not mutate the doc
    let _ = app.update(Message::ToggleSettings);
    let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::Replace {
        delete_before_chars: 0,
        delete_after_chars: 0,
        text: "STRAY".into(),
    }]);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Hello the world".into())]
    );
}

#[test]
fn platform_surrounding_text_syncs_with_editor_focus_and_clears_for_modals_and_chrome_inputs() {
    // Given a two-block document with multibyte emoji focused on the second block
    let (_dir, mut app) = boot_app_with_text("First block\n\nHi 🚀 world");
    let caret_byte = "Hi 🚀".len();
    app.set_active_cursor_and_mark(DocPos::new(1, caret_byte), Some(DocPos::new(1, 0)));

    // Then platform_surrounding_text mirrors the focused block with exact UTF-16 offsets
    let expected_u16 = "Hi 🚀".encode_utf16().count(); // 'H'(1) + 'i'(1) + ' '(1) + '🚀'(2) = 5
    assert_eq!(
        app.platform_surrounding_text(),
        Some(SurroundingText {
            text: "Hi 🚀 world".into(),
            cursor_utf16: expected_u16,
            anchor_utf16: 0,
            has_previous_block: true,
        })
    );

    // When Settings opens (keyboard-blocking modal), surrounding text clears to None
    let _ = app.update(Message::ToggleSettings);
    assert_eq!(app.platform_surrounding_text(), None);

    // When Settings closes, editor focus and surrounding text resume
    let _ = app.update(Message::CloseSettings);
    assert!(app.platform_surrounding_text().is_some());

    // When the left Search drawer opens and focuses its search input, surrounding text clears to None
    let _ = app.update(Message::OpenSearchPanel { replace: false });
    assert_eq!(app.platform_surrounding_text(), None);

    // When the editor regains focus via DocumentSignal::Focused, surrounding text resumes
    let pane_id = app.workspace.focused_pane.0;
    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id }));
    assert!(app.platform_surrounding_text().is_some());

    // When the File menu opens, surrounding text clears to None
    let _ = app.update(Message::ToggleFileMenu);
    assert_eq!(app.platform_surrounding_text(), None);
}

#[test]
fn platform_back_navigation_dismisses_modal_first_then_drawers_then_returns_false() {
    // Given an app with both sidebar drawers open AND Settings modal open
    let (_dir, mut app) = boot_app_with_text("# Chapter One\n\nBody text.");
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
    let _ = app.update(Message::ToggleSettings);
    assert!(app.has_platform_back_target());

    // When Back is pressed once, Settings modal closes while sidebar drawers remain open
    assert!(app.handle_platform_back_request());
    let snap1 = app.inspect_ui_state();
    assert!(!snap1.overlays.settings_open);
    assert!(snap1.panels.outline_open);
    assert!(snap1.panels.right_panel_open);
    assert!(app.has_platform_back_target());

    // When Back is pressed again, an open sidebar drawer closes
    assert!(app.handle_platform_back_request());
    let snap2 = app.inspect_ui_state();
    let open_drawers_after_2 =
        usize::from(snap2.panels.outline_open) + usize::from(snap2.panels.right_panel_open);
    assert_eq!(open_drawers_after_2, 1);
    assert!(app.has_platform_back_target());

    // When Back is pressed again, the remaining sidebar drawer closes
    assert!(app.handle_platform_back_request());
    let snap3 = app.inspect_ui_state();
    assert!(!snap3.panels.outline_open);
    assert!(!snap3.panels.right_panel_open);
    assert!(!app.has_platform_back_target());

    // When Back is pressed with nothing dismissible open, it returns false so the host can exit
    assert!(!app.handle_platform_back_request());
}

#[test]
fn theme_background_spec_covers_all_four_themes_with_exact_hex_and_darkness() {
    let mut seen_hex = HashSet::new();
    for theme in PaperTheme::all() {
        let (hex, is_dark) = theme_background_spec(theme);
        assert_eq!(hex.len(), 7, "hex for {theme:?} must be #RRGGBB, got {hex}");
        assert!(hex.starts_with('#'));
        assert!(
            hex[1..].bytes().all(|b| b.is_ascii_hexdigit()),
            "hex for {theme:?} must contain valid hex digits, got {hex}"
        );
        assert!(seen_hex.insert(hex.clone()), "duplicate hex {hex} for {theme:?}");
        match theme {
            PaperTheme::PaperLight | PaperTheme::WarmSepia => assert!(!is_dark),
            PaperTheme::DarkInk => assert!(is_dark),
            PaperTheme::OledBlack => {
                assert!(is_dark);
                assert_eq!(hex, "#000000");
            }
        }
    }
}

#[test]
fn open_bytes_and_save_vfs_supports_markdown_fountain_fdx_fadein_and_in_memory_export() {
    let (_dir, mut app) = boot_app_with_text("Initial");
    let vfs = WasmVfs::new();

    // 1. Opening Markdown bytes stores the file at /folio/files/<name> and saves edits back to VFS
    let md_doc_id = app
        .open_bytes_as_document_in_vfs("essay.md", b"# Harbor Notes\n\nFirst draft.", &vfs)
        .expect("open markdown bytes");
    let expected_md_path = Path::new(WASM_FILES_DIR).join("essay.md");
    assert_eq!(
        vfs.read_to_string(&expected_md_path).expect("persisted in VFS"),
        "# Harbor Notes\n\nFirst draft."
    );
    let snap_md = app.inspect_ui_state();
    assert_eq!(snap_md.active_doc_id, Some(md_doc_id));
    assert_eq!(snap_md.active_doc_path.as_deref(), Some(expected_md_path.as_path()));
    assert!(!snap_md.active_doc_dirty);

    // Edit via surrounding IME and save back to VFS
    app.set_active_cursor_and_mark(DocPos::new(1, "First draft.".len()), None);
    let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::Replace {
        delete_before_chars: 0,
        delete_after_chars: 0,
        text: " Revised.".into(),
    }]);
    assert!(app.inspect_ui_state().active_doc_dirty);

    let (saved_path, saved_bytes) = app
        .save_active_document_to_vfs(&vfs)
        .expect("save markdown to VFS");
    assert_eq!(saved_path, expected_md_path);
    assert_eq!(
        vfs.read_bytes(&expected_md_path).expect("read saved bytes"),
        saved_bytes
    );
    let saved_str = String::from_utf8(saved_bytes).expect("utf8");
    assert!(saved_str.contains("First draft. Revised."));
    assert!(!app.inspect_ui_state().active_doc_dirty);

    // In-memory export serializes Markdown and HTML without touching host disk
    let (exp_name, exp_mime, exp_bytes) = app
        .serialize_active_document_export("html")
        .expect("serialize html export");
    assert_eq!(exp_name, "essay.html");
    assert!(exp_mime.contains("text/html"));
    assert!(String::from_utf8_lossy(&exp_bytes).contains("Harbor Notes"));

    // 2. Opening Fountain bytes imports screenplay blocks and saves to /folio/files/<title>.md
    let fountain_src = b"INT. HARBOR - NIGHT\n\nRain falls on the pier.\n\nMAYA\nStay close.\n";
    app.open_bytes_as_document_in_vfs("harbor.fountain", fountain_src, &vfs)
        .expect("open fountain");
    let snap_fountain = app.inspect_ui_state();
    assert_eq!(snap_fountain.active_doc_title.as_deref(), Some("harbor.md"));
    assert!(
        snap_fountain
            .active_doc_blocks
            .iter()
            .any(|(bt, txt)| *bt == BlockType::SceneHeading && txt.contains("HARBOR"))
    );
    let (fountain_saved_path, _) = app
        .save_active_document_to_vfs(&vfs)
        .expect("save imported fountain to VFS");
    assert_eq!(fountain_saved_path, Path::new(WASM_FILES_DIR).join("harbor.md"));
    assert!(vfs.exists(&fountain_saved_path));

    // 3. Opening Final Draft (.fdx) bytes imports screenplay blocks
    let fdx_src = br#"<?xml version="1.0" encoding="UTF-8"?>
<FinalDraft DocumentType="Script" Template="No" Version="5">
  <Content>
    <Paragraph Type="Scene Heading"><Text>EXT. ROOFTOP - DAWN</Text></Paragraph>
    <Paragraph Type="Action"><Text>Wind howls across the parapet.</Text></Paragraph>
  </Content>
</FinalDraft>"#;
    app.open_bytes_as_document_in_vfs("rooftop.fdx", fdx_src, &vfs)
        .expect("open fdx");
    assert!(
        app.inspect_ui_state()
            .active_doc_blocks
            .iter()
            .any(|(bt, txt)| *bt == BlockType::SceneHeading && txt.contains("ROOFTOP"))
    );

    // 4. Opening Fade In (.fadein ZIP archive with document.xml) imports screenplay blocks
    let osf_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<document type="Open Screenplay Format document" version="40">
  <paragraphs>
    <para><style basestylename="Scene Heading"/><text>INT. LIGHTHOUSE - DUSK</text></para>
    <para><style basestylename="Action"/><text>The beam sweeps the fog.</text></para>
  </paragraphs>
</document>"#;
    let fadein_zip = build_zip_archive(&[("document.xml", osf_xml.as_slice())]);
    app.open_bytes_as_document_in_vfs("beacon.fadein", &fadein_zip, &vfs)
        .expect("open fadein");
    assert!(
        app.inspect_ui_state()
            .active_doc_blocks
            .iter()
            .any(|(bt, txt)| *bt == BlockType::SceneHeading && txt.contains("LIGHTHOUSE"))
    );

    // 5. Specified error path: invalid UTF-8 bytes fail cleanly without changing active document
    let active_before_err = app.inspect_ui_state().active_doc_id;
    let err = app
        .open_bytes_as_document_in_vfs("broken.md", &[0xFF, 0xFE, 0x00], &vfs)
        .expect_err("invalid utf-8 must return Err");
    assert!(!err.is_empty());
    assert_eq!(app.inspect_ui_state().active_doc_id, active_before_err);
}

#[test]
fn webgl2_atlas_dimension_clamping_and_dirty_region_clipping_respect_device_limits() {
    assert_eq!(clamp_atlas_dimensions(4096, 4096, 2048), (2048, 2048));
    assert_eq!(clamp_atlas_dimensions(2048, 2048, 2048), (2048, 2048));
    assert_eq!(clamp_atlas_dimensions(0, 128, 2048), (1, 128));
    assert_eq!(
        clip_dirty_region(
            AtlasDirtyRegion {
                x: 1900,
                y: 1900,
                width: 300,
                height: 200,
            },
            2048,
            2048,
        ),
        Some(AtlasDirtyRegion {
            x: 1900,
            y: 1900,
            width: 148,
            height: 148,
        })
    );
    assert_eq!(
        clip_dirty_region(
            AtlasDirtyRegion {
                x: 2048,
                y: 10,
                width: 32,
                height: 32,
            },
            2048,
            2048,
        ),
        None
    );
}

// --- Level 2 Stateless Property-Based Tests ---

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn pbt_surrounding_text_sync_and_replace_match_naive_unicode_model(
        line in arb_unicode_line(10),
        replacement in prop::collection::vec(arb_unicode_piece(), 0..=4).prop_map(|v| v.concat()),
        raw_cur in 0usize..=64,
        raw_del_before in 0usize..=8,
        raw_del_after in 0usize..=8,
    ) {
        // Boot with an empty paragraph and insert `line` live so Markdown file parsing does not
        // strip leading/trailing spaces (e.g. `line = " "`) before we test surrounding-text sync.
        let (_dir, mut app) = boot_app_with_text("");
        let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::Replace {
            delete_before_chars: 0,
            delete_after_chars: 0,
            text: line.clone(),
        }]);
        let char_offsets: Vec<usize> = line
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(line.len()))
            .collect();
        let cur_byte = char_offsets[raw_cur % char_offsets.len()];
        app.set_active_cursor_and_mark(DocPos::new(0, cur_byte), None);

        // Verify platform_surrounding_text exact UTF-16 offset
        let sur = app
            .platform_surrounding_text()
            .expect("focused editor must expose surrounding text");
        prop_assert_eq!(&sur.text, &line);
        let expected_u16 = line[..cur_byte].encode_utf16().count();
        prop_assert_eq!(sur.cursor_utf16, expected_u16);
        prop_assert_eq!(sur.anchor_utf16, expected_u16);
        prop_assert!(!sur.has_previous_block);

        // Apply Replace edit and compare against independent naive char model
        let expected_text = naive_replace_chars(
            &line,
            cur_byte..cur_byte,
            raw_del_before,
            raw_del_after,
            &replacement,
        );
        let _ = app.apply_platform_surrounding_edits(vec![SurroundingEdit::Replace {
            delete_before_chars: raw_del_before,
            delete_after_chars: raw_del_after,
            text: replacement,
        }]);
        prop_assert_eq!(&app.inspect_ui_state().active_doc_blocks[0].1, &expected_text);

        // Split then merge round-trips block count and text cleanly
        let _ = app.apply_platform_surrounding_edits(vec![
            SurroundingEdit::InsertBlockBreak,
            SurroundingEdit::MergePreviousBlock,
        ]);
        let blocks = app.inspect_ui_state().active_doc_blocks;
        prop_assert_eq!(blocks.len(), 1);
        prop_assert_eq!(&blocks[0].1, &expected_text);
    }

    #[test]
    fn pbt_wasm_vfs_document_path_always_stays_inside_folio_files_dir(
        raw in "[\\x00-\\x7f/\\\\.a-zA-Z0-9 _-]{0,64}"
    ) {
        let path = wasm_vfs_document_path(&raw);
        let base = Path::new(WASM_FILES_DIR);
        prop_assert_eq!(path.parent(), Some(base));
        let leaf = path
            .file_name()
            .and_then(|n| n.to_str())
            .expect("valid UTF-8 leaf");
        prop_assert!(!leaf.is_empty());
        prop_assert_ne!(leaf, ".");
        prop_assert_ne!(leaf, "..");
        prop_assert!(!leaf.contains('/'));
        prop_assert!(!leaf.contains('\\'));
        prop_assert!(!leaf.chars().any(char::is_control));
    }

    #[test]
    fn pbt_atlas_clamping_and_dirty_clipping_always_stay_in_gpu_bounds(
        w in 0u32..=16384,
        h in 0u32..=16384,
        max_dim in 64u32..=8192,
        rx in 0u32..=16384,
        ry in 0u32..=16384,
        rw in 0u32..=4096,
        rh in 0u32..=4096,
    ) {
        let (cw, ch) = clamp_atlas_dimensions(w, h, max_dim);
        prop_assert!(cw >= 1 && cw <= max_dim);
        prop_assert!(ch >= 1 && ch <= max_dim);
        if let Some(clipped) = clip_dirty_region(
            AtlasDirtyRegion {
                x: rx,
                y: ry,
                width: rw,
                height: rh,
            },
            cw,
            ch,
        ) {
            prop_assert!(clipped.width > 0 && clipped.height > 0);
            prop_assert!(clipped.x + clipped.width <= cw);
            prop_assert!(clipped.y + clipped.height <= ch);
        }
    }
}
