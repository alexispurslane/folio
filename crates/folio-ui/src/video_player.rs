//! Out-of-process FFmpeg/FFprobe video decoder and inline playback session for embedded
//! `BlockData::Video` blocks.
//!
//! Decodes poster frames on load and streams real-time RGBA frames from a paced `ffmpeg` worker
//! while playing, with optional `ffplay -nodisp` audio and guaranteed child cleanup on `Drop`.

use iced::widget::image;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

const MAX_DECODE_WIDTH: u32 = 960;
const MAX_DECODE_HEIGHT: u32 = 540;
const DEFAULT_FPS: f64 = 24.0;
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
#[derive(Debug, Clone)]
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

/// Probes `path` with `ffprobe` and decodes its first frame into a poster `image::Handle`.
pub fn probe_and_decode_poster(path: &Path) -> Result<LoadedVideo, String> {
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
        ])
        .arg(path)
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

fn decode_single_frame_handle(
    path: &Path,
    position_secs: f64,
    decode_w: u32,
    decode_h: u32,
) -> Result<image::Handle, String> {
    let scale_filter = format!("scale={decode_w}:{decode_h}");
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error"]);
    if position_secs > 0.01 {
        cmd.args(["-ss", &format!("{position_secs:.3}")]);
    }
    let output = cmd
        .arg("-i")
        .arg(path)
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
    let rgba = output.stdout[..expected].to_vec();
    Ok(image::Handle::from_rgba(decode_w, decode_h, rgba))
}

#[derive(Default)]
struct StreamShared {
    latest_rgba: Option<Vec<u8>>,
    position_secs: f64,
    finished: bool,
}

struct ActiveStream {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<StreamShared>>,
    audio_child: Option<Child>,
    worker: Option<JoinHandle<()>>,
}

impl ActiveStream {
    fn stop_and_cleanup(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(mut audio) = self.audio_child.take() {
            let _ = audio.kill();
            let _ = audio.wait();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ActiveStream {
    fn drop(&mut self) {
        self.stop_and_cleanup();
    }
}

/// Interactive playback session for one embedded Video block.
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
    stream: Option<ActiveStream>,
}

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
            stream: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_playing(&self) -> bool {
        self.playing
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

    pub fn seek(&mut self, target_secs: f64) {
        let clamped = clamp_seek_secs(target_secs, self.meta.duration_secs);
        self.position_secs = clamped;
        if self.playing {
            self.restart_stream_at(clamped);
        } else if clamped <= 0.01 {
            self.current_frame = self.poster.clone();
        } else if let Ok(frame) =
            decode_single_frame_handle(&self.path, clamped, self.decode_w, self.decode_h)
        {
            self.current_frame = frame;
        }
    }

    /// Pulls the newest decoded frame from the background worker. Returns `true` when the
    /// displayed frame or playback state changed.
    pub fn poll_latest_frame(&mut self) -> bool {
        let Some(ref active) = self.stream else {
            return false;
        };
        let (next_rgba, next_pos, finished) = {
            let Ok(mut guard) = active.shared.lock() else {
                return false;
            };
            (guard.latest_rgba.take(), guard.position_secs, guard.finished)
        };
        let mut changed = false;
        if let Some(rgba) = next_rgba {
            self.current_frame = image::Handle::from_rgba(self.decode_w, self.decode_h, rgba);
            self.position_secs = clamp_seek_secs(next_pos, self.meta.duration_secs);
            changed = true;
        }
        if finished {
            self.playing = false;
            if self.meta.duration_secs > 0.0 {
                self.position_secs = self.meta.duration_secs;
            }
            self.stream = None;
            changed = true;
        }
        changed
    }

    fn restart_stream_at(&mut self, start_secs: f64) {
        self.stream = None;
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(StreamShared {
            latest_rgba: None,
            position_secs: start_secs,
            finished: false,
        }));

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
                ])
                .arg(&self.path)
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
        let worker = thread::Builder::new()
            .name("folio-video-decode".into())
            .spawn(move || {
                run_video_decode_loop(&job, &stop_bg, &shared_bg);
            })
            .ok();

        self.stream = Some(ActiveStream {
            stop,
            shared,
            audio_child,
            worker,
        });
    }
}

struct DecodeJob {
    path: PathBuf,
    start_secs: f64,
    decode_w: u32,
    decode_h: u32,
    playback_fps: f64,
}

fn run_video_decode_loop(job: &DecodeJob, stop: &AtomicBool, shared: &Mutex<StreamShared>) {
    let vf = format!(
        "scale={}:{},fps={:.3}",
        job.decode_w, job.decode_h, job.playback_fps
    );
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-re"]);
    if job.start_secs > 0.01 {
        cmd.args(["-ss", &format!("{:.3}", job.start_secs)]);
    }
    let Ok(mut child) = cmd
        .arg("-i")
        .arg(&job.path)
        .args(["-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgba", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        if let Ok(mut s) = shared.lock() {
            s.finished = true;
        }
        return;
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        if let Ok(mut s) = shared.lock() {
            s.finished = true;
        }
        return;
    };

    let frame_bytes = (job.decode_w as usize) * (job.decode_h as usize) * 4;
    let mut frame_index = 0u64;
    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let mut buf = vec![0u8; frame_bytes];
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        frame_index += 1;
        let pos = job.start_secs + (frame_index as f64) / job.playback_fps;
        if let Ok(mut s) = shared.lock() {
            s.latest_rgba = Some(buf);
            s.position_secs = pos;
        }
    }

    let _ = child.kill();
    let _ = child.wait();
    if !stop.load(Ordering::Acquire)
        && let Ok(mut s) = shared.lock()
    {
        s.finished = true;
    }
}
