//! Level 1 scenario for edit-stable reflow in the running app: while the user types at the end
//! of a long justified paragraph, no glyph on a line above the caret line moves.

use folio_core::{DocPos, Key, KeyStroke, Modifiers};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::FolioApp;
use folio_ui::app::{FolioBootConfig, Message};
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn boot_app_with_text(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, md).expect("write fixture");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (dir, app)
}

/// Physical `(x, y, height)` of every glyph quad in the focused pane's frame.
fn glyphs(app: &FolioApp) -> Vec<(f32, f32, f32)> {
    let pane = app.workspace.focused_pane;
    let frame = app.render_pane_frame(pane, 1100.0, 900.0).expect("frame");
    frame
        .quads
        .iter()
        .filter(|q| matches!(q.kind, 1 | 2))
        .map(|q| (q.pos_size[0], q.pos_size[1], q.pos_size[3]))
        .collect()
}

/// Bit patterns of the `[x, y]` positions of glyphs lying wholly above `y_limit`, sorted.
fn above(glyphs: &[(f32, f32, f32)], y_limit: f32) -> Vec<[u32; 2]> {
    let mut out: Vec<[u32; 2]> = glyphs
        .iter()
        .filter(|(_, y, h)| y + h <= y_limit)
        .map(|(x, y, _)| [x.to_bits(), y.to_bits()])
        .collect();
    out.sort_unstable();
    out
}

fn caret_top(app: &FolioApp) -> f32 {
    let pane = app.workspace.focused_pane;
    app.render_pane_frame(pane, 1100.0, 900.0)
        .expect("frame")
        .caret_viewport_rect
        .y
}

const OPENING: &str = "It was the best of times, it was the worst of times, it was the age of \
wisdom, it was the age of foolishness, it was the epoch of belief, it was the epoch of";
const TYPED: &str = " incredulity, it was the season of Light, it was the season of Darkness, it was \
the spring of hope, it was the winter of despair, we had everything before us";

#[test]
fn typing_at_the_end_of_a_justified_paragraph_never_moves_glyphs_above_the_caret_line() {
    // Given a justified paragraph with the caret at its end and spellcheck off
    let (_dir, mut app) = boot_app_with_text(OPENING);
    let _ = app.update(Message::SetSpellcheck(false));
    app.set_active_cursor_and_mark(DocPos::new(0, OPENING.len()), None);
    let mut before_top = caret_top(&app);
    let mut before = glyphs(&app);

    // When the user types the rest of the paragraph one key at a time
    for ch in TYPED.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
        let top = caret_top(&app);
        // Then every glyph that was above the old caret line is exactly where it was
        let limit = before_top.min(top);
        let now = glyphs(&app);
        assert_eq!(
            above(&before, limit),
            above(&now, limit),
            "glyphs above the caret line moved after typing {ch:?}"
        );
        before_top = top;
        before = now;
    }
}
