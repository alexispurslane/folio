//! Out-of-process FFmpeg/FFprobe video decoder and inline playback session for embedded
//! `BlockData::Video` blocks.
//!
//! Decodes poster frames on load and streams real-time RGBA frames from a paced `ffmpeg` worker
//! while playing, with optional `ffplay -nodisp` audio and guaranteed child cleanup on `Drop`.

use std::borrow::Cow;
use iced::widget::image;
#[cfg(not(target_arch = "wasm32"))]
use std::io::Read;
use std::path::{Path, PathBuf};
#[cfg(not(target_arch = "wasm32"))]
use std::process::{Child, Command, Stdio};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::thread::{self, JoinHandle};

#[cfg(not(target_arch = "wasm32"))]
const MAX_DECODE_WIDTH: u32 = 960;
#[cfg(not(target_arch = "wasm32"))]
const MAX_DECODE_HEIGHT: u32 = 540;
const DEFAULT_FPS: f64 = 24.0;
#[cfg(not(target_arch = "wasm32"))]
const MAX_PLAYBACK_FPS: f64 = 30.0;

/// Metadata extracted from `ffprobe` for one video file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoMetadata {
    pub width: u32,
    pub height: u32,
    pub duration_secs: f64,
    pub fps: f64,
}

/// Cached poster frame and video stream dimensions loaded for a video path.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedVideo {
    pub path: PathBuf,
    pub meta: VideoMetadata,
    pub decode_w: u32,
    pub decode_h: u32,
    pub poster: image::Handle,
}

/// Parses `ffprobe -of json` output into [`VideoMetadata`].
pub fn parse_ffprobe_json(json: &str) -> Result<VideoMetadata, String> {
    let val: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("invalid ffprobe JSON: {e}"))?;
    let stream = val
        .get("streams")
        .and_then(|s| s.as_array())
        .and_then(|arr| arr.first())
        .ok_or_else(|| "no video stream found".to_owned())?;

    let width = stream
        .get("width")
        .and_then(serde_json::Value::as_u64)
        .and_then(|w| u32::try_from(w).ok())
        .filter(|&w| w > 0)
        .ok_or_else(|| "missing or zero video width".to_owned())?;
    let height = stream
        .get("height")
        .and_then(serde_json::Value::as_u64)
        .and_then(|h| u32::try_from(h).ok())
        .filter(|&h| h > 0)
        .ok_or_else(|| "missing or zero video height".to_owned())?;

    let duration_secs = parse_json_f64(stream.get("duration"))
        .or_else(|| {
            val.get("format")
                .and_then(|f| parse_json_f64(f.get("duration")))
        })
        .unwrap_or(0.0)
        .max(0.0);

    let fps = parse_rate_str(stream.get("avg_frame_rate").and_then(|v| v.as_str()))
        .or_else(|| parse_rate_str(stream.get("r_frame_rate").and_then(|v| v.as_str())))
        .unwrap_or(DEFAULT_FPS)
        .clamp(1.0, 60.0);

    Ok(VideoMetadata {
        width,
        height,
        duration_secs,
        fps,
    })
}

fn parse_json_f64(val: Option<&serde_json::Value>) -> Option<f64> {
    let v = val?;
    let n = v
        .as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
    n.is_finite().then_some(n)
}

fn parse_rate_str(raw: Option<&str>) -> Option<f64> {
    let s = raw?.trim();
    if let Some((num_s, den_s)) = s.split_once('/') {
        let num = num_s.trim().parse::<f64>().ok()?;
        let den = den_s.trim().parse::<f64>().ok()?;
        if num > 0.0 && den > 0.0 && num.is_finite() && den.is_finite() {
            return Some(num / den);
        }
        return None;
    }
    let val = s.parse::<f64>().ok()?;
    (val > 0.0 && val.is_finite()).then_some(val)
}

