//! Correctness parity test and release-mode headless typing latency benchmark
//! comparing Direct (`FOLIO_MESSAGE_TYPING=0`) vs Message-routed (`FOLIO_MESSAGE_TYPING=1`)
//! keystroke handling in `DocumentWidget`.
//!
//! Run parity test:
//! `cargo test -p folio-ui --test typing_latency_bench`
//!
//! Run release headless benchmark:
//! `cargo test --release -p folio-ui --test typing_latency_bench -- --ignored --nocapture --test-threads=1`

use folio_core::{BlockFlags, DocPos, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioApp, FolioBootConfig, LeftDrawer, Message, RightDrawer};
use folio_ui::doc_widget::DocumentSignal;
use iced::keyboard::{self, key::Named};
use iced::{Event, Font, Settings as IcedSettings, Size, mouse};
use iced_test::Simulator;
use iced_test::core::clipboard;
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
const WARMUP_KEYSTROKES: usize = 20;
const MEASURED_KEYSTROKES: usize = 200;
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

fn boot_app_with_file(path: &Path, message_typing: bool) -> FolioApp {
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
    app.set_message_typing_for_test(message_typing);
    app.flush_background_workers_sync();
    app
}

fn send_event_via_simulator(app: &mut FolioApp, ev: Event) {
    ensure_cpu_simulator_backend();
    let mut sim = Simulator::with_size(IcedSettings::default(), VIEWPORT_SIZE, app.view());
    let _ = sim.simulate([ev]);
    let msgs: Vec<Message> = sim.into_messages().collect();
    for msg in msgs {
        let _ = app.update(msg);
    }
}

#[test]
fn message_routed_typing_matches_direct_typing_parity() {
    let dir = tempdir().expect("tempdir");
    let doc_path = dir.path().join("parity.md");
    fs::write(&doc_path, "# Parity Draft\n\nInitial paragraph text.\n").expect("write fixture");

    let mut direct = boot_app_with_file(&doc_path, false);
    let mut routed = boot_app_with_file(&doc_path, true);

    direct.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    routed.set_active_cursor_and_mark(DocPos::new(1, 0), None);

    let mut events = Vec::new();
    push_text_events(&mut events, "Hello world");
    events.push(key_press_named(Named::Enter, keyboard::Modifiers::empty()));
    push_text_events(&mut events, "second line");
    for _ in 0..3 {
        events.push(key_press_named(
            Named::Backspace,
            keyboard::Modifiers::empty(),
        ));
    }
    for _ in 0..2 {
        events.push(key_press_named(
            Named::ArrowLeft,
            keyboard::Modifiers::empty(),
        ));
    }
    for _ in 0..2 {
        events.push(key_press_named(
            Named::ArrowRight,
            keyboard::Modifiers::empty(),
        ));
    }
    push_text_events(&mut events, " [@kn");
    events.push(key_press_named(Named::Escape, keyboard::Modifiers::empty()));
    push_text_events(&mut events, " done.");
    events.push(key_press_char('z', keyboard::Modifiers::CTRL));
    events.push(key_press_char('y', keyboard::Modifiers::CTRL));

    for ev in events {
        send_event_via_simulator(&mut direct, ev.clone());
        send_event_via_simulator(&mut routed, ev);
    }

    direct.flush_background_workers_sync();
    routed.flush_background_workers_sync();

    let direct_doc = active_doc(&direct);
    let routed_doc = active_doc(&routed);

    let direct_md = direct_doc.doc.read(DocumentBuffer::to_markdown);
    let routed_md = routed_doc.doc.read(DocumentBuffer::to_markdown);
    assert_eq!(direct_md, routed_md, "markdown must match bit-for-bit");

    let direct_blocks = direct_doc.doc.read(DocumentBuffer::block_count);
    let routed_blocks = routed_doc.doc.read(DocumentBuffer::block_count);
    assert_eq!(direct_blocks, routed_blocks, "block count must match");

    assert_eq!(
        direct.active_tab_cursor_and_mark(),
        routed.active_tab_cursor_and_mark(),
        "cursor and mark must match"
    );

    let direct_ver = direct_doc.doc.read(DocumentBuffer::version);
    let routed_ver = routed_doc.doc.read(DocumentBuffer::version);
    assert_eq!(direct_ver, routed_ver, "document version must match");
    assert_eq!(direct_doc.dirty, routed_doc.dirty, "dirty flag must match");
    assert_eq!(
        direct_doc.word_count, routed_doc.word_count,
        "word count must match"
    );

    assert_eq!(
        direct.inspect_ui_state(),
        routed.inspect_ui_state(),
        "full FolioUiSnapshot must match"
    );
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
enum KeystrokeMix {
    MidWord,
    RealisticMixed,
}

impl KeystrokeMix {
    const ALL: [Self; 2] = [Self::MidWord, Self::RealisticMixed];

    fn name(self) -> &'static str {
        match self {
            Self::MidWord => "mid_word",
            Self::RealisticMixed => "realistic_mixed",
        }
    }

    fn build_events(self, count: usize) -> Vec<Event> {
        let mut out = Vec::with_capacity(count);
        match self {
            Self::MidWord => {
                for _ in 0..count {
                    out.push(key_press_char('a', keyboard::Modifiers::empty()));
                }
            }
            Self::RealisticMixed => {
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
            }
        }
        out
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
    out.push_str("Foundations paragraph for active editing and typing latency measurement.\n\n");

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
struct ModeResult {
    mode: String,
    measured_keystrokes: usize,
    total_messages: usize,
    messages_per_keystroke: f64,
    stage_p50_us: StageP50s,
    cpu_overhead: Percentiles,
    total_frame_cpu: Percentiles,
}

#[derive(Debug, Clone, Serialize)]
struct CellReport {
    doc_scale: String,
    doc_blocks: usize,
    doc_words: usize,
    workspace: String,
    keystroke_mix: String,
    direct: ModeResult,
    message_routed: ModeResult,
    delta_cpu_p50_us: f64,
    delta_cpu_p99_us: f64,
    delta_total_p50_us: f64,
    delta_total_p99_us: f64,
}

#[derive(Debug, Serialize)]
struct BenchmarkReport {
    warmup_keystrokes: usize,
    measured_keystrokes: usize,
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
            // Split into 2 panes sharing the active document.
            let pane = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: pane.0,
                command: folio_core::EditorCommand::SplitPaneRight,
            }));
            // Open left panel (Outline + Search with active query matching dozens of blocks).
            if !app.inspect_ui_state().panels.outline_open {
                let _ = app.update(Message::ToggleOutline);
            }
            let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
            let _ = app.update(Message::SearchQueryChanged("foundations".into()));
            app.flush_background_workers_sync();
            // Open right Citations drawer.
            if !app.inspect_ui_state().panels.right_panel_open {
                let _ = app.update(Message::ToggleRightPanel);
            }
            let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
            // Attach margin comments on several visible blocks.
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
    // Place cursor inside word "Foundations" (block 1, byte 5) so mid_word typing stays mid-word.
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

