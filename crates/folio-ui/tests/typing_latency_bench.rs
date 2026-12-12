//! Pure-Iced message-routing verification test and release-mode headless input latency benchmark
//! for `DocumentWidget`.
//!
//! Run pure-Iced message-routing test:
//! `cargo test -p folio-ui --test typing_latency_bench`
//!
//! Run release headless benchmark:
//! `cargo test --release -p folio-ui --test typing_latency_bench -- --ignored --nocapture --test-threads=1`

use folio_core::{BlockFlags, DocPos, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioApp, FolioBootConfig, LeftDrawer, Message, RightDrawer};
use folio_ui::doc_widget::{DocumentImeEvent, DocumentSignal};
use iced::keyboard::{self, key::Named};
use iced::{Event, Font, Point, Settings as IcedSettings, Size, mouse};
use iced_test::Simulator;
use iced_test::selector;
use iced_test::core::clipboard;
use iced_test::core::input_method;
use iced_test::core::renderer::Headless;
use iced_test::renderer::Renderer as HeadlessRenderer;
use iced_test::runtime::{UserInterface, user_interface};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once, OnceLock};
use std::time::{Duration, Instant};
use tempfile::tempdir;

const VIEWPORT_SIZE: Size = Size::new(1280.0, 800.0);
const WARMUP_EVENTS: usize = 20;
const MEASURED_EVENTS: usize = 200;
const BUDGET_60HZ_US: f64 = 16_666.666_7;
const BUDGET_120HZ_US: f64 = 8_333.333_3;
const BUDGET_240HZ_US: f64 = 4_166.666_7;
const BENCH_JSON_OUT: &str = "/home/alexis/.t3/userdata/providers/antigravity/ac0a3dfd6dddb20962cecff6ee5fe65e19d3923be20e52c5ab52ff877f7e4c32/antigravity-acp/brain/4fdc6403-89d8-49f6-b512-43e4d334597b/scratch/headless-typing-bench.json";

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

fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: invoked once before any `iced_test::Simulator` initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

fn key_press_char(ch: char, modifiers: keyboard::Modifiers) -> Event {
    let mut buf = [0u8; 4];
    let s = ch.encode_utf8(&mut buf);
    let key = keyboard::Key::Character(s.into());
    let text = (!modifiers.control() && !modifiers.alt() && !modifiers.logo()).then(|| s.into());
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text,
        repeat: false,
    })
}

fn key_press_named(named: Named, modifiers: keyboard::Modifiers) -> Event {
    let key = keyboard::Key::Named(named);
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text: None,
        repeat: false,
    })
}

fn char_key_event(ch: char) -> Event {
    if ch == ' ' {
        key_press_named(Named::Space, keyboard::Modifiers::empty())
    } else {
        key_press_char(ch, keyboard::Modifiers::empty())
    }
}

fn push_text_events(out: &mut Vec<Event>, text: &str) {
    for ch in text.chars() {
        out.push(char_key_event(ch));
    }
}

fn active_doc(app: &FolioApp) -> &folio_ui::app::OpenDocument {
    let tab = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab");
    app.documents.get(&tab.doc_id).expect("active document")
}

fn boot_app_with_file(path: &Path) -> FolioApp {
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path.to_path_buf()],
        settings_path: None,
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    app
}

#[derive(Debug, PartialEq)]
struct EditorSnapshot {
    doc_version: u64,
    cursor: DocPos,
    mark: Option<DocPos>,
    scroll_y: u64,
    ime_preedit: Option<String>,
}

fn capture_editor_snapshot(app: &FolioApp) -> EditorSnapshot {
    let tab_entry = app
        .workspace
        .active_tab_of(app.workspace.focused_pane)
        .expect("active tab");
    let tab_arc = app
        .tab_models
        .get(&tab_entry.tab_id)
        .expect("active tab model");
    let tab = tab_arc.lock().expect("lock tab");
    let doc_version = tab.doc.read(DocumentBuffer::version);
    EditorSnapshot {
        doc_version,
        cursor: tab.session.cursor,
        mark: tab.session.mark,
        scroll_y: tab.scroll_y.to_bits(),
        ime_preedit: tab.ime_preedit.clone(),
    }
}

