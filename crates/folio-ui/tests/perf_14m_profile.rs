//! Release-mode profiler for 14M-word torture manuscript (`/tmp/folio-qa-torture/monster_14m.md`).
//! Run with:
//! `cargo test --release -p folio-ui --test perf_14m_profile -- --ignored --nocapture`

use folio_core::{
    DocumentBuffer, extract_document_citations, extract_headings, parse_markdown_to_blocks,
};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::FolioApp;
use folio_ui::app::{FolioBootConfig, LeftDrawer, Message, SearchPanelMode};
use iced::Size;
use iced::keyboard::{self, key::Named};
use iced_test::Simulator;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::tempdir;

const TORTURE_PATH: &str = "/tmp/folio-qa-torture/monster_14m.md";

fn read_proc_mem_mib() -> (f64, f64) {
    let Ok(status) = fs::read_to_string("/proc/self/status") else {
        return (0.0, 0.0);
    };
    let mut rss = 0.0;
    let mut hwm = 0.0;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            rss = parse_kb(rest) / 1024.0;
        } else if let Some(rest) = line.strip_prefix("VmHWM:") {
            hwm = parse_kb(rest) / 1024.0;
        }
    }
    (rss, hwm)
}

fn parse_kb(s: &str) -> f64 {
    s.split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.0)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn t_crit_975(df: usize) -> f64 {
    match df {
        1 => 12.7062,
        2 => 4.3027,
        3 => 3.1824,
        4 => 2.7764,
        5 => 2.5706,
        6 => 2.4469,
        7 => 2.3646,
        8 => 2.3060,
        9 => 2.2622,
        10..=14 => 2.1788,
        15..=24 => 2.0860,
        25..=39 => 2.0423,
        40..=59 => 2.0096, // exact for df=49 (n=50)
        60..=100 => 1.9899,
        101..=150 => 1.9801, // exact for df=119 (n=120)
        151..=300 => 1.9699, // exact for df=239 (n=240)
        _ => 1.9600,
    }
}

/// Computes `(geometric_mean, pi95_low, pi95_high)` using the exact log-normal Student-t
/// 95% prediction interval: `exp(mean(ln x) +/- t_{0.975, n-1} * s_{ln x} * sqrt(1 + 1/n))`.
fn log_t_pi95(samples: &[f64]) -> (f64, f64, f64) {
    let n = samples.len();
    if n == 0 {
        return (0.0, 0.0, 0.0);
    }
    let logs: Vec<f64> = samples.iter().map(|&x| x.max(1e-4).ln()).collect();
    let mean_ln = logs.iter().sum::<f64>() / n as f64;
    if n == 1 {
        let g = mean_ln.exp();
        return (g, g, g);
    }
    let var_ln = logs.iter().map(|&y| (y - mean_ln).powi(2)).sum::<f64>() / (n - 1) as f64;
    let sd_ln = var_ln.sqrt();
    let half = t_crit_975(n - 1) * sd_ln * (1.0 + 1.0 / n as f64).sqrt();
    (
        mean_ln.exp(),
        (mean_ln - half).exp(),
        (mean_ln + half).exp(),
    )
}

fn summarize(label: &str, samples_ms: &[f64]) {
    let mut sorted = samples_ms.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    let min = sorted.first().copied().unwrap_or(0.0);
    let p50 = sorted.get(n / 2).copied().unwrap_or(0.0);
    let p95 = sorted.get((n * 95) / 100).copied().unwrap_or(0.0);
    let max = sorted.last().copied().unwrap_or(0.0);
    let sum: f64 = sorted.iter().sum();
    let avg = if n > 0 { sum / n as f64 } else { 0.0 };
    let (gmean, pi_lo, pi_hi) = log_t_pi95(samples_ms);
    println!(
        "{label:44} | p50={p50:7.2}  gmean={gmean:7.2}  PI95=[{pi_lo:6.2}, {pi_hi:7.2}]  p95={p95:7.2}  max={max:7.2}  (avg={avg:.2}, min={min:.2})"
    );
}