/// Formats a playback position in seconds as `M:SS` or `H:MM:SS`.
pub fn format_video_time(secs: f64) -> String {
    let total = if secs.is_finite() {
        secs.max(0.0).floor() as u64
    } else {
        0
    };
    let hours = total / 3600;
    let mins = (total % 3600) / 60;
    let rem = total % 60;
    if hours > 0 {
        format!("{hours}:{mins:02}:{rem:02}")
    } else {
        format!("{mins}:{rem:02}")
    }
}

/// Clamps a seek target in seconds to `[0.0, duration_secs]`.
pub fn clamp_seek_secs(target_secs: f64, duration_secs: f64) -> f64 {
    if !target_secs.is_finite() || !duration_secs.is_finite() || duration_secs <= 0.0 {
        return 0.0;
    }
    target_secs.clamp(0.0, duration_secs)
}

/// Computes an aspect-preserving, even-dimension decode target within `max_w x max_h`.
pub fn target_decode_size(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    let sw = f64::from(src_w.max(2));
    let sh = f64::from(src_h.max(2));
    let mw = f64::from(max_w.max(2));
    let mh = f64::from(max_h.max(2));
    let scale = (mw / sw).min(mh / sh).min(1.0);
    let even = |v: f64| (((v.round() as u32).max(2)) / 2) * 2;
    (even(sw * scale), even(sh * scale))
}

/// Guards relative filenames starting with `-` against CLI flag injection in FFmpeg tools.
pub fn safe_ffmpeg_input_path(path: &Path) -> Cow<'_, Path> {
    if path.is_relative() && path.as_os_str().as_encoded_bytes().starts_with(b"-") {
        Cow::Owned(Path::new(".").join(path))
    } else {
        Cow::Borrowed(path)
    }
}

/// Probes `path` with `ffprobe` and decodes its first frame into a poster `image::Handle`.
#[cfg(target_arch = "wasm32")]
pub fn probe_and_decode_poster(_path: &Path) -> Result<LoadedVideo, String> {
    Err("Embedded FFmpeg video decoding is unavailable in WebAssembly builds".to_owned())
}