fn simulate_only(app: &FolioApp, cursor_at: Option<Point>, events: Vec<Event>) -> Vec<Message> {
    ensure_cpu_simulator_backend();
    let mut sim = Simulator::with_size(IcedSettings::default(), VIEWPORT_SIZE, app.view());
    if let Some(pt) = cursor_at {
        sim.point_at(pt);
    }
    let _ = sim.simulate(events);
    sim.into_messages().collect()
}

fn simulate_checking_pure_read_only(
    app: &mut FolioApp,
    cursor_at: Option<Point>,
    events: Vec<Event>,
    label: &str,
) -> Vec<Message> {
    let before = capture_editor_snapshot(app);
    let msgs = simulate_only(app, cursor_at, events);
    let after_widget = capture_editor_snapshot(app);
    assert_eq!(
        before, after_widget,
        "{label}: DocumentWidget::update must be 100% pure read-only before app.update(msg)"
    );
    for msg in &msgs {
        let _ = app.update(msg.clone());
    }
    msgs
}

fn verify_keystroke_routing(app: &mut FolioApp) {
    let mut key_events = Vec::new();
    push_text_events(&mut key_events, "Hello world");
    key_events.push(key_press_named(Named::Enter, keyboard::Modifiers::empty()));
    push_text_events(&mut key_events, "second");
    key_events.push(key_press_named(
        Named::Backspace,
        keyboard::Modifiers::empty(),
    ));
    key_events.push(key_press_named(
        Named::ArrowLeft,
        keyboard::Modifiers::empty(),
    ));
    key_events.push(key_press_named(
        Named::ArrowRight,
        keyboard::Modifiers::empty(),
    ));
    push_text_events(&mut key_events, " [@kn");
    key_events.push(key_press_named(Named::Escape, keyboard::Modifiers::empty()));
    key_events.push(key_press_char('z', keyboard::Modifiers::CTRL));
    key_events.push(key_press_char('y', keyboard::Modifiers::CTRL));

    for (idx, ev) in key_events.into_iter().enumerate() {
        let is_escape = matches!(
            ev,
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(Named::Escape),
                ..
            })
        );
        let msgs = simulate_checking_pure_read_only(
            app,
            None,
            vec![ev],
            &format!("key_event[{idx}]"),
        );
        if is_escape {
            assert!(
                msgs.iter()
                    .any(|m| matches!(m, Message::DismissOverlay | Message::Document(_))),
                "Escape key_event[{idx}] must emit DismissOverlay or Message::Document, got {msgs:?}"
            );
        } else {
            assert!(
                msgs.iter().any(|m| matches!(m, Message::Document(_))),
                "key_event[{idx}] must emit Message::Document(...), got {msgs:?}"
            );
        }
    }
    let md_after_typing = active_doc(app).doc.read(DocumentBuffer::to_markdown);
    assert!(
        md_after_typing.contains("Hello world"),
        "expected typed text in document after app.update, got:\n{md_after_typing}"
    );
}