fn drive_single_keystroke(app: &mut FolioApp, ch: &str) -> (f64, f64, f64, f64, usize) {
    let t0 = Instant::now();
    let elem = app.view();
    let t_view = t0.elapsed();

    let t_sim0 = Instant::now();
    let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), elem);
    let t_sim = t_sim0.elapsed();

    let t1 = Instant::now();
    sim.typewrite(ch);
    let msgs: Vec<Message> = sim.into_messages().collect();
    let t_widget = t1.elapsed();

    let t2 = Instant::now();
    let msg_count = msgs.len();
    for m in msgs {
        let _ = app.update(m);
    }
    let t_update = t2.elapsed();

    (ms(t_view), ms(t_sim), ms(t_widget), ms(t_update), msg_count)
}

fn drive_named_key(app: &mut FolioApp, key: Named) -> (f64, f64) {
    let t0 = Instant::now();
    let elem = app.view();
    let t_view = t0.elapsed();
    let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(1280.0, 800.0), elem);
    let t1 = Instant::now();
    sim.tap_key(keyboard::Key::Named(key));
    let msgs: Vec<Message> = sim.into_messages().collect();
    for m in msgs {
        let _ = app.update(m);
    }
    let t_work = t1.elapsed();
    let tf = Instant::now();
    let _ = app.render_pane_frame(app.workspace.focused_pane, 1280.0, 800.0);
    let t_frame = tf.elapsed();
    (ms(t_view + t_work), ms(t_view + t_work + t_frame))
}

fn profile_isolated_components(path: &PathBuf) -> (FontLibrary, Arc<SpellDictionary>) {
    println!("=== 1. ISOLATED STARTUP COMPONENTS ===");
    let (rss0, hwm0) = read_proc_mem_mib();
    println!("initial memory: RSS={rss0:.1} MiB HWM={hwm0:.1} MiB");

    let t = Instant::now();
    let fonts = FontLibrary::load_default_uncached();
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "FontLibrary::load_default:                   {:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB",
        ms(t.elapsed())
    );

    let t = Instant::now();
    let spell_dict =
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty));
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "SpellDictionary::load_default ({} words): {:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB",
        spell_dict.len(),
        ms(t.elapsed())
    );

    let t = Instant::now();
    let raw = fs::read_to_string(path).expect("read profile markdown");
    let raw_mb = raw.len() as f64 / (1024.0 * 1024.0);
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "fs::read_to_string ({raw_mb:5.2} MB):              {:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB",
        ms(t.elapsed())
    );

    let t = Instant::now();
    let fused_buf = DocumentBuffer::from_markdown(&raw);
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "DocumentBuffer::from_markdown ({} blk): {:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB",
        fused_buf.block_count(),
        ms(t.elapsed())
    );
    drop(fused_buf);

    let t = Instant::now();
    let blocks = parse_markdown_to_blocks(&raw);
    let n_blocks = blocks.len();
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "parse_markdown_to_blocks ({n_blocks} blk):   {:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB",
        ms(t.elapsed())
    );
    drop(raw);

    let t = Instant::now();
    let buf = DocumentBuffer::from_blocks(blocks);
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "DocumentBuffer::from_blocks:                 {:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB",
        ms(t.elapsed())
    );

    let t = Instant::now();
    let headings = extract_headings(&buf);
    println!(
        "extract_headings ({} headings):          {:8.2} ms",
        headings.len(),
        ms(t.elapsed())
    );
    drop(headings);

    let t = Instant::now();
    let cites = extract_document_citations(&buf);
    println!(
        "extract_document_citations ({} cites):       {:8.2} ms",
        cites.len(),
        ms(t.elapsed())
    );

    let t = Instant::now();
    let md_out = buf.to_markdown();
    println!(
        "DocumentBuffer::to_markdown ({:.1} MB):      {:8.2} ms",
        md_out.len() as f64 / (1024.0 * 1024.0),
        ms(t.elapsed())
    );
    drop(md_out);
    drop(buf);

    (fonts, spell_dict)
}

