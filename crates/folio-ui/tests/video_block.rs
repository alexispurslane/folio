use folio_core::{BlockData, BlockType, DocumentBuffer};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioBootConfig, Message, VideoPlayerAction};
use folio_ui::video_player::{
    VideoMetadata, VideoPlaybackSession, clamp_seek_secs, format_video_time, parse_ffprobe_json,
    probe_and_decode_poster, target_decode_size,
};
use folio_ui::{
    DocumentMapItemVisual, DocumentSignal, FolioApp, VisibleBlockRect, build_document_map,
    compute_document_map_layout,
};
use iced::Size;
use iced_test::{Simulator, selector};
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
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

fn synthesize_test_mp4(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=1.5:size=320x180:rate=15",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg must be available in PATH");
    assert!(status.success(), "ffmpeg synthetic mp4 generation failed");
}

#[test]
fn parse_ffprobe_json_extracts_dimensions_duration_and_fractional_fps() {
    let sample = r#"{
        "streams": [{
            "width": 1920,
            "height": 1080,
            "avg_frame_rate": "30000/1001",
            "duration": "12.5"
        }],
        "format": { "duration": "12.6" }
    }"#;
    let meta = parse_ffprobe_json(sample).expect("valid ffprobe json");
    assert_eq!(meta.width, 1920);
    assert_eq!(meta.height, 1080);
    assert!((meta.duration_secs - 12.5).abs() < 1e-6);
    assert!((meta.fps - (30000.0 / 1001.0)).abs() < 1e-3);

    // Fallback to format.duration when stream duration is missing, and default fps on 0/0.
    let fallback = r#"{
        "streams": [{
            "width": 640,
            "height": 360,
            "avg_frame_rate": "0/0",
            "r_frame_rate": "0/0"
        }],
        "format": { "duration": "4.25" }
    }"#;
    let meta2 = parse_ffprobe_json(fallback).expect("fallback ffprobe json");
    assert!((meta2.duration_secs - 4.25).abs() < 1e-6);
    assert!((meta2.fps - 24.0).abs() < 1e-6);

    assert!(parse_ffprobe_json("{}").is_err());
    assert!(parse_ffprobe_json(r#"{"streams":[{"width":0,"height":100}]}"#).is_err());
    assert!(parse_ffprobe_json(r#"{"streams":[{"width":100,"height":0}]}"#).is_err());

    // Plain decimal fps, zero/negative numerator or denominator, and non-finite rates.
    let plain_fps = parse_ffprobe_json(
        r#"{"streams":[{"width":320,"height":180,"avg_frame_rate":"29.97","duration":"2.0"}]}"#,
    )
    .expect("plain decimal fps");
    assert!((plain_fps.fps - 29.97).abs() < 1e-3);

    for bad_rate in ["0/1", "24/0", "-24/1", "0", "-15", "NaN", "inf"] {
        let json = format!(
            r#"{{"streams":[{{"width":320,"height":180,"avg_frame_rate":"{bad_rate}","duration":"1.0"}}]}}"#
        );
        let m = parse_ffprobe_json(&json).expect("fallback rate");
        assert!(
            (m.fps - 24.0).abs() < 1e-6,
            "rate {bad_rate} must fall back to default 24.0 fps, got {}",
            m.fps
        );
    }
}

#[test]
fn format_video_time_clamp_seek_and_target_decode_size_cover_boundaries() {
    assert_eq!(format_video_time(-5.0), "0:00");
    assert_eq!(format_video_time(f64::NAN), "0:00");
    assert_eq!(format_video_time(f64::INFINITY), "0:00");
    assert_eq!(format_video_time(0.0), "0:00");
    assert_eq!(format_video_time(65.9), "1:05");
    assert_eq!(format_video_time(3661.0), "1:01:01");

    assert_eq!(clamp_seek_secs(-1.0, 10.0), 0.0);
    assert_eq!(clamp_seek_secs(f64::NAN, 10.0), 0.0);
    assert_eq!(clamp_seek_secs(5.0, f64::NAN), 0.0);
    assert_eq!(clamp_seek_secs(5.0, -2.0), 0.0);
    assert_eq!(clamp_seek_secs(5.0, 10.0), 5.0);
    assert_eq!(clamp_seek_secs(12.0, 10.0), 10.0);
    assert_eq!(clamp_seek_secs(2.0, 0.0), 0.0);

    // Keeps small even sizes, scales down width-limited (ultrawide) and height-limited (portrait).
    assert_eq!(target_decode_size(320, 180, 960, 540), (320, 180));
    assert_eq!(target_decode_size(1920, 1080, 960, 540), (960, 540));
    assert_eq!(target_decode_size(2000, 400, 960, 540), (960, 192));
    let (pw, ph) = target_decode_size(1080, 1920, 960, 540);
    assert_eq!(pw % 2, 0);
    assert_eq!(ph % 2, 0);
    assert!(pw <= 960 && ph <= 540);
}

#[test]
fn video_playback_session_probes_plays_seeks_pauses_and_cleans_up_real_mp4() {
    let dir = TempDir::new().expect("tempdir");
    let mp4 = dir.path().join("clip.mp4");
    synthesize_test_mp4(&mp4);

    let loaded = probe_and_decode_poster(&mp4).expect("probe and poster");
    assert_eq!(
        loaded.meta,
        VideoMetadata {
            width: 320,
            height: 180,
            duration_secs: loaded.meta.duration_secs,
            fps: loaded.meta.fps,
        }
    );
    assert!(loaded.meta.duration_secs >= 1.2 && loaded.meta.duration_secs <= 1.8);
    assert_eq!((loaded.decode_w, loaded.decode_h), (320, 180));

    let mut session = VideoPlaybackSession::from_loaded(&loaded);
    assert!(!session.is_playing());
    session.set_muted(true);
    session.play();
    assert!(session.is_playing());

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got_frame = false;
    while Instant::now() < deadline {
        if session.poll_latest_frame() {
            got_frame = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(got_frame, "video playback session must decode live frames");

    session.seek(0.75);
    assert!((session.position_secs() - 0.75).abs() < 0.25);
    session.pause();
    assert!(!session.is_playing());
    drop(session);
}

#[test]
fn video_block_renders_in_doc_map_and_simulator_with_inline_play_mute_and_replace_controls() {
    let dir = TempDir::new().expect("tempdir");
    let mp4 = dir.path().join("demo.mp4");
    synthesize_test_mp4(&mp4);
    let md_path = dir.path().join("doc.md");
    std::fs::write(
        &md_path,
        "# Video Demo\n\n<video src=\"demo.mp4\" title=\"Synthetic Clip\" controls></video>\n",
    )
    .expect("write md");

    // 1. Document map includes a distinct Video visual item.
    let raw_doc = DocumentBuffer::from_markdown(&std::fs::read_to_string(&md_path).unwrap());
    let map = build_document_map(&raw_doc, &[], &HashMap::new());
    let layout = compute_document_map_layout(&map, &BTreeSet::new(), 240.0);
    assert!(
        layout
            .items
            .iter()
            .any(|it| matches!(it.visual, DocumentMapItemVisual::Video { .. })),
        "doc_map must lay out a Video silhouette"
    );

    // 2. FolioApp boots, loads the poster frame, renders inline play/mute controls, and toggles playback.
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![md_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let pane_id = app.inspect_ui_state().focused_pane;

    // Hovering the video block shows "Replace video…".
    let _ = app.update(Message::Document(DocumentSignal::HoverChanged {
        pane_id: pane_id.0,
        hovered: Some(folio_ui::HoveredBlock::bottom(VisibleBlockRect {
            block_idx: 1,
            block_type: BlockType::Video,
            x: 200.0,
            y: 120.0,
            width: 640.0,
            height: 360.0,
            content_indent_x: 0.0,
            content_top_pad_y: 0.0,
            grip_y: 120.0,
        })),
        pointer_window_y: 0.0,
    }));

    let mut toggle_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 820.0),
            app.view(),
        );
        assert!(sim.find("Replace video…").is_ok());
        assert!(sim.find(selector::id("video-toggle-play-1")).is_ok());
        assert!(sim.find(selector::id("video-toggle-mute-1")).is_ok());
        let _ = sim.click(selector::id("video-toggle-play-1"));
        toggle_msgs.extend(sim.into_messages());
    }
    assert!(toggle_msgs.iter().any(|m| matches!(
        m,
        Message::VideoPlayer(VideoPlayerAction::TogglePlay { block_idx: 1, .. })
    )));
    for m in toggle_msgs {
        let _ = app.update(m);
    }
    assert!(app.has_playing_video());

    // Pause cleanly before dropping app.
    let _ = app.update(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
        pane_id,
        block_idx: 1,
    }));
    assert!(!app.has_playing_video());
    let _ = BlockData::Video {
        caption: String::new(),
        path: String::new(),
        raw_edit: None,
    };
}

#[test]
fn video_overlay_syncs_position_on_window_resize_and_captures_surface_clicks() {
    let dir = TempDir::new().expect("tempdir");
    let mp4 = dir.path().join("demo.mp4");
    synthesize_test_mp4(&mp4);
    let md_path = dir.path().join("doc.md");
    std::fs::write(
        &md_path,
        "# Video Demo\n\n<video src=\"demo.mp4\" title=\"Synthetic Clip\" controls></video>\n",
    )
    .expect("write md");

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![md_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();

    // 1. Delivering Window::Resized(1440x900) must immediately sync the pane width
    //    and publish ViewportChanged so the video overlay aligns without needing hover.
    let mut resize_msgs = Vec::new();
    let initial_play_x;
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1440.0, 900.0),
            app.view(),
        );
        initial_play_x = sim
            .find(selector::id("video-toggle-play-1"))
            .expect("initial play button")
            .visible_bounds()
            .expect("initial bounds")
            .x;
        sim.simulate([iced::Event::Window(iced::window::Event::Resized(
            Size::new(1440.0, 900.0),
        ))]);
        resize_msgs.extend(sim.into_messages());
    }
    assert!(
        resize_msgs
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::ViewportChanged { .. }))),
        "Window::Resized must emit DocumentSignal::ViewportChanged to align media overlays, got {resize_msgs:?}"
    );
    for m in resize_msgs {
        let _ = app.update(m);
    }

    let synced_play_x;
    let center_bounds;
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1440.0, 900.0),
            app.view(),
        );
        synced_play_x = sim
            .find(selector::id("video-toggle-play-1"))
            .expect("synced play button")
            .visible_bounds()
            .expect("synced bounds")
            .x;
        center_bounds = sim
            .find(selector::id("video-play-center-1"))
            .expect("center play button")
            .visible_bounds()
            .expect("center bounds");
    }
    assert!(
        (synced_play_x - initial_play_x).abs() > 10.0,
        "after Resized(1440x900) with sidebar open, video overlay must shift from default 1200px viewport estimate to real pane width (initial={initial_play_x}, synced={synced_play_x})"
    );

    // 2. Clicking the video surface off-center (above the bottom control bar) must toggle
    //    playback without leaking the click through to DocumentWidget.
    let off_center_surface = iced::Point::new(
        center_bounds.x + center_bounds.width + 45.0,
        center_bounds.y + center_bounds.height * 0.5,
    );
    let mut surface_msgs = Vec::new();
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1440.0, 900.0),
            app.view(),
        );
        sim.point_at(off_center_surface);
        sim.simulate([
            iced::Event::Mouse(iced::mouse::Event::CursorMoved {
                position: off_center_surface,
            }),
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
                iced::mouse::Button::Left,
            )),
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
                iced::mouse::Button::Left,
            )),
        ]);
        surface_msgs.extend(sim.into_messages());
    }
    assert!(
        surface_msgs.iter().any(|m| matches!(
            m,
            Message::VideoPlayer(VideoPlayerAction::TogglePlay { block_idx: 1, .. })
        )),
        "clicking video surface must emit TogglePlay, got {surface_msgs:?}"
    );
    assert!(
        !surface_msgs.iter().any(|m| matches!(
            m,
            Message::Document(DocumentSignal::Focused { .. } | DocumentSignal::LeftPressed { .. })
        )),
        "clicking video surface must not leak through to DocumentWidget, got {surface_msgs:?}"
    );
}