fn verify_pointer_and_wheel_routing(
    app: &mut FolioApp,
    block1_start: Point,
    block1_drag_end: Point,
) {
    let press_msgs = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))],
        "left_press_1",
    );
    assert!(
        press_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::LeftPressed { .. }))),
        "left press at {block1_start:?} must emit LeftPressed, got {press_msgs:?} (overlays={:?})",
        app.inspect_ui_state().overlays
    );
    let release_msgs = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        ))],
        "left_release_1",
    );
    assert!(
        release_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::LeftReleased { .. }))),
        "left release must emit LeftReleased, got {release_msgs:?}"
    );

    // Immediate second click at same point -> double-click word selection.
    let _ = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))],
        "double_click_press",
    );
    let _ = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        ))],
        "double_click_release",
    );
    let (dbl_cur, dbl_mark) = app
        .active_tab_cursor_and_mark()
        .expect("active tab cursor and mark");
    assert!(
        dbl_mark.is_some() && dbl_mark != Some(dbl_cur),
        "double-click must select a word via app.update (cursor={dbl_cur:?}, mark={dbl_mark:?})"
    );

    // Drag selection across block 1.
    let _ = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))],
        "drag_start",
    );
    let drag_msgs = simulate_checking_pure_read_only(
        app,
        Some(block1_drag_end),
        vec![Event::Mouse(mouse::Event::CursorMoved {
            position: block1_drag_end,
        })],
        "drag_move",
    );
    assert!(
        drag_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::PointerDragged { .. }))),
        "drag move must emit PointerDragged, got {drag_msgs:?}"
    );
    let _ = simulate_checking_pure_read_only(
        app,
        Some(block1_drag_end),
        vec![Event::Mouse(mouse::Event::ButtonReleased(
            mouse::Button::Left,
        ))],
        "drag_release",
    );

    // Right-click -> unchanged before app.update, context menu opened after app.update.
    let rclick_msgs = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Right,
        ))],
        "right_press",
    );
    assert!(
        rclick_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::RightPressed { .. }))),
        "right press must emit RightPressed, got {rclick_msgs:?}"
    );
    assert!(
        app.is_context_menu_open(),
        "right click must open context menu after app.update"
    );
    let _ = app.update(Message::DismissOverlay);

    // Wheel scroll -> scroll_y unchanged before app.update, scrolled after app.update.
    let before_scroll = capture_editor_snapshot(app).scroll_y;
    let wheel_msgs = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Lines { x: 0.0, y: -3.0 },
        })],
        "wheel_scroll",
    );
    assert!(
        wheel_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::WheelScrolled { .. }))),
        "wheel scroll must emit WheelScrolled, got {wheel_msgs:?}"
    );
    assert_ne!(
        before_scroll,
        capture_editor_snapshot(app).scroll_y,
        "wheel scroll must advance scroll_y after app.update"
    );
}

fn verify_ime_and_idle_hover_routing(app: &mut FolioApp, block1_start: Point) {
    let preedit_msgs = simulate_checking_pure_read_only(
        app,
        None,
        vec![Event::InputMethod(input_method::Event::Preedit(
            "nihon".to_owned(),
            None,
        ))],
        "ime_preedit",
    );
    assert!(
        preedit_msgs.iter().any(|m| matches!(
            m,
            Message::Document(DocumentSignal::Ime {
                event: DocumentImeEvent::Preedit(Some(s)),
                ..
            }) if s == "nihon"
        )),
        "IME preedit must emit DocumentSignal::Ime(Preedit), got {preedit_msgs:?}"
    );
    assert_eq!(
        capture_editor_snapshot(app).ime_preedit.as_deref(),
        Some("nihon")
    );

    let before_commit_ver = active_doc(app).doc.read(DocumentBuffer::version);
    let commit_msgs = simulate_checking_pure_read_only(
        app,
        None,
        vec![Event::InputMethod(input_method::Event::Commit(
            "日本".to_owned(),
        ))],
        "ime_commit",
    );
    assert!(
        commit_msgs.iter().any(|m| matches!(
            m,
            Message::Document(DocumentSignal::Ime {
                event: DocumentImeEvent::Commit(s),
                ..
            }) if s == "日本"
        )),
        "IME commit must emit DocumentSignal::Ime(Commit), got {commit_msgs:?}"
    );
    assert_eq!(capture_editor_snapshot(app).ime_preedit, None);
    assert!(
        active_doc(app).doc.read(DocumentBuffer::version) > before_commit_ver,
        "IME commit must advance document version after app.update"
    );
    assert!(
        active_doc(app)
            .doc
            .read(DocumentBuffer::to_markdown)
            .contains("日本"),
        "IME commit text must appear in document after app.update"
    );

    let pane = app.workspace.focused_pane;
    let _ = app.render_pane_frame(pane, VIEWPORT_SIZE.width, VIEWPORT_SIZE.height);
    let _ = simulate_checking_pure_read_only(
        app,
        Some(block1_start),
        vec![Event::Mouse(mouse::Event::CursorMoved {
            position: block1_start,
        })],
        "hover_enter",
    );
    let same_block_pt = Point::new(block1_start.x + 4.0, block1_start.y);
    let idle_msgs = simulate_checking_pure_read_only(
        app,
        Some(same_block_pt),
        vec![Event::Mouse(mouse::Event::CursorMoved {
            position: same_block_pt,
        })],
        "hover_idle_same_block",
    );
    assert!(
        idle_msgs.is_empty(),
        "idle hover within the same block must emit zero Messages, got {idle_msgs:?}"
    );
}