fn profile_typing_suite(app: &mut FolioApp, label: &str) {
    let phrase = "hello world testing ";
    let mut total_ms = Vec::new();
    let mut view_ms = Vec::new();
    let mut sim_ms = Vec::new();
    let mut widget_ms = Vec::new();
    let mut update_ms = Vec::new();
    let mut frame_ms = Vec::new();
    let mut e2e_ms = Vec::new();
    let mut total_msgs = 0usize;

    for ch in phrase.chars() {
        let mut s = [0u8; 4];
        let slice = ch.encode_utf8(&mut s);
        let (v, sm, w, u, msgs) = drive_single_keystroke(app, slice);
        total_msgs += msgs;
        view_ms.push(v);
        sim_ms.push(sm);
        widget_ms.push(w);
        update_ms.push(u);
        total_ms.push(v + w + u);

        let tf = Instant::now();
        let _ = app.render_pane_frame(app.workspace.focused_pane, 1280.0, 800.0);
        let f_ms = ms(tf.elapsed());
        frame_ms.push(f_ms);
        e2e_ms.push(v + w + u + f_ms);
    }

    println!("--- Typing ({label}, 20 chars, {total_msgs} msgs) ---");
    summarize("  e2e keystroke + frame", &e2e_ms);
    summarize("  app total (view + widget + update)", &total_ms);
    summarize("    app.view() only", &view_ms);
    summarize("    Simulator::with_size() harness", &sim_ms);
    summarize("    widget.update(typewrite)", &widget_ms);
    summarize("    app.update(msgs)", &update_ms);
    summarize("  render_pane_frame()", &frame_ms);
}

#[test]
#[ignore]
fn profile_14m_torture_baseline() {
    let path = PathBuf::from(
        std::env::var("FOLIO_PROFILE_PATH").unwrap_or_else(|_| TORTURE_PATH.to_string()),
    );
    assert!(path.exists(), "missing profile file at {}", path.display());
    println!("=== PROFILE TARGET: {} ===", path.display());

    let (fonts, spell_dict) = profile_isolated_components(&path);

    println!("\n=== 2. FULL COLD BOOT WITH FolioApp::boot_with_config ===");
    let dir = tempdir().expect("tempdir");
    let t_boot = Instant::now();
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts,
        spell_dict,
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path.clone()],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let boot_ms = ms(t_boot.elapsed());
    let t_spell_cold = Instant::now();
    let (rss, hwm) = read_proc_mem_mib();
    println!(
        "FolioApp::boot_with_config:                  {boot_ms:8.2} ms | RSS={rss:.1} MiB HWM={hwm:.1} MiB"
    );

    let pane = app.workspace.focused_pane;
    let t = Instant::now();
    let _ = app.render_pane_frame(pane, 1280.0, 800.0);
    println!(
        "first render_pane_frame (cold):              {:8.2} ms",
        ms(t.elapsed())
    );

    let mut warm_frames = Vec::new();
    for _ in 0..20 {
        let t = Instant::now();
        let _ = app.render_pane_frame(pane, 1280.0, 800.0);
        warm_frames.push(ms(t.elapsed()));
    }
    summarize("warm render_pane_frame (20x)", &warm_frames);

    while app.services.spell_worker.has_pending_work()
        && t_spell_cold.elapsed() < Duration::from_secs(30)
    {
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "SpellWorker cold full-doc sweep:             {:8.2} ms (issues={} rev={})",
        ms(t_spell_cold.elapsed()),
        app.services.spell_cache.doc_issues().len(),
        app.services.spell_cache.revision()
    );

    println!("\n=== 3. TYPING & BACKGROUND CONTENTION ===");
    // Outline closed
    if app.inspect_ui_state().panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }
    profile_typing_suite(&mut app, "Outline CLOSED");

    // Let background workers run briefly and measure ConvergenceTick
    std::thread::sleep(Duration::from_millis(250));
    let mut tick_samples = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let _ = app.update(Message::ConvergenceTick);
        tick_samples.push(ms(t.elapsed()));
        std::thread::sleep(Duration::from_millis(75));
    }
    summarize("Message::ConvergenceTick (Outline closed)", &tick_samples);

    // Outline OPEN
    let t = Instant::now();
    let _ = app.update(Message::ToggleOutline);
    println!(
        "ToggleOutline (open Document Map):           {:8.2} ms",
        ms(t.elapsed())
    );
    profile_typing_suite(&mut app, "Outline OPEN");

    let (t_enter_upd, t_enter_tot) = drive_named_key(&mut app, Named::Enter);
    let (t_bs_upd, t_bs_tot) = drive_named_key(&mut app, Named::Backspace);
    println!(
        "Enter (Outline OPEN):                        upd={t_enter_upd:6.2} ms  total={t_enter_tot:6.2} ms"
    );
    println!(
        "Backspace (Outline OPEN):                    upd={t_bs_upd:6.2} ms  total={t_bs_tot:6.2} ms"
    );

    // Search OPEN with active query while typing
    let t = Instant::now();
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    let _ = app.update(Message::SearchQueryChanged("foundations".into()));
    println!(
        "Select Search + submit 'foundations':        {:8.2} ms",
        ms(t.elapsed())
    );

    let t_search = Instant::now();
    while app.search.scanning && t_search.elapsed() < Duration::from_secs(10) {
        let _ = app.update(Message::ConvergenceTick);
        std::thread::sleep(Duration::from_millis(1));
    }
    println!(
        "Search 'foundations' finished ({} hits): {:8.2} ms",
        app.search.matches.len(),
        ms(t_search.elapsed())
    );

    // Focus back to editor and type with Search active
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    profile_typing_suite(&mut app, "Outline OPEN + active Search query");
    profile_continuous_uncached_scroll(&mut app, pane);
    profile_navigation_and_workers(&mut app, pane);
}