/// Probes `path` with `ffprobe` and decodes its first frame into a poster `image::Handle`.
#[cfg(not(target_arch = "wasm32"))]
pub fn probe_and_decode_poster(path: &Path) -> Result<LoadedVideo, String> {
    let safe_path = safe_ffmpeg_input_path(path);
    let probe = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height,avg_frame_rate,r_frame_rate,duration",
            "-show_entries",
            "format=duration",
            "-of",
            "json",
            "-i",
        ])
        .arg(safe_path.as_ref())
        .output()
        .map_err(|e| format!("failed to launch ffprobe: {e}"))?;
    if !probe.status.success() {
        let stderr = String::from_utf8_lossy(&probe.stderr);
        return Err(format!("ffprobe failed: {}", stderr.trim()));
    }
    let stdout = String::from_utf8(probe.stdout)
        .map_err(|e| format!("ffprobe non-utf8 output: {e}"))?;
    let meta = parse_ffprobe_json(&stdout)?;
    let (decode_w, decode_h) =
        target_decode_size(meta.width, meta.height, MAX_DECODE_WIDTH, MAX_DECODE_HEIGHT);
    let poster = decode_single_frame_handle(path, 0.0, decode_w, decode_h)?;
    Ok(LoadedVideo {
        path: path.to_path_buf(),
        meta,
        decode_w,
        decode_h,
        poster,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_single_frame_rgba(
    path: &Path,
    position_secs: f64,
    decode_w: u32,
    decode_h: u32,
) -> Result<Vec<u8>, String> {
    let scale_filter = format!("scale={decode_w}:{decode_h}");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error"]);
    if position_secs > 0.01 {
        cmd.args(["-ss", &format!("{position_secs:.3}")]);
    }
    let safe_path = safe_ffmpeg_input_path(path);
    let output = cmd
        .arg("-i")
        .arg(safe_path.as_ref())
        .args([
            "-frames:v",
            "1",
            "-vf",
            &scale_filter,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-",
        ])
        .output()
        .map_err(|e| format!("failed to launch ffmpeg: {e}"))?;
    let expected = (decode_w as usize) * (decode_h as usize) * 4;
    if !output.status.success() || output.stdout.len() < expected {
        return Err("ffmpeg did not produce a complete RGBA frame".to_owned());
    }
    Ok(output.stdout[..expected].to_vec())
}

#[cfg(not(target_arch = "wasm32"))]
fn decode_single_frame_handle(
    path: &Path,
    position_secs: f64,
    decode_w: u32,
    decode_h: u32,
) -> Result<image::Handle, String> {
    let rgba = decode_single_frame_rgba(path, position_secs, decode_w, decode_h)?;
    Ok(image::Handle::from_rgba(decode_w, decode_h, rgba))
}

#[derive(Default)]
#[cfg(not(target_arch = "wasm32"))]
struct StreamShared {
    latest_rgba: Option<Vec<u8>>,
    recycle_rgba: Option<Vec<u8>>,
    position_secs: f64,
    finished: bool,
    error: Option<String>,
}

#[cfg(not(target_arch = "wasm32"))]
struct ActiveStream {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<StreamShared>>,
    video_child: Arc<Mutex<Option<Child>>>,
    audio_child: Option<Child>,
    worker: Option<JoinHandle<()>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ActiveStream {
    fn stop_and_cleanup(&mut self) {
        self.stop.store(true, Ordering::Release);
        // Kill both subprocesses before joining the decode worker so a slow `ffmpeg -re`
        // wait or stalled container immediately unblocks `stdout.read_exact` with EOF.
        let mut video_child = self
            .video_child
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(ref mut child) = video_child {
            let _ = child.kill();
        }
        let mut audio_child = self.audio_child.take();
        if let Some(ref mut audio) = audio_child {
            let _ = audio.kill();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if let Some(mut child) = video_child {
            let _ = child.wait();
        }
        if let Some(mut audio) = audio_child {
            let _ = audio.wait();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.stop_and_cleanup();
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct PendingPausedSeek {
    seq: u64,
    rgba: Vec<u8>,
}

/// Interactive playback session for one embedded Video block (unsupported stub on `wasm32`).
#[cfg(target_arch = "wasm32")]
pub struct VideoPlaybackSession {
    path: PathBuf,
    meta: VideoMetadata,
    poster: image::Handle,
    muted: bool,
    last_error: Option<String>,
}

#[cfg(target_arch = "wasm32")]
impl VideoPlaybackSession {
    pub fn from_loaded(loaded: &LoadedVideo) -> Self {
        Self {
            path: loaded.path.clone(),
            meta: loaded.meta,
            poster: loaded.poster.clone(),
            muted: false,
            last_error: Some("Video playback requires desktop FFmpeg".to_owned()),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_playing(&self) -> bool {
        false
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn has_pending_seek(&self) -> bool {
        false
    }

    pub fn needs_tick(&self) -> bool {
        false
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn position_secs(&self) -> f64 {
        0.0
    }

    pub fn duration_secs(&self) -> f64 {
        self.meta.duration_secs
    }

    pub fn current_frame(&self) -> &image::Handle {
        &self.poster
    }

    pub fn set_muted(&mut self, muted: bool) {
        self.muted = muted;
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
    }

    pub fn play(&mut self) {}

    pub fn pause(&mut self) {}

    pub fn toggle_play(&mut self) {}

    pub fn seek(&mut self, _target_secs: f64) {}

    pub fn poll_latest_frame(&mut self) -> bool {
        false
    }
}

/// Interactive playback session for one embedded Video block.
#[cfg(not(target_arch = "wasm32"))]
pub struct VideoPlaybackSession {
    path: PathBuf,
    meta: VideoMetadata,
    decode_w: u32,
    decode_h: u32,
    poster: image::Handle,
    current_frame: image::Handle,
    position_secs: f64,
    playing: bool,
    muted: bool,
    last_error: Option<String>,
    stream: Option<ActiveStream>,
    seek_seq: Arc<AtomicU64>,
    completed_seek_seq: Arc<AtomicU64>,
    pending_seek: Arc<Mutex<Option<PendingPausedSeek>>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl VideoPlaybackSession {
    pub fn from_loaded(loaded: &LoadedVideo) -> Self {
        Self {
            path: loaded.path.clone(),
            meta: loaded.meta,
            decode_w: loaded.decode_w,
            decode_h: loaded.decode_h,
            poster: loaded.poster.clone(),
            current_frame: loaded.poster.clone(),
            position_secs: 0.0,
            playing: false,
            muted: false,
            last_error: None,
            stream: None,
            seek_seq: Arc::new(AtomicU64::new(0)),
            completed_seek_seq: Arc::new(AtomicU64::new(0)),
            pending_seek: Arc::new(Mutex::new(None)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns `true` while an asynchronous paused seek frame decode is still in flight.
    pub fn has_pending_seek(&self) -> bool {
        self.completed_seek_seq.load(Ordering::Acquire) < self.seek_seq.load(Ordering::Acquire)
            || self
                .pending_seek
                .lock()
                .ok()
                .is_some_and(|slot| slot.is_some())
    }

    /// Returns `true` when this session needs periodic frame polling (`playing` or pending seek).
    pub fn needs_tick(&self) -> bool {
        self.playing || self.has_pending_seek()
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn position_secs(&self) -> f64 {
        self.position_secs
    }

    pub fn duration_secs(&self) -> f64 {
        self.meta.duration_secs
    }

    pub fn current_frame(&self) -> &image::Handle {
        &self.current_frame
    }

    pub fn set_muted(&mut self, muted: bool) {
        if self.muted == muted {
            return;
        }
        self.muted = muted;
        if self.playing {
            self.restart_stream_at(self.position_secs);
        }
    }

    pub fn toggle_mute(&mut self) {
        self.set_muted(!self.muted);
    }

    pub fn play(&mut self) {
        if self.playing {
            return;
        }
        if self.meta.duration_secs > 0.0 && self.position_secs >= self.meta.duration_secs - 0.05 {
            self.position_secs = 0.0;
        }
        self.cancel_paused_seek();
        self.last_error = None;
        self.playing = true;
        self.restart_stream_at(self.position_secs);
    }

    pub fn pause(&mut self) {
        if !self.playing {
            return;
        }
        let _ = self.poll_latest_frame();
        self.playing = false;
        self.stream = None;
    }

    pub fn toggle_play(&mut self) {
        if self.playing {
            self.pause();
        } else {
            self.play();
        }
    }

    fn cancel_paused_seek(&self) {
        let next = self.seek_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.completed_seek_seq.fetch_max(next, Ordering::AcqRel);
        if let Ok(mut slot) = self.pending_seek.lock() {
            *slot = None;
        }
    }

    pub fn seek(&mut self, target_secs: f64) {
        let clamped = clamp_seek_secs(target_secs, self.meta.duration_secs);
        self.position_secs = clamped;
        self.last_error = None;
        if self.playing {
            self.restart_stream_at(clamped);
        } else if clamped <= 0.01 {
            self.cancel_paused_seek();
            self.current_frame = self.poster.clone();
        } else {
            let seq = self.seek_seq.fetch_add(1, Ordering::AcqRel) + 1;
            let seek_seq = Arc::clone(&self.seek_seq);
            let completed_seq = Arc::clone(&self.completed_seek_seq);
            let pending = Arc::clone(&self.pending_seek);
            let path = self.path.clone();
            let (decode_w, decode_h) = (self.decode_w, self.decode_h);
            let spawned = thread::Builder::new()
                .name("folio-video-seek".into())
                .spawn(move || {
                    if seek_seq.load(Ordering::Acquire) == seq
                        && let Ok(rgba) =
                            decode_single_frame_rgba(&path, clamped, decode_w, decode_h)
                        && seek_seq.load(Ordering::Acquire) == seq
                        && let Ok(mut slot) = pending.lock()
                    {
                        *slot = Some(PendingPausedSeek { seq, rgba });
                    }
                    completed_seq.fetch_max(seq, Ordering::AcqRel);
                });
            if spawned.is_err() {
                self.completed_seek_seq.fetch_max(seq, Ordering::AcqRel);
            }
        }
    }

    /// Pulls the newest decoded frame from the background worker. Returns `true` when the
    /// displayed frame or playback state changed.
    pub fn poll_latest_frame(&mut self) -> bool {
        let mut changed = false;
        let current_seek = self.seek_seq.load(Ordering::Acquire);
        let ready_seek = self
            .pending_seek
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(seek_frame) = ready_seek
            && seek_frame.seq == current_seek
            && !self.playing
        {
            self.current_frame =
                image::Handle::from_rgba(self.decode_w, self.decode_h, seek_frame.rgba);
            changed = true;
        }

        let Some(ref active) = self.stream else {
            return changed;
        };
        let (next_rgba, next_pos, finished, error) = {
            let Ok(mut guard) = active.shared.lock() else {
                return changed;
            };
            (
                guard.latest_rgba.take(),
                guard.position_secs,
                guard.finished,
                guard.error.take(),
            )
        };
        if let Some(rgba) = next_rgba {
            let new_frame = image::Handle::from_rgba(self.decode_w, self.decode_h, rgba);
            let old_frame = std::mem::replace(&mut self.current_frame, new_frame);
            if old_frame != self.poster
                && let iced::advanced::image::Handle::Rgba { pixels, .. } = old_frame
                && let Ok(mut_bytes) = pixels.try_into_mut()
            {
                let expected = (self.decode_w as usize) * (self.decode_h as usize) * 4;
                if mut_bytes.len() == expected
                    && let Ok(mut guard) = active.shared.lock()
                    && guard.recycle_rgba.is_none()
                {
                    guard.recycle_rgba = Some(Vec::from(mut_bytes));
                }
            }
            self.position_secs = clamp_seek_secs(next_pos, self.meta.duration_secs);
            changed = true;
        }
        if finished || error.is_some() {
            self.playing = false;
            if let Some(err) = error {
                self.last_error = Some(err);
            } else if finished && self.meta.duration_secs > 0.0 {
                self.position_secs = self.meta.duration_secs;
            }
            self.stream = None;
            changed = true;
        }
        changed
    }

    fn abort_failed_stream_spawn(&mut self, audio_child: Option<Child>, err: std::io::Error) {
        if let Some(mut audio) = audio_child {
            let _ = audio.kill();
            let _ = audio.wait();
        }
        self.playing = false;
        self.last_error = Some(format!("failed to start video decoder thread: {err}"));
        self.stream = None;
    }

    fn restart_stream_at(&mut self, start_secs: f64) {
        self.stream = None;
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(StreamShared {
            latest_rgba: None,
            recycle_rgba: None,
            position_secs: start_secs,
            finished: false,
            error: None,
        }));
        let video_child: Arc<Mutex<Option<Child>>> = Arc::new(Mutex::new(None));

        let safe_path = safe_ffmpeg_input_path(&self.path);
        let audio_child = if !self.muted {
            Command::new("ffplay")
                .args([
                    "-v",
                    "error",
                    "-nodisp",
                    "-autoexit",
                    "-vn",
                    "-ss",
                    &format!("{start_secs:.3}"),
                    "-i",
                ])
                .arg(safe_path.as_ref())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        } else {
            None
        };

        let job = DecodeJob {
            path: self.path.clone(),
            start_secs,
            decode_w: self.decode_w,
            decode_h: self.decode_h,
            playback_fps: self.meta.fps.clamp(1.0, MAX_PLAYBACK_FPS),
        };
        let stop_bg = Arc::clone(&stop);
        let shared_bg = Arc::clone(&shared);
        let video_child_bg = Arc::clone(&video_child);
        match thread::Builder::new()
            .name("folio-video-decode".into())
            .spawn(move || {
                run_video_decode_loop(&job, &stop_bg, &shared_bg, &video_child_bg);
            }) {
            Ok(worker) => {
                self.stream = Some(ActiveStream {
                    stop,
                    shared,
                    video_child,
                    audio_child,
                    worker: Some(worker),
                });
            }
            Err(err) => {
                self.abort_failed_stream_spawn(audio_child, err);
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct DecodeJob {
    path: PathBuf,
    start_secs: f64,
    decode_w: u32,
    decode_h: u32,
    playback_fps: f64,
}

#[cfg(not(target_arch = "wasm32"))]
fn run_video_decode_loop(
    job: &DecodeJob,
    stop: &AtomicBool,
    shared: &Mutex<StreamShared>,
    video_child: &Mutex<Option<Child>>,
) {
    if stop.load(Ordering::Acquire) {
        return;
    }
    let vf = format!(
        "scale={}:{},fps={:.3}",
        job.decode_w, job.decode_h, job.playback_fps
    );
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-re"]);
    if job.start_secs > 0.01 {
        cmd.args(["-ss", &format!("{:.3}", job.start_secs)]);
    }
    let safe_path = safe_ffmpeg_input_path(&job.path);
    let mut child = match cmd
        .arg("-i")
        .arg(safe_path.as_ref())
        .args(["-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            if let Ok(mut s) = shared.lock() {
                s.error = Some(format!("failed to launch ffmpeg: {err}"));
            }
            return;
        }
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        if let Ok(mut s) = shared.lock() {
            s.error = Some("ffmpeg stdout pipe unavailable".to_owned());
        }
        return;
    };

    if let Ok(mut slot) = video_child.lock() {
        if stop.load(Ordering::Acquire) {
            drop(slot);
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        *slot = Some(child);
    }

    let frame_bytes = (job.decode_w as usize) * (job.decode_h as usize) * 4;
    let mut buf = vec![0u8; frame_bytes];
    let mut frame_index = 0u64;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        frame_index += 1;
        let pos = job.start_secs + (frame_index as f64) / job.playback_fps;
        let recycled = if let Ok(mut s) = shared.lock() {
            let displaced = s.latest_rgba.replace(buf);
            s.position_secs = pos;
            displaced.or_else(|| s.recycle_rgba.take())
        } else {
            break;
        };
        buf = recycled.unwrap_or_else(|| vec![0u8; frame_bytes]);
        if buf.len() != frame_bytes {
            buf.resize(frame_bytes, 0);
        }
    }

    let exit_ok = if let Ok(mut slot) = video_child.lock() {
        if let Some(mut child) = slot.take() {
            if stop.load(Ordering::Acquire) {
                let _ = child.kill();
            }
            child.wait().is_ok_and(|st| st.success())
        } else {
            false
        }
    } else {
        false
    };
    if !stop.load(Ordering::Acquire)
        && let Ok(mut s) = shared.lock()
    {
        if exit_ok {
            s.finished = true;
        } else {
            s.error = Some("ffmpeg decoder exited with an error".to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r15_abort_failed_stream_spawn_stops_playing_and_records_error() {
        let loaded = LoadedVideo {
            path: PathBuf::from("clip.mp4"),
            meta: VideoMetadata {
                width: 320,
                height: 180,
                duration_secs: 5.0,
                fps: 24.0,
            },
            decode_w: 320,
            decode_h: 180,
            poster: image::Handle::from_rgba(2, 2, vec![0u8; 16]),
        };
        let mut session = VideoPlaybackSession::from_loaded(&loaded);
        session.playing = true;
        session.abort_failed_stream_spawn(None, std::io::Error::other("resource limit"));
        assert!(!session.is_playing(), "spawn failure must clear playing flag");
        assert!(!session.needs_tick(), "spawn failure must stop 33ms tick timer");
        assert!(session.last_error().is_some(), "spawn failure must record error");
    }
}