#[test]
fn document_widget_routes_all_input_mutations_through_messages() {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("pure_routing.md");
    let mut initial = String::from("# Pure Routing\n\nAlpha beta gamma delta epsilon.\n\n");
    for i in 0..40 {
        initial.push_str(&format!(
            "Paragraph {i} with enough lines of scholarly text to allow wheel scrolling down.\n\n"
        ));
    }
    fs::write(&doc_path, &initial).expect("write fixture");

    let mut app = boot_app_with_file(&doc_path);
    let pane = app.workspace.focused_pane;
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    ensure_cpu_simulator_backend();
    let canvas_bounds = {
        let mut sim = Simulator::with_size(IcedSettings::default(), VIEWPORT_SIZE, app.view());
        sim.find(selector::id(format!("workspace-pane-canvas-{}", pane.0)))
            .expect("canvas")
            .visible_bounds()
            .expect("canvas bounds")
    };
    let frame = app
        .render_pane_frame(pane, canvas_bounds.width, canvas_bounds.height)
        .expect("render pane frame");
    let block1 = frame
        .block_rects
        .iter()
        .find(|b| b.block_idx == 1)
        .copied()
        .expect("block 1 rendered");
    let block1_start = Point::new(
        canvas_bounds.x + block1.x + 12.0,
        canvas_bounds.y + block1.y + 10.0,
    );
    let block1_drag_end = Point::new(
        canvas_bounds.x + block1.x + 110.0,
        canvas_bounds.y + block1.y + 10.0,
    );

    verify_keystroke_routing(&mut app);
    let _ = app.update(Message::DismissOverlay);
    let frame = app
        .render_pane_frame(pane, canvas_bounds.width, canvas_bounds.height)
        .expect("render pane frame after typing");
    app.set_visible_blocks_for_tests(
        frame.block_rects.clone(),
        canvas_bounds.width,
        canvas_bounds.height,
    );
    verify_pointer_and_wheel_routing(&mut app, block1_start, block1_drag_end);
    let frame = app
        .render_pane_frame(pane, canvas_bounds.width, canvas_bounds.height)
        .expect("render pane frame after scroll");
    app.set_visible_blocks_for_tests(
        frame.block_rects,
        canvas_bounds.width,
        canvas_bounds.height,
    );
    verify_ime_and_idle_hover_routing(&mut app, block1_start);
}

// ---------------------------------------------------------------------------
// Release-mode headless latency benchmark (`#[ignore]`)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DocScale {
    Small10b,
    Medium500b,
    Large200k,
}

impl DocScale {
    const ALL: [Self; 3] = [Self::Small10b, Self::Medium500b, Self::Large200k];

    fn name(self) -> &'static str {
        match self {
            Self::Small10b => "small_10b",
            Self::Medium500b => "medium_500b",
            Self::Large200k => "large_200k",
        }
    }

    fn generate_markdown(self) -> String {
        match self {
            Self::Small10b => generate_manuscript(10, 25),
            Self::Medium500b => generate_manuscript(500, 30),
            Self::Large200k => generate_manuscript(3_200, 63),
        }
    }
}

#[derive(Clone, Copy)]
enum WorkspaceMode {
    Clean,
    Busy,
}

impl WorkspaceMode {
    const ALL: [Self; 2] = [Self::Clean, Self::Busy];

    fn name(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::Busy => "busy",
        }
    }
}