fn measure_scroll_run(
    app: &mut FolioApp,
    pane: folio_ui::workspace::PaneId,
    label: &str,
    frames: usize,
    delta_y: f64,
) {
    let before = app.services.block_cache.stats();
    let mut samples = Vec::with_capacity(frames);
    let mut drops_60 = 0usize;
    let mut drops_120 = 0usize;
    for _ in 0..frames {
        let t = Instant::now();
        let _ = app.update(Message::ScrollActivePaneFromMap { delta_y });
        let _ = app.view();
        let _ = app.render_pane_frame(pane, 1280.0, 800.0);
        let dt = ms(t.elapsed());
        if dt > 16.667 {
            drops_60 += 1;
        }
        if dt > 8.333 {
            drops_120 += 1;
        }
        samples.push(dt);
    }
    let after = app.services.block_cache.stats();
    summarize(label, &samples);
    println!(
        "    frame drops ({frames} frames): >16.6ms (60fps)={drops_60}/{frames}  >8.3ms (120fps)={drops_120}/{frames}  new_shaped={} new_full={}",
        after.shaped_entries.saturating_sub(before.shaped_entries),
        after.full_entries.saturating_sub(before.full_entries)
    );
}

fn profile_continuous_uncached_scroll(app: &mut FolioApp, pane: folio_ui::workspace::PaneId) {
    let block_count = app
        .documents
        .values()
        .next()
        .map_or(1, |d| d.doc.read(folio_core::DocumentBuffer::block_count));
    println!("\n=== 3B. CONTINUOUS SCROLL INTO UNCACHED BLOCKS ===");
    // Step font size slightly so every block key is genuinely cold (uncached layout key),
    // then jump to 25% into the document and scroll continuously through fresh chapters.
    let _ = app.update(Message::StepFontSize(1.0));
    let _ = app.update(Message::JumpToBlock(block_count / 4));
    let _ = app.render_pane_frame(pane, 1280.0, 800.0);
    measure_scroll_run(
        app,
        pane,
        "Continuous uncached scroll (120px/frame)",
        240,
        120.0,
    );

    // Second cold region (60% into the doc) with a fresh font-size key for rapid flick scrolling.
    let _ = app.update(Message::StepFontSize(1.0));
    let _ = app.update(Message::JumpToBlock((block_count * 3) / 5));
    let _ = app.render_pane_frame(pane, 1280.0, 800.0);
    measure_scroll_run(
        app,
        pane,
        "Rapid flick uncached scroll (360px/frame)",
        120,
        360.0,
    );
    let _ = app.update(Message::StepFontSize(-2.0));
}