#[test]
fn regression_active_stream_pause_kills_slow_ffmpeg_immediately_without_blocking_ui() {
    let dir = TempDir::new().expect("tempdir");
    let mp4 = dir.path().join("slow_1fps.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=duration=5:size=160x90:rate=1",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
        ])
        .arg(&mp4)
        .status()
        .expect("ffmpeg must be available in PATH");
    assert!(status.success(), "ffmpeg 1fps mp4 synthesis failed");

    let loaded = probe_and_decode_poster(&mp4).expect("probe 1fps clip");
    let mut session = VideoPlaybackSession::from_loaded(&loaded);
    session.set_muted(true);
    session.play();

    // Wait for frame 1 so `ffmpeg -re` is now sleeping ~1.0s before emitting frame 2.
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !session.poll_latest_frame() {
        std::thread::sleep(Duration::from_millis(15));
    }

    let t0 = Instant::now();
    session.pause();
    let elapsed = t0.elapsed();
    assert!(
        elapsed < Duration::from_millis(300),
        "VideoPlaybackSession::pause() blocked UI thread for {elapsed:?} waiting on ffmpeg -re"
    );
}

#[test]
fn regression_video_session_follows_block_id_across_edits_above_and_stops_on_delete_or_close() {
    let dir = TempDir::new().expect("tempdir");
    let mp4 = dir.path().join("demo.mp4");
    synthesize_test_mp4(&mp4);
    let md_path = dir.path().join("doc.md");
    std::fs::write(
        &md_path,
        "# Video Demo\n\n<video src=\"demo.mp4\" title=\"Clip\" controls></video>\n",
    )
    .expect("write md");

    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![md_path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.flush_background_workers_sync();
    let pane_id = app.inspect_ui_state().focused_pane;

    // 1. Start muted playback on block 1.
    let _ = app.update(Message::VideoPlayer(VideoPlayerAction::ToggleMute {
        pane_id,
        block_idx: 1,
    }));
    let _ = app.update(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
        pane_id,
        block_idx: 1,
    }));
    assert!(app.has_playing_video());

    // 2. Insert a new block above the video (shifting video from block_idx 1 -> 2).
    //    Toggling play at the new index 2 must pause the SAME session (not orphan block 1).
    let doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
    app.documents[&doc_id]
        .doc
        .edit(folio_core::EditOrigin::User, |doc| {
            doc.insert_block(
                1,
                BlockData::Text {
                    text: "Inserted above".into(),
                },
                folio_core::DocPos::new(1, 0),
            );
        });
    let _ = app.update(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
        pane_id,
        block_idx: 2,
    }));
    assert!(
        !app.has_playing_video(),
        "video session must follow stable BlockId across edits above instead of orphaning a stuck playing session"
    );

    // 3. Resume playback at block 2, then delete the video block -> Tick must prune and stop playback.
    let _ = app.update(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
        pane_id,
        block_idx: 2,
    }));
    assert!(app.has_playing_video());
    app.documents[&doc_id]
        .doc
        .edit(folio_core::EditOrigin::User, |doc| {
            let _ = doc.delete_block(2, folio_core::DocPos::new(1, 0));
        });
    let _ = app.update(Message::VideoPlayer(VideoPlayerAction::Tick));
    assert!(
        !app.has_playing_video(),
        "deleting a playing video block must stop and prune its playback session"
    );
}