#[derive(Clone, Copy)]
enum WorkloadKind {
    TypingMixed,
    WheelScroll,
    PointerDrag,
}

impl WorkloadKind {
    const ALL: [Self; 3] = [Self::TypingMixed, Self::WheelScroll, Self::PointerDrag];

    fn name(self) -> &'static str {
        match self {
            Self::TypingMixed => "typing_mixed",
            Self::WheelScroll => "wheel_scroll",
            Self::PointerDrag => "pointer_drag",
        }
    }

    fn build_events(self, count: usize) -> (mouse::Cursor, Vec<Event>) {
        let mut out = Vec::with_capacity(count);
        match self {
            Self::TypingMixed => {
                let phrase: Vec<char> = "The quick brown fox jumps over the lazy dog. "
                    .chars()
                    .collect();
                let mut phrase_idx = 0usize;
                for i in 0..count {
                    if i > 0 && i % 15 == 0 {
                        out.push(key_press_named(
                            Named::Backspace,
                            keyboard::Modifiers::empty(),
                        ));
                    } else {
                        let ch = phrase[phrase_idx % phrase.len()];
                        phrase_idx += 1;
                        out.push(char_key_event(ch));
                    }
                }
                (mouse::Cursor::Unavailable, out)
            }
            Self::WheelScroll => {
                let pt = Point::new(400.0, 220.0);
                for i in 0..count {
                    let y = if (i / 40) % 2 == 0 { -2.0 } else { 2.0 };
                    out.push(Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Lines { x: 0.0, y },
                    }));
                }
                (mouse::Cursor::Available(pt), out)
            }
            Self::PointerDrag => {
                let start = Point::new(340.0, 160.0);
                out.push(Event::Mouse(mouse::Event::ButtonPressed(
                    mouse::Button::Left,
                )));
                for i in 1..count {
                    let x = 340.0 + ((i % 40) as f32) * 6.0;
                    out.push(Event::Mouse(mouse::Event::CursorMoved {
                        position: Point::new(x, 160.0),
                    }));
                }
                (mouse::Cursor::Available(start), out)
            }
        }
    }
}