fn profile_navigation_and_workers(app: &mut FolioApp, pane: folio_ui::workspace::PaneId) {
    // Scroll jumps via JumpToBlock (0%, 50%, 99%)
    println!("\n=== 4. SCROLLING, JUMPING & MAP INTERACTIONS ===");
    let block_count = app
        .documents
        .values()
        .next()
        .map_or(1, |d| d.doc.read(folio_core::DocumentBuffer::block_count));
    for &(label, blk) in &[
        ("JumpToBlock 50%", block_count / 2),
        ("JumpToBlock 99%", block_count.saturating_sub(10)),
        ("JumpToBlock 0%", 0),
    ] {
        let t = Instant::now();
        let _ = app.update(Message::JumpToBlock(blk));
        let _ = app.render_pane_frame(pane, 1280.0, 800.0);
        println!("{label:44} {:8.2} ms", ms(t.elapsed()));
    }

    let t = Instant::now();
    let _ = app.update(Message::ToggleDocumentMapSection(0));
    println!(
        "ToggleDocumentMapSection(0):                 {:8.2} ms",
        ms(t.elapsed())
    );

    // Wait for SpellWorker full 14M-word completion and time it!
    let t_spell = Instant::now();
    while app.services.spell_worker.has_pending_work()
        && t_spell.elapsed() < Duration::from_secs(15)
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    println!(
        "SpellWorker 14M-word settle wait:            {:8.2} ms (pending={} issues={} rev={})",
        ms(t_spell.elapsed()),
        app.services.spell_worker.has_pending_work(),
        app.services.spell_cache.doc_issues().len(),
        app.services.spell_cache.revision()
    );

    profile_incremental_and_replace(app);

    println!(
        "HeightWorker cached shaped entries:          {}",
        app.services.block_cache.stats().shaped_entries
    );

    let (rss_end, hwm_end) = read_proc_mem_mib();
    println!("\nfinal memory: RSS={rss_end:.1} MiB HWM={hwm_end:.1} MiB");
}

fn settle_search(app: &mut FolioApp) {
    let start = Instant::now();
    while app.services.search_worker.has_pending_work() && start.elapsed() < Duration::from_secs(10)
    {
        std::thread::sleep(Duration::from_micros(50));
    }
    let _ = app.update(Message::ConvergenceTick);
    while app.search.scanning && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_micros(200));
        let _ = app.update(Message::ConvergenceTick);
    }
}