#[test]
fn r15_video_guards_leading_dash_flag_injection_and_surfaces_decoder_error_without_faking_eof() {
    use folio_ui::video_player::{LoadedVideo, safe_ffmpeg_input_path};
    use iced::widget::image;

    // 1. Relative filenames starting with `-` must be prefixed with `./` so FFmpeg tools never parse them as flags.
    assert_eq!(
        safe_ffmpeg_input_path(Path::new("-clip.mp4")).as_ref(),
        Path::new("./-clip.mp4")
    );
    assert_eq!(
        safe_ffmpeg_input_path(Path::new("-dir/clip.mp4")).as_ref(),
        Path::new("./-dir/clip.mp4")
    );
    assert_eq!(
        safe_ffmpeg_input_path(Path::new("/tmp/-clip.mp4")).as_ref(),
        Path::new("/tmp/-clip.mp4")
    );
    assert_eq!(
        safe_ffmpeg_input_path(Path::new("normal.mp4")).as_ref(),
        Path::new("normal.mp4")
    );

    // 2. Probing a leading-dash filename must pass `-i` and never fail with ffprobe's "Unrecognized option".
    let err = probe_and_decode_poster(Path::new("-definitely-not-a-flag.mp4"))
        .expect_err("missing file must error");
    assert!(
        !err.contains("Unrecognized option"),
        "R-15: ffprobe parsed leading-dash filename as CLI option: {err}"
    );

    // 3. Decoder failure on a broken/missing video must surface `last_error()` and NOT fake EOF by jumping to duration.
    let broken = LoadedVideo {
        path: Path::new("/nonexistent/folio-r15-broken-video.mp4").to_path_buf(),
        meta: VideoMetadata {
            width: 320,
            height: 180,
            duration_secs: 12.0,
            fps: 24.0,
        },
        decode_w: 320,
        decode_h: 180,
        poster: image::Handle::from_rgba(2, 2, vec![0u8; 16]),
    };
    let mut session = VideoPlaybackSession::from_loaded(&broken);
    session.set_muted(true);
    session.play();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && session.is_playing() {
        let _ = session.poll_latest_frame();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(!session.is_playing(), "errored stream must stop playing");
    assert!(
        session.position_secs() < 1.0,
        "R-15: decoder failure must not jump position_secs to duration_secs (EOF), got {}",
        session.position_secs()
    );
    assert!(
        session.last_error().is_some(),
        "R-15: decoder failure must surface an error message via VideoPlaybackSession::last_error()"
    );
}