fn generate_manuscript(target_blocks: usize, words_per_prose: usize) -> String {
    let base_sentence = [
        "The",
        "foundations",
        "of",
        "typographic",
        "craft",
        "rest",
        "on",
        "rhythm,",
        "proportion,",
        "and",
        "careful",
        "attention",
        "to",
        "every",
        "visible",
        "line",
        "measure",
        "across",
        "long",
        "manuscripts.",
    ];
    let mut out = String::with_capacity(target_blocks * words_per_prose * 7);
    out.push_str("# Manuscript Title\n\n");
    out.push_str("Foundations paragraph for active editing and input latency measurement.\n\n");

    for i in 2..target_blocks {
        if target_blocks >= 100 && i % 50 == 0 {
            out.push_str(&format!("## Section {}\n\n", i / 50));
        } else if target_blocks >= 100 && i % 29 == 0 {
            out.push_str("> Quoted reflection on foundations and clear scholarly prose.\n\n");
        } else if target_blocks >= 100 && i % 37 == 0 {
            out.push_str("- Structured list item noting foundations in chapter notes\n\n");
        } else if target_blocks >= 100 && i % 43 == 0 {
            out.push_str("```rust\nfn sample_metric(x: usize) -> usize { x + 1 }\n```\n\n");
        } else {
            for w in 0..words_per_prose {
                if w > 0 {
                    out.push(' ');
                }
                out.push_str(base_sentence[(i + w) % base_sentence.len()]);
            }
            out.push_str("\n\n");
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
struct Percentiles {
    p50_us: f64,
    p95_us: f64,
    p99_us: f64,
    p99_pct_60hz: f64,
    p99_pct_120hz: f64,
    p99_pct_240hz: f64,
}

#[derive(Debug, Clone, Serialize)]
struct StageP50s {
    widget_update_us: f64,
    app_update_us: f64,
    app_view_us: f64,
    diff_layout_us: f64,
    prepare_frame_us: f64,
}

#[derive(Debug, Clone, Serialize)]
struct CellReport {
    doc_scale: String,
    doc_blocks: usize,
    doc_words: usize,
    workspace: String,
    workload: String,
    measured_events: usize,
    total_messages: usize,
    messages_per_event: f64,
    stage_p50_us: StageP50s,
    cpu_overhead: Percentiles,
    total_frame_cpu: Percentiles,
}

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    warmup_events: usize,
    measured_events: usize,
    viewport_width: f32,
    viewport_height: f32,
    cells: Vec<CellReport>,
}

fn us(d: Duration) -> f64 {
    d.as_secs_f64() * 1_000_000.0
}

fn percentile(samples: &[f64], pct: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = (((sorted.len() - 1) as f64) * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn summarize_percentiles(samples: &[f64]) -> Percentiles {
    let p50_us = percentile(samples, 0.50);
    let p95_us = percentile(samples, 0.95);
    let p99_us = percentile(samples, 0.99);
    Percentiles {
        p50_us,
        p95_us,
        p99_us,
        p99_pct_60hz: (p99_us / BUDGET_60HZ_US) * 100.0,
        p99_pct_120hz: (p99_us / BUDGET_120HZ_US) * 100.0,
        p99_pct_240hz: (p99_us / BUDGET_240HZ_US) * 100.0,
    }
}

fn configure_workspace(app: &mut FolioApp, mode: WorkspaceMode) {
    match mode {
        WorkspaceMode::Clean => {
            if app.inspect_ui_state().panels.outline_open {
                let _ = app.update(Message::ToggleOutline);
            }
            if app.inspect_ui_state().panels.right_panel_open {
                let _ = app.update(Message::ToggleRightPanel);
            }
        }
        WorkspaceMode::Busy => {
            let pane = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: pane.0,
                command: folio_core::EditorCommand::SplitPaneRight,
            }));
            if !app.inspect_ui_state().panels.outline_open {
                let _ = app.update(Message::ToggleOutline);
            }
            let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
            let _ = app.update(Message::SearchQueryChanged("foundations".into()));
            app.flush_background_workers_sync();
            if !app.inspect_ui_state().panels.right_panel_open {
                let _ = app.update(Message::ToggleRightPanel);
            }
            let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
            let total = active_doc(app).doc.read(DocumentBuffer::block_count);
            for blk in (1..total.min(8)).step_by(2) {
                app.add_block_comment_in_active_pane(
                    blk,
                    BlockFlags::TODO,
                    "Verify phrasing and citation anchor before submission.",
                );
            }
            app.flush_background_workers_sync();
        }
    }
    let pane = app.workspace.focused_pane;
    app.set_active_cursor_and_mark(DocPos::new(1, 5), None);
    let _ = app.render_pane_frame(pane, VIEWPORT_SIZE.width, VIEWPORT_SIZE.height);
}

fn create_headless_renderer() -> HeadlessRenderer {
    let settings = IcedSettings::default();
    let default_font = match settings.default_font {
        Font::DEFAULT => Font::with_name("Fira Sans"),
        other => other,
    };
    iced_test::futures::futures::executor::block_on(HeadlessRenderer::new(
        default_font,
        settings.default_text_size,
        Some("tiny-skia"),
    ))
    .expect("create tiny-skia headless renderer")
}

struct EventSample {
    widget_update_us: f64,
    app_update_us: f64,
    app_view_us: f64,
    diff_layout_us: f64,
    prepare_frame_us: f64,
    msg_count: usize,
}

struct BenchCellSpec {
    scale: DocScale,
    workspace: WorkspaceMode,
    workload: WorkloadKind,
    warmup: usize,
}

fn run_measurement(
    app: &mut FolioApp,
    initial_cursor: mouse::Cursor,
    events: &[Event],
    spec: BenchCellSpec,
) -> CellReport {
    let warmup = spec.warmup;
    let d = active_doc(app);
    let (doc_blocks, doc_words) = (
        d.doc.read(DocumentBuffer::block_count),
        d.doc.read(DocumentBuffer::total_words),
    );
    let mut renderer = create_headless_renderer();
    let mut cache = user_interface::Cache::default();
    let mut messages: Vec<Message> = Vec::new();
    let pane = app.workspace.focused_pane;
    let mut cursor = initial_cursor;

    let mut samples: Vec<EventSample> = Vec::with_capacity(events.len().saturating_sub(warmup));
    let mut idx = 0usize;
    let mut pending_rebuild: Option<(usize, f64, f64, usize)> = None;

    while idx < events.len() || pending_rebuild.is_some() {
        let t_view0 = Instant::now();
        let view = app.view();
        let t_app_view = t_view0.elapsed();

        let t_build0 = Instant::now();
        let mut ui = UserInterface::build(view, VIEWPORT_SIZE, cache, &mut renderer);
        let t_diff_layout = t_build0.elapsed();

        if let Some((ev_idx, widget_us, app_upd_us, msg_count)) = pending_rebuild.take() {
            let t_pf0 = Instant::now();
            let _ = app.render_pane_frame(pane, VIEWPORT_SIZE.width, VIEWPORT_SIZE.height);
            let prepare_us = us(t_pf0.elapsed());
            if ev_idx >= warmup {
                samples.push(EventSample {
                    widget_update_us: widget_us,
                    app_update_us: app_upd_us,
                    app_view_us: us(t_app_view),
                    diff_layout_us: us(t_diff_layout),
                    prepare_frame_us: prepare_us,
                    msg_count,
                });
            }
        }

        let mut emitted: Option<(usize, f64, Vec<Message>)> = None;
        while idx < events.len() {
            let ev_idx = idx;
            let ev = events[idx].clone();
            if let Event::Mouse(mouse::Event::CursorMoved { position }) = ev {
                cursor = mouse::Cursor::Available(position);
            }
            idx += 1;
            messages.clear();

            let t_w0 = Instant::now();
            let _ = ui.update(
                &[ev],
                cursor,
                &mut renderer,
                &mut clipboard::Null,
                &mut messages,
            );
            let widget_us = us(t_w0.elapsed());

            if !messages.is_empty() {
                emitted = Some((ev_idx, widget_us, std::mem::take(&mut messages)));
                break;
            }
        }

        cache = ui.into_cache();

        if let Some((ev_idx, widget_us, batch)) = emitted {
            let msg_count = batch.len();
            let t_u0 = Instant::now();
            for m in batch {
                let _ = app.update(m);
            }
            let app_upd_us = us(t_u0.elapsed());
            pending_rebuild = Some((ev_idx, widget_us, app_upd_us, msg_count));
        }
    }

    let measured = samples.len();
    let total_messages: usize = samples.iter().map(|s| s.msg_count).sum();
    let widget_v: Vec<f64> = samples.iter().map(|s| s.widget_update_us).collect();
    let app_u_v: Vec<f64> = samples.iter().map(|s| s.app_update_us).collect();
    let app_v_v: Vec<f64> = samples.iter().map(|s| s.app_view_us).collect();
    let diff_v: Vec<f64> = samples.iter().map(|s| s.diff_layout_us).collect();
    let pf_v: Vec<f64> = samples.iter().map(|s| s.prepare_frame_us).collect();
    let cpu_v: Vec<f64> = samples
        .iter()
        .map(|s| s.widget_update_us + s.app_update_us + s.app_view_us + s.diff_layout_us)
        .collect();
    let tot_v: Vec<f64> = samples
        .iter()
        .map(|s| {
            s.widget_update_us
                + s.app_update_us
                + s.app_view_us
                + s.diff_layout_us
                + s.prepare_frame_us
        })
        .collect();

    CellReport {
        doc_scale: spec.scale.name().to_owned(),
        doc_blocks,
        doc_words,
        workspace: spec.workspace.name().to_owned(),
        workload: spec.workload.name().to_owned(),
        measured_events: measured,
        total_messages,
        messages_per_event: if measured > 0 {
            total_messages as f64 / measured as f64
        } else {
            0.0
        },
        stage_p50_us: StageP50s {
            widget_update_us: percentile(&widget_v, 0.50),
            app_update_us: percentile(&app_u_v, 0.50),
            app_view_us: percentile(&app_v_v, 0.50),
            diff_layout_us: percentile(&diff_v, 0.50),
            prepare_frame_us: percentile(&pf_v, 0.50),
        },
        cpu_overhead: summarize_percentiles(&cpu_v),
        total_frame_cpu: summarize_percentiles(&tot_v),
    }
}

#[test]
#[ignore]
fn benchmark_pure_iced_input_latency() {
    let dir = tempdir().expect("tempdir");
    let mut cells = Vec::new();

    println!(
        "\n=== FOLIO HEADLESS PURE-ICED INPUT LATENCY BENCHMARK (warmup={}, measured={}) ===",
        WARMUP_EVENTS, MEASURED_EVENTS
    );
    println!(
        "{:<11} {:<5} {:<13} | {:>5} | {:>7} {:>7} {:>7} {:>7} {:>7} | {:>8} {:>8} {:>8} | {:>8} {:>8} {:>8} | {:>5} {:>5} {:>5}",
        "scale",
        "ws",
        "workload",
        "msg/e",
        "w_upd",
        "a_upd",
        "view",
        "diff+l",
        "frame",
        "cpu_p50",
        "cpu_p95",
        "cpu_p99",
        "tot_p50",
        "tot_p95",
        "tot_p99",
        "60Hz%",
        "120%",
        "240%"
    );
    println!("{}", "-".repeat(168));

    for scale in DocScale::ALL {
        let md = scale.generate_markdown();
        let path = dir.path().join(format!("{}.md", scale.name()));
        fs::write(&path, &md).expect("write bench doc");

        for ws in WorkspaceMode::ALL {
            for workload in WorkloadKind::ALL {
                let (cursor, events) = workload.build_events(WARMUP_EVENTS + MEASURED_EVENTS);
                let mut app = boot_app_with_file(&path);
                configure_workspace(&mut app, ws);
                let report = run_measurement(
                    &mut app,
                    cursor,
                    &events,
                    BenchCellSpec {
                        scale,
                        workspace: ws,
                        workload,
                        warmup: WARMUP_EVENTS,
                    },
                );
                println!(
                    "{:<11} {:<5} {:<13} | {:>5.2} | {:>7.1} {:>7.1} {:>7.1} {:>7.1} {:>7.1} | {:>8.1} {:>8.1} {:>8.1} | {:>8.1} {:>8.1} {:>8.1} | {:>4.1}% {:>4.1}% {:>4.1}%",
                    report.doc_scale,
                    report.workspace,
                    report.workload,
                    report.messages_per_event,
                    report.stage_p50_us.widget_update_us,
                    report.stage_p50_us.app_update_us,
                    report.stage_p50_us.app_view_us,
                    report.stage_p50_us.diff_layout_us,
                    report.stage_p50_us.prepare_frame_us,
                    report.cpu_overhead.p50_us,
                    report.cpu_overhead.p95_us,
                    report.cpu_overhead.p99_us,
                    report.total_frame_cpu.p50_us,
                    report.total_frame_cpu.p95_us,
                    report.total_frame_cpu.p99_us,
                    report.total_frame_cpu.p99_pct_60hz,
                    report.total_frame_cpu.p99_pct_120hz,
                    report.total_frame_cpu.p99_pct_240hz,
                );
                cells.push(report);
            }
        }
    }

    let report = BenchmarkReport {
        warmup_events: WARMUP_EVENTS,
        measured_events: MEASURED_EVENTS,
        viewport_width: VIEWPORT_SIZE.width,
        viewport_height: VIEWPORT_SIZE.height,
        cells,
    };

    let out_path = PathBuf::from(BENCH_JSON_OUT);
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).expect("create scratch dir");
    }
    let json = serde_json::to_string_pretty(&report).expect("serialize benchmark json");
    fs::write(&out_path, json).expect("write benchmark json");
    println!("\nSaved JSON benchmark report to: {}", out_path.display());
}