fn wait_workers_idle(app: &mut FolioApp) {
    let start = Instant::now();
    while (app.services.spell_worker.has_pending_work()
        || app.services.search_worker.has_pending_work())
        && start.elapsed() < Duration::from_secs(15)
    {
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = app.update(Message::ConvergenceTick);
}

fn profile_incremental_and_replace(app: &mut FolioApp) {
    println!("\n=== 5. INCREMENTAL 1-BLOCK PATCHES & REPLACE ALL ===");
    let doc = app.documents.values().next().expect("open doc").doc.clone();

    // 1. Pure 1-block SpellWorker incremental patch (with search cleared)
    let _ = app.update(Message::SearchQueryChanged(String::new()));
    settle_search(app);
    let mut spell_patches = Vec::new();
    for i in 0..10 {
        let t = Instant::now();
        doc.edit(folio_core::EditOrigin::User, |buf| {
            let ch = if i % 2 == 0 { "a" } else { "b" };
            let _ = buf.insert_text(folio_core::DocPos::new(0, 0), ch);
        });
        while app.services.spell_worker.has_pending_work() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_micros(25));
        }
        spell_patches.push(ms(t.elapsed()));
    }
    summarize("1-block SpellWorker patch (10x)", &spell_patches);

    // 2. Pure 1-block SearchWorker incremental patch on active 'foundations' query
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    let _ = app.update(Message::SetSearchMode(SearchPanelMode::Replace));
    let _ = app.update(Message::SearchQueryChanged("foundations".into()));
    settle_search(app);
    let match_count = app.search.matches.len();

    let mut search_patches = Vec::new();
    for i in 0..10 {
        let t = Instant::now();
        doc.edit(folio_core::EditOrigin::User, |buf| {
            let ch = if i % 2 == 0 { "c" } else { "d" };
            let _ = buf.insert_text(folio_core::DocPos::new(0, 0), ch);
        });
        while app.services.search_worker.has_pending_work() && t.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_micros(25));
        }
        let _ = app.update(Message::ConvergenceTick);
        search_patches.push(ms(t.elapsed()));
    }
    summarize("1-block SearchWorker patch (10x)", &search_patches);

    // 3. Full Replace All ('foundations' -> 'bedrock') across all matches
    let _ = app.update(Message::SearchReplacementChanged("bedrock".into()));
    let t_ra = Instant::now();
    let _ = app.update(Message::ReplaceAllSearchMatches);
    while app.search.replace_all_in_flight.is_some() && t_ra.elapsed() < Duration::from_secs(30) {
        let _ = app.update(Message::ConvergenceTick);
        std::thread::sleep(Duration::from_micros(200));
    }
    let replace_all_ms = ms(t_ra.elapsed());
    println!("Replace All ({match_count} hits):                   {replace_all_ms:8.2} ms");

    // 4. 1-block Replace Focused ('bedrock' -> 'foundations') + live preview/search settle
    let _ = app.update(Message::SearchQueryChanged("bedrock".into()));
    let _ = app.update(Message::SearchReplacementChanged("foundations".into()));
    settle_search(app);

    let mut replace_one_ui = Vec::new();
    let mut replace_one_settled = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        let _ = app.update(Message::ReplaceFocusedSearchMatch);
        replace_one_ui.push(ms(t.elapsed()));
        settle_search(app);
        replace_one_settled.push(ms(t.elapsed()));
    }
    summarize("1-block Replace Focused (UI step, 10x)", &replace_one_ui);
    summarize(
        "1-block Replace Focused (settled, 10x)",
        &replace_one_settled,
    );
}