struct KeystrokeSample {
    widget_update_us: f64,
    app_update_us: f64,
    app_view_us: f64,
    diff_layout_us: f64,
    prepare_frame_us: f64,
    msg_count: usize,
}

fn run_mode_measurement(
    app: &mut FolioApp,
    events: &[Event],
    warmup: usize,
    mode_label: &str,
) -> ModeResult {
    let mut renderer = create_headless_renderer();
    let mut cache = user_interface::Cache::default();
    let mut messages: Vec<Message> = Vec::new();
    let pane = app.workspace.focused_pane;
    let cursor = mouse::Cursor::Unavailable;

    let mut samples: Vec<KeystrokeSample> = Vec::with_capacity(events.len().saturating_sub(warmup));
    let mut idx = 0usize;

    // Initial build (not measured; establishes the persistent UserInterface tree).
    let mut pending_rebuild_timing: Option<(usize, f64, f64, usize)> = None;

    while idx < events.len() || pending_rebuild_timing.is_some() {
        let t_view0 = Instant::now();
        let view = app.view();
        let t_app_view = t_view0.elapsed();

        let t_build0 = Instant::now();
        let mut ui = UserInterface::build(view, VIEWPORT_SIZE, cache, &mut renderer);
        let t_diff_layout = t_build0.elapsed();

        if let Some((ev_idx, widget_us, app_upd_us, msg_count)) = pending_rebuild_timing.take() {
            let t_pf0 = Instant::now();
            let _ = app.render_pane_frame(pane, VIEWPORT_SIZE.width, VIEWPORT_SIZE.height);
            let prepare_us = us(t_pf0.elapsed());
            if ev_idx >= warmup {
                samples.push(KeystrokeSample {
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

            // Direct fast path: zero Iced messages emitted; UserInterface stays untouched.
            let t_pf0 = Instant::now();
            let _ = app.render_pane_frame(pane, VIEWPORT_SIZE.width, VIEWPORT_SIZE.height);
            let prepare_us = us(t_pf0.elapsed());
            if ev_idx >= warmup {
                samples.push(KeystrokeSample {
                    widget_update_us: widget_us,
                    app_update_us: 0.0,
                    app_view_us: 0.0,
                    diff_layout_us: 0.0,
                    prepare_frame_us: prepare_us,
                    msg_count: 0,
                });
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
            pending_rebuild_timing = Some((ev_idx, widget_us, app_upd_us, msg_count));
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

    ModeResult {
        mode: mode_label.to_owned(),
        measured_keystrokes: measured,
        total_messages,
        messages_per_keystroke: if measured > 0 {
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
fn benchmark_message_vs_direct_typing_latency() {
    let dir = tempdir().expect("tempdir");
    let mut cells = Vec::new();

    println!(
        "\n=== FOLIO HEADLESS TYPING LATENCY BENCHMARK (warmup={}, measured={}) ===",
        WARMUP_KEYSTROKES, MEASURED_KEYSTROKES
    );
    println!(
        "{:<11} {:<5} {:<15} {:<7} | {:>5} | {:>7} {:>7} {:>7} {:>7} {:>7} | {:>8} {:>8} {:>8} | {:>8} {:>8} {:>8} | {:>5} {:>5} {:>5}",
        "scale",
        "ws",
        "mix",
        "mode",
        "msg/k",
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
    println!("{}", "-".repeat(178));

    for scale in DocScale::ALL {
        let md = scale.generate_markdown();
        let path = dir.path().join(format!("{}.md", scale.name()));
        fs::write(&path, &md).expect("write bench doc");

        for ws in WorkspaceMode::ALL {
            for mix in KeystrokeMix::ALL {
                let events = mix.build_events(WARMUP_KEYSTROKES + MEASURED_KEYSTROKES);

                let mut app_direct = boot_app_with_file(&path, false);
                configure_workspace(&mut app_direct, ws);
                let d = active_doc(&app_direct);
                let (doc_blocks, doc_words) = (
                    d.doc.read(DocumentBuffer::block_count),
                    d.doc.read(DocumentBuffer::total_words),
                );
                let direct =
                    run_mode_measurement(&mut app_direct, &events, WARMUP_KEYSTROKES, "direct");
                drop(app_direct);

                let mut app_msg = boot_app_with_file(&path, true);
                configure_workspace(&mut app_msg, ws);
                let message_routed =
                    run_mode_measurement(&mut app_msg, &events, WARMUP_KEYSTROKES, "message");
                drop(app_msg);

                for r in [&direct, &message_routed] {
                    println!(
                        "{:<11} {:<5} {:<15} {:<7} | {:>5.2} | {:>7.1} {:>7.1} {:>7.1} {:>7.1} {:>7.1} | {:>8.1} {:>8.1} {:>8.1} | {:>8.1} {:>8.1} {:>8.1} | {:>4.1}% {:>4.1}% {:>4.1}%",
                        scale.name(),
                        ws.name(),
                        mix.name(),
                        r.mode,
                        r.messages_per_keystroke,
                        r.stage_p50_us.widget_update_us,
                        r.stage_p50_us.app_update_us,
                        r.stage_p50_us.app_view_us,
                        r.stage_p50_us.diff_layout_us,
                        r.stage_p50_us.prepare_frame_us,
                        r.cpu_overhead.p50_us,
                        r.cpu_overhead.p95_us,
                        r.cpu_overhead.p99_us,
                        r.total_frame_cpu.p50_us,
                        r.total_frame_cpu.p95_us,
                        r.total_frame_cpu.p99_us,
                        r.total_frame_cpu.p99_pct_60hz,
                        r.total_frame_cpu.p99_pct_120hz,
                        r.total_frame_cpu.p99_pct_240hz,
                    );
                }

                let delta_cpu_p50_us =
                    message_routed.cpu_overhead.p50_us - direct.cpu_overhead.p50_us;
                let delta_cpu_p99_us =
                    message_routed.cpu_overhead.p99_us - direct.cpu_overhead.p99_us;
                let delta_total_p50_us =
                    message_routed.total_frame_cpu.p50_us - direct.total_frame_cpu.p50_us;
                let delta_total_p99_us =
                    message_routed.total_frame_cpu.p99_us - direct.total_frame_cpu.p99_us;

                cells.push(CellReport {
                    doc_scale: scale.name().to_owned(),
                    doc_blocks,
                    doc_words,
                    workspace: ws.name().to_owned(),
                    keystroke_mix: mix.name().to_owned(),
                    direct,
                    message_routed,
                    delta_cpu_p50_us,
                    delta_cpu_p99_us,
                    delta_total_p50_us,
                    delta_total_p99_us,
                });
            }
        }
    }

    let report = BenchmarkReport {
        warmup_keystrokes: WARMUP_KEYSTROKES,
        measured_keystrokes: MEASURED_KEYSTROKES,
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