fn bench_cold_open_spell_save_n10(path: &std::path::Path) -> (FolioApp, tempfile::TempDir) {
    let spell_dict =
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty));
    assert!(
        spell_dict.len() > 800_000,
        "expected full 886K bundled dictionary, got {} words (set FOLIO_DICT_DIR)",
        spell_dict.len()
    );

    let mut open_ms = Vec::with_capacity(10);
    let mut spell_full_ms = Vec::with_capacity(10);
    let mut last_app = None;

    for i in 0..10 {
        let fonts = FontLibrary::load_default();
        let dir = tempdir().expect("tempdir");
        let t_open = Instant::now();
        let (app, _task) = FolioApp::boot_with_config(FolioBootConfig {
            fonts,
            spell_dict: Arc::clone(&spell_dict),
            personal_dict: PersonalDictionary::default(),
            cli_paths: vec![path.to_path_buf()],
            settings_path: Some(dir.path().join("settings.json")),
            citations_db_path: None,
            enable_firefox_watcher: false,
            load_sync_creds: false,
        });
        let t_spell = Instant::now();
        let pane = app.workspace.focused_pane;
        let _ = app.render_pane_frame(pane, 1280.0, 800.0);
        open_ms.push(ms(t_open.elapsed()));

        while app.services.spell_worker.has_pending_work()
            && t_spell.elapsed() < Duration::from_secs(30)
        {
            std::thread::sleep(Duration::from_micros(200));
        }
        spell_full_ms.push(ms(t_spell.elapsed()));

        if i == 9 {
            last_app = Some((app, dir));
        } else {
            let weak_hub = Arc::downgrade(&app.services.index_hub);
            drop(app);
            let wait_drop = Instant::now();
            while weak_hub.upgrade().is_some() && wait_drop.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    let (app, dir) = last_app.expect("last app");
    let (rss_open, hwm_open) = read_proc_mem_mib();
    println!("settled single-app memory: RSS={rss_open:.1} MiB HWM={hwm_open:.1} MiB");
    let doc = app.documents.values().next().expect("open doc").doc.clone();
    let mut save_ms = Vec::with_capacity(10);
    for _ in 0..10 {
        let t = Instant::now();
        let md = doc.read(DocumentBuffer::to_markdown);
        save_ms.push(ms(t.elapsed()));
        std::hint::black_box(md.len());
    }

    summarize("Cold open to first frame (n=10)", &open_ms);
    summarize("Full SpellWorker sweep (n=10)", &spell_full_ms);
    summarize("Full Markdown save (n=10)", &save_ms);
    (app, dir)
}

fn bench_typing_n50(app: &mut FolioApp, label: &str) {
    let phrase = "The quick brown fox jumps over the lazy dog 12345 ";
    let mut e2e_ms = Vec::with_capacity(phrase.len());
    for ch in phrase.chars() {
        let mut s = [0u8; 4];
        let slice = ch.encode_utf8(&mut s);
        let (v, _sm, w, u, _msgs) = drive_single_keystroke(app, slice);
        let tf = Instant::now();
        let _ = app.render_pane_frame(app.workspace.focused_pane, 1280.0, 800.0);
        e2e_ms.push(v + w + u + ms(tf.elapsed()));
    }
    summarize(label, &e2e_ms);
}

fn bench_interactive_n50(app: &mut FolioApp) {
    let pane = app.workspace.focused_pane;
    if !app.inspect_ui_state().panels.outline_open {
        let _ = app.update(Message::ToggleOutline);
    }
    bench_typing_n50(app, "Keystroke + frame, Outline OPEN (n=50)");

    // Open Document Map (n=50): close then time open 50 times
    let mut map_open_ms = Vec::with_capacity(50);
    for _ in 0..50 {
        if app.inspect_ui_state().panels.outline_open {
            let _ = app.update(Message::ToggleOutline);
        }
        let t = Instant::now();
        let _ = app.update(Message::ToggleOutline);
        map_open_ms.push(ms(t.elapsed()));
    }
    summarize("Open Document Map (n=50)", &map_open_ms);

    // Typing with Outline + active Search (n=50)
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    let _ = app.update(Message::SearchQueryChanged("foundations".into()));
    settle_search(app);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    bench_typing_n50(app, "Typing w/ Search + Map (n=50)");

    // Continuous uncached scroll (n=240 @ 120px/f, n=120 @ 360px/f)
    profile_continuous_uncached_scroll(app, pane);

    // Jump to 50 distinct cold blocks across 50%..99% of document (n=50)
    let block_count = app
        .documents
        .values()
        .next()
        .map_or(1, |d| d.doc.read(DocumentBuffer::block_count));
    let _ = app.update(Message::StepFontSize(1.0));
    let start_blk = block_count / 2;
    let span = (block_count.saturating_sub(10))
        .saturating_sub(start_blk)
        .max(50);
    let mut jump_ms = Vec::with_capacity(50);
    for i in 0..50 {
        let target = (start_blk + (span * i) / 50).min(block_count.saturating_sub(1));
        let t = Instant::now();
        let _ = app.update(Message::JumpToBlock(target));
        let _ = app.render_pane_frame(pane, 1280.0, 800.0);
        jump_ms.push(ms(t.elapsed()));
    }
    let _ = app.update(Message::StepFontSize(-1.0));
    summarize("Jump to cold block + frame (n=50)", &jump_ms);
}

fn bench_workers_and_replace_n10_n50(app: &mut FolioApp) {
    let doc = app.documents.values().next().expect("open doc").doc.clone();

    // 1. Full regex search (n=10, cold query_epoch each time)
    wait_workers_idle(app);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Search));
    let _ = app.update(Message::SetSearchMode(SearchPanelMode::Replace));
    let mut search_full_ms = Vec::with_capacity(10);
    let mut expected_hits = 0usize;
    for _ in 0..10 {
        let _ = app.update(Message::SearchQueryChanged(String::new()));
        settle_search(app);
        let t = Instant::now();
        let _ = app.update(Message::SearchQueryChanged("foundations".into()));
        settle_search(app);
        search_full_ms.push(ms(t.elapsed()));
        expected_hits = app.search.matches.len();
    }
    assert!(
        expected_hits >= 90,
        "expected >= 90 matches, got {expected_hits}"
    );
    summarize("Full regex search (n=10)", &search_full_ms);

    // 2. Full Replace All (n=10, alternating foundations <-> bedrock across all matches)
    let mut replace_all_ms = Vec::with_capacity(10);
    for i in 0..10 {
        let (from, to) = if i % 2 == 0 {
            ("foundations", "bedrock")
        } else {
            ("bedrock", "foundations")
        };
        let _ = app.update(Message::SearchQueryChanged(from.into()));
        let _ = app.update(Message::SearchReplacementChanged(to.into()));
        settle_search(app);
        wait_workers_idle(app);
        assert_eq!(app.search.matches.len(), expected_hits);
        let t = Instant::now();
        let _ = app.update(Message::ReplaceAllSearchMatches);
        while app.search.replace_all_in_flight.is_some() && t.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(1));
            let _ = app.update(Message::ConvergenceTick);
        }
        replace_all_ms.push(ms(t.elapsed()));
    }
    wait_workers_idle(app);
    println!("Replace All hit count verified:              {expected_hits} hits/trial");
    summarize("Full Replace All (n=10)", &replace_all_ms);

    // 3. 1-block SpellWorker patch (n=50, search cleared)
    let _ = app.update(Message::SearchQueryChanged(String::new()));
    settle_search(app);
    let mut spell_patch_ms = Vec::with_capacity(50);
    for i in 0..50 {
        let t = Instant::now();
        doc.edit(folio_core::EditOrigin::User, |buf| {
            let ch = if i % 2 == 0 { "a" } else { "b" };
            let _ = buf.insert_text(folio_core::DocPos::new(0, 0), ch);
        });
        while app.services.spell_worker.has_pending_work() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_micros(25));
        }
        spell_patch_ms.push(ms(t.elapsed()));
    }
    summarize("1-block SpellWorker patch (n=50)", &spell_patch_ms);

    // 4. 1-block SearchWorker patch (n=50, active 'foundations' query)
    let _ = app.update(Message::SearchQueryChanged("foundations".into()));
    settle_search(app);
    let mut search_patch_ms = Vec::with_capacity(50);
    for i in 0..50 {
        let t = Instant::now();
        doc.edit(folio_core::EditOrigin::User, |buf| {
            let ch = if i % 2 == 0 { "c" } else { "d" };
            let _ = buf.insert_text(folio_core::DocPos::new(0, 0), ch);
        });
        while app.services.search_worker.has_pending_work() && t.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_micros(25));
        }
        let _ = app.update(Message::ConvergenceTick);
        search_patch_ms.push(ms(t.elapsed()));
    }
    summarize("1-block SearchWorker patch (n=50)", &search_patch_ms);

    // 5. 1-block Replace Focused (n=50, settled)
    let _ = app.update(Message::SearchReplacementChanged("bedrock".into()));
    let mut replace_one_ms = Vec::with_capacity(50);
    for _ in 0..50 {
        let t = Instant::now();
        let _ = app.update(Message::ReplaceFocusedSearchMatch);
        settle_search(app);
        replace_one_ms.push(ms(t.elapsed()));
    }
    summarize("1-block Replace Focused (n=50)", &replace_one_ms);
}

#[test]
#[ignore]
fn profile_scaling_rigorous() {
    let path = PathBuf::from(
        std::env::var("FOLIO_PROFILE_PATH").unwrap_or_else(|_| TORTURE_PATH.to_string()),
    );
    assert!(path.exists(), "missing profile file at {}", path.display());
    println!("=== RIGOROUS SCALING PROFILE: {} ===", path.display());
    let (mut app, _dir) = bench_cold_open_spell_save_n10(&path);
    bench_interactive_n50(&mut app);
    bench_workers_and_replace_n10_n50(&mut app);
    let (rss, hwm) = read_proc_mem_mib();
    println!("final memory: RSS={rss:.1} MiB HWM={hwm:.1} MiB");
}
