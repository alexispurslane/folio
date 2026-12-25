//! Inline playable Video block lifecycle, poster loading, playback actions, and control bar view.

use super::{CachedImage, FolioApp, Message, WorkerEvent};
use crate::doc_map::VIRTUAL_WINDOW_BLOCK_THRESHOLD;
use crate::doc_widget::LiveTabModel;
use crate::icons;
use crate::kit;
use crate::render_list::{VisibleImageRect, VisibleVideoRect, compute_image_display_rect};
use crate::video_player::{
    LoadedVideo, VideoPlaybackSession, format_video_time, probe_and_decode_poster,
};
use crate::workspace::{DocId, PaneId, TabId};
use folio_core::BlockData;
use iced::widget::{
    Id, button, column, container, image, mouse_area, opaque, row, slider, space, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Task, Vector};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Playback, seek, mute, replace, and frame-tick actions for embedded Video blocks.
#[derive(Debug, Clone)]
pub enum VideoPlayerAction {
    TogglePlay {
        pane_id: PaneId,
        block_idx: usize,
    },
    Seek {
        pane_id: PaneId,
        block_idx: usize,
        position_secs: f64,
    },
    ToggleMute {
        pane_id: PaneId,
        block_idx: usize,
    },
    ReplaceVideo {
        pane_id: PaneId,
        block_idx: usize,
    },
    Tick,
}

fn locate_live_video_block_idx(
    doc: &folio_core::DocumentBuffer,
    block_id: u64,
    visible_hit: Option<usize>,
    hint: usize,
) -> Option<usize> {
    if let Some(idx) = visible_hit
        && idx < doc.block_count()
        && doc.block(idx).id == block_id
    {
        return matches!(doc.block(idx).data, BlockData::Video { .. }).then_some(idx);
    }
    let lo = hint.saturating_sub(32);
    let hi = hint.saturating_add(33).min(doc.block_count());
    doc.iter_blocks(lo..hi).enumerate().find_map(|(offset, b)| {
        (b.id == block_id && matches!(b.data, BlockData::Video { .. })).then_some(lo + offset)
    })
}

fn probe_image_dimensions_on_disk(
    key: &str,
    base_dir: Option<&Path>,
) -> Option<(PathBuf, u32, u32)> {
    let direct = PathBuf::from(key);
    let resolved = if direct.is_file() {
        direct
    } else {
        let joined = base_dir?.join(key);
        if joined.is_file() {
            joined
        } else {
            return None;
        }
    };
    let (w, h) = ::image::image_dimensions(&resolved).ok()?;
    (w > 0 && h > 0).then_some((resolved, w, h))
}

impl FolioApp {
    /// Schedules off-thread image dimension probing so scrolling or opening a document never
    /// blocks the UI thread on disk I/O or image header decoding.
    #[cfg(all(
        not(target_arch = "wasm32"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    pub(super) fn ensure_image_loaded(&mut self, raw_path: &str, base_dir: Option<&Path>) {
        let key = raw_path.trim();
        if key.is_empty()
            || self.media.image_cache.contains_key(key)
            || self.media.image_loading.contains(key)
            || self.media.image_failed.contains(key)
        {
            return;
        }
        self.spawn_image_probe_batch(vec![key.to_owned()], base_dir.map(Path::to_path_buf));
    }

    fn spawn_image_probe_batch(&mut self, keys: Vec<String>, base_dir: Option<PathBuf>) {
        let mut to_load = Vec::with_capacity(keys.len());
        for key in keys {
            if self.media.image_loading.insert(key.clone()) {
                to_load.push(key);
            }
        }
        if to_load.is_empty() {
            return;
        }
        let tx = self.worker_events_tx.clone();
        if !crate::platform::spawn_bg_unit("folio-image-probe", move || {
            for key in to_load {
                let loaded = probe_image_dimensions_on_disk(&key, base_dir.as_deref());
                let _ = tx.send(WorkerEvent::ImageLoaded { key, loaded });
            }
        }) {
            let pending: Vec<String> = self.media.image_loading.iter().cloned().collect();
            for key in pending {
                self.media.image_loading.remove(&key);
            }
        }
    }

    pub(super) fn handle_image_loaded(
        &mut self,
        key: String,
        loaded: Option<(PathBuf, u32, u32)>,
    ) -> Task<Message> {
        self.media.image_loading.remove(&key);
        let Some((resolved, w, h)) = loaded else {
            self.media.record_failed_image(key);
            return Task::none();
        };
        let handle = image::Handle::from_path(resolved);
        let evicted = self.media.insert_cached_image(
            key.clone(),
            CachedImage {
                handle,
                width: w,
                height: h,
            },
        );
        let mut next_dims = (**self.services.image_dimensions.load()).clone();
        if let Some(old_key) = evicted
            && !self.media.video_cache.contains_key(&old_key)
        {
            next_dims.remove(&old_key);
        }
        next_dims.insert(key, (w, h));
        self.services.image_dimensions.store(Arc::new(next_dims));
        for tab in self.tab_models.values_mut() {
            tab.images_layout_epoch = tab.images_layout_epoch.saturating_add(1);
        }
        if self.settings.panels.outline_open {
            self.refresh_active_doc_map();
        }
        Task::none()
    }

    pub(super) fn ensure_document_images_loaded(&mut self, doc_id: DocId) {
        self.ensure_images_loaded_in_range(doc_id, None);
    }

    /// Lazily loads image dimensions and handles for images in or near the active viewport.
    pub(super) fn ensure_visible_images_loaded(&mut self) {
        let Some(doc_id) = self.active_doc_id() else {
            return;
        };
        let Some(vp) = self.active_viewport_blocks() else {
            return;
        };
        self.ensure_images_loaded_in_range(
            doc_id,
            Some(vp.start.saturating_sub(64)..(vp.end + 96)),
        );
    }

    fn ensure_images_loaded_in_range(
        &mut self,
        doc_id: DocId,
        explicit_range: Option<std::ops::Range<usize>>,
    ) {
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        let base_dir = open
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        let mut image_paths = Vec::new();
        let mut seen_images = HashSet::new();
        let mut video_paths = Vec::new();
        let mut seen_videos = HashSet::new();
        open.doc.read(|buf| {
            let total = buf.block_count();
            let range = match explicit_range {
                Some(r) => r.start.min(total)..r.end.min(total),
                None if total <= VIRTUAL_WINDOW_BLOCK_THRESHOLD => 0..total,
                None => 0..160.min(total),
            };
            for block in buf.iter_blocks(range) {
                let (trimmed, is_video) = match &block.data {
                    BlockData::Image { path, .. } => (path.trim(), false),
                    BlockData::Video { path, .. } => (path.trim(), true),
                    _ => continue,
                };
                if trimmed.is_empty() {
                    continue;
                }
                if is_video
                    && !self.media.video_cache.contains_key(trimmed)
                    && !self.media.video_loading.contains(trimmed)
                    && !self.media.video_failed.contains(trimmed)
                    && seen_videos.insert(trimmed.to_owned())
                {
                    video_paths.push(trimmed.to_owned());
                } else if !is_video
                    && !self.media.image_cache.contains_key(trimmed)
                    && !self.media.image_loading.contains(trimmed)
                    && !self.media.image_failed.contains(trimmed)
                    && seen_images.insert(trimmed.to_owned())
                {
                    image_paths.push(trimmed.to_owned());
                }
            }
        });
        if !image_paths.is_empty() {
            self.spawn_image_probe_batch(image_paths, base_dir.clone());
        }
        for p in video_paths {
            self.ensure_video_loaded(&p, base_dir.as_deref());
        }
    }

    fn media_dims_for_block<'a>(&self, data: &'a BlockData) -> Option<(&'a str, (u32, u32), bool)> {
        match data {
            BlockData::Image { path, .. } => {
                let k = path.trim();
                self.media
                    .image_cache
                    .get(k)
                    .map(|c| (k, (c.width, c.height), false))
            }
            BlockData::Video { path, .. } => {
                let k = path.trim();
                self.media
                    .video_cache
                    .get(k)
                    .map(|v| (k, (v.meta.width, v.meta.height), true))
            }
            _ => None,
        }
    }

    pub(super) fn visible_media_for_tab(
        &self,
        tab: &LiveTabModel,
    ) -> (Vec<VisibleImageRect>, Vec<VisibleVideoRect>) {
        if self.media.image_cache.is_empty() && self.media.video_cache.is_empty() {
            return (Vec::new(), Vec::new());
        }
        if (tab.last_drawn_scroll_y - tab.scroll_y).abs() < 0.5
            && (!tab.visible_images.is_empty() || !tab.visible_videos.is_empty())
        {
            return (tab.visible_images.to_vec(), tab.visible_videos.to_vec());
        }
        let vp_w = tab.last_viewport_width.max(240.0);
        let vp_h = tab.last_viewport_height.max(180.0);
        let measure = folio_typo::clamped_frame_typography(&self.typo, vp_w).measure_px;
        let margin_x = folio_typo::responsive_centered_margin_x(vp_w, measure);
        let top_pad = f64::from(crate::render_list::DOCUMENT_TOP_PADDING_PX);
        tab.doc.read(|doc| {
            if doc.media_block_count() == 0 {
                return (Vec::new(), Vec::new());
            }
            let max_scroll = (doc.total_height() - f64::from(vp_h) + 200.0).max(0.0);
            let scroll_y = tab.scroll_y.clamp(0.0, max_scroll);
            let doc_top = (scroll_y - top_pad).max(0.0);
            let vis = doc.visible_blocks(doc_top, f64::from(vp_h) + 180.0);
            let mut images = Vec::new();
            let mut videos = Vec::new();
            for idx in vis {
                let Some((key, dims, is_video)) = self.media_dims_for_block(&doc.block(idx).data)
                else {
                    continue;
                };
                let block_y = (doc.block_y_offset(idx) + top_pad - scroll_y) as f32;
                let (x, y, width, height) =
                    compute_image_display_rect(margin_x, measure, block_y, dims.0, dims.1);
                if is_video {
                    videos.push(VisibleVideoRect {
                        block_idx: idx,
                        block_id: doc.block(idx).id,
                        path: key.to_owned(),
                        x,
                        y,
                        width,
                        height,
                    });
                } else {
                    images.push(VisibleImageRect {
                        block_idx: idx,
                        path: key.to_owned(),
                        x,
                        y,
                        width,
                        height,
                    });
                }
            }
            (images, videos)
        })
    }

    /// Returns `true` when at least one embedded Video block is actively playing.
    pub fn has_playing_video(&self) -> bool {
        self.media
            .video_players
            .values()
            .any(VideoPlaybackSession::is_playing)
    }

    /// Returns `true` when any embedded Video block is playing or awaiting a background seek frame.
    pub(super) fn has_active_video_work(&self) -> bool {
        self.media
            .video_players
            .values()
            .any(VideoPlaybackSession::needs_tick)
    }

    /// Public test helper mirroring `has_active_video_work` for subscription count verification.
    pub fn has_active_video_work_for_tests(&self) -> bool {
        self.has_active_video_work()
    }

    /// Pre-seeds the decoded video poster cache so headless PBT can drive `VideoPlayerAction`
    /// without invoking `ffprobe` on every trace.
    pub fn inject_loaded_video_for_tests(&mut self, key: &str, loaded: LoadedVideo) {
        let _ = self.handle_video_poster_ready(key.trim().to_owned(), Some(Box::new(loaded)));
    }

    /// Inserts a `BlockData::Video` block after `after_block` in the active pane (mirrors
    /// `insert_image_block_in_active_pane`).
    pub fn insert_video_block_in_active_pane(
        &mut self,
        after_block: usize,
        caption: &str,
        path: &str,
    ) {
        let pane_id = self.workspace.focused_pane;
        let data = BlockData::Video {
            caption: caption.to_owned(),
            path: path.to_owned(),
            raw_edit: None,
        };
        let _ = self.edit_pane_doc_and_refresh(pane_id, |tab, doc| {
            let prev_block = tab.session.cursor.block;
            if prev_block < doc.block_count() {
                doc.commit_transient_edit(prev_block);
            }
            let cur = tab.session.cursor;
            let insert_at = (after_block + 1).min(doc.block_count());
            let out = doc.insert_block(insert_at, data, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
        });
    }

    /// Returns `(is_playing, is_muted, position_secs)` for the active pane's video session at
    /// `block_idx`, if initialized.
    pub fn active_video_session_state(&self, block_idx: usize) -> Option<(bool, bool, f64)> {
        let (doc_id, tab_id) = self.active_tab_ids(self.workspace.focused_pane)?;
        let block_id = self.documents.get(&doc_id)?.doc.read(|doc| {
            (block_idx < doc.block_count()).then(|| doc.block(block_idx).id)
        })?;
        let sess = self.media.video_players.get(&(tab_id, block_id))?;
        Some((sess.is_playing(), sess.is_muted(), sess.position_secs()))
    }

    pub(super) fn resolve_video_path(&self, raw_path: &str, base_dir: Option<&Path>) -> PathBuf {
        let candidate = PathBuf::from(raw_path.trim());
        if candidate.is_absolute() {
            candidate
        } else if let Some(dir) = base_dir {
            dir.join(candidate)
        } else {
            candidate
        }
    }

    /// Schedules asynchronous `ffprobe` + poster decode off the UI thread so opening or scrolling
    /// a document with embedded videos never stalls input.
    pub(super) fn ensure_video_loaded(&mut self, raw_path: &str, base_dir: Option<&Path>) {
        let key = raw_path.trim();
        if key.is_empty()
            || self.media.video_cache.contains_key(key)
            || self.media.video_loading.contains(key)
            || self.media.video_failed.contains(key)
        {
            return;
        }
        let resolved = self.resolve_video_path(key, base_dir);
        let key_owned = key.to_owned();
        self.media.video_loading.insert(key_owned.clone());
        let tx = self.worker_events_tx.clone();
        if !crate::platform::spawn_bg_unit("folio-video-probe", move || {
            let loaded = probe_and_decode_poster(&resolved).ok().map(Box::new);
            let _ = tx.send(WorkerEvent::VideoPosterReady {
                key: key_owned,
                loaded,
            });
        }) {
            self.media.video_loading.remove(key);
        }
    }

    pub(super) fn handle_video_poster_ready(
        &mut self,
        key: String,
        loaded: Option<Box<LoadedVideo>>,
    ) -> Task<Message> {
        self.media.video_loading.remove(&key);
        let Some(loaded) = loaded else {
            self.media.record_failed_video(key);
            return Task::none();
        };
        let dims = (loaded.meta.width, loaded.meta.height);
        let evicted = self.media.insert_cached_video(key.clone(), *loaded);
        let mut next_dims = (**self.services.image_dimensions.load()).clone();
        if let Some(old_key) = evicted
            && !self.media.image_cache.contains_key(&old_key)
        {
            next_dims.remove(&old_key);
        }
        next_dims.insert(key, dims);
        self.services.image_dimensions.store(Arc::new(next_dims));
        for tab in self.tab_models.values_mut() {
            tab.images_layout_epoch = tab.images_layout_epoch.saturating_add(1);
        }
        if self.settings.panels.outline_open {
            self.refresh_active_doc_map();
        }
        Task::none()
    }

    /// Drops playback sessions whose tab closed or whose stable `BlockId` disappeared or ceased
    /// to be a `BlockData::Video`, and pauses playing sessions that are inactive or scrolled offscreen.
    /// Runs in strictly O(viewport) per active video session without scanning all blocks.
    pub(super) fn prune_stale_video_sessions(&mut self) {
        let active_tabs: HashSet<TabId> = self
            .workspace
            .pane_ids()
            .into_iter()
            .filter_map(|pid| self.workspace.active_tab_of(pid).map(|t| t.tab_id))
            .collect();

        let mut stale_keys: Vec<(TabId, u64)> = Vec::new();
        let mut pause_keys: Vec<(TabId, u64)> = Vec::new();
        let mut updated_hints: Vec<((TabId, u64), usize)> = Vec::new();
        for (&(tab_id, block_id), session) in &self.media.video_players {
            let Some(tab) = self.tab_models.get(&tab_id) else {
                stale_keys.push((tab_id, block_id));
                continue;
            };
            let visible_hit = tab
                .visible_videos
                .iter()
                .find(|v| v.block_id == block_id)
                .map(|v| v.block_idx);
            let hint = self
                .media
                .video_block_hints
                .get(&(tab_id, block_id))
                .copied()
                .unwrap_or(0);
            let located = tab
                .doc
                .read(|doc| locate_live_video_block_idx(doc, block_id, visible_hit, hint));
            let Some(live_idx) = located else {
                stale_keys.push((tab_id, block_id));
                continue;
            };
            updated_hints.push(((tab_id, block_id), live_idx));
            if session.is_playing() {
                let is_active_tab = active_tabs.contains(&tab_id);
                let scrolled_offscreen = !tab.visible_blocks.is_empty() && visible_hit.is_none();
                if !is_active_tab || scrolled_offscreen {
                    pause_keys.push((tab_id, block_id));
                }
            }
        }
        for (key, idx) in updated_hints {
            self.media.video_block_hints.insert(key, idx);
        }
        for key in stale_keys {
            self.media.video_players.remove(&key);
            self.media.video_block_hints.remove(&key);
        }
        for key in pause_keys {
            if let Some(sess) = self.media.video_players.get_mut(&key) {
                sess.pause();
            }
        }
    }

    fn ensure_video_session_for_block(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Option<&mut VideoPlaybackSession> {
        let (doc_id, tab_id) = self.active_tab_ids(pane_id)?;
        let (block_id, raw_path) = self.documents.get(&doc_id)?.doc.read(|doc| {
            if block_idx >= doc.block_count() {
                return None;
            }
            let block = doc.block(block_idx);
            match &block.data {
                BlockData::Video { path, .. } => Some((block.id, path.trim().to_owned())),
                _ => None,
            }
        })?;
        let base_dir = self
            .documents
            .get(&doc_id)
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        self.ensure_video_loaded(&raw_path, base_dir.as_deref());
        let loaded = self.media.video_cache.get(&raw_path)?.clone();
        let key = (tab_id, block_id);
        self.media.video_block_hints.insert(key, block_idx);
        let needs_replace = self
            .media
            .video_players
            .get(&key)
            .is_none_or(|sess| sess.path() != loaded.path);
        if needs_replace {
            self.media
                .video_players
                .insert(key, VideoPlaybackSession::from_loaded(&loaded));
        }
        self.media.video_players.get_mut(&key)
    }

    pub(super) fn update_video_player(&mut self, action: VideoPlayerAction) -> Task<Message> {
        match action {
            VideoPlayerAction::TogglePlay { pane_id, block_idx } => {
                if let Some(session) = self.ensure_video_session_for_block(pane_id, block_idx) {
                    session.toggle_play();
                }
                Task::none()
            }
            VideoPlayerAction::Seek {
                pane_id,
                block_idx,
                position_secs,
            } => {
                if let Some(session) = self.ensure_video_session_for_block(pane_id, block_idx) {
                    session.seek(position_secs);
                }
                Task::none()
            }
            VideoPlayerAction::ToggleMute { pane_id, block_idx } => {
                if let Some(session) = self.ensure_video_session_for_block(pane_id, block_idx) {
                    session.toggle_mute();
                }
                Task::none()
            }
            VideoPlayerAction::ReplaceVideo { pane_id, block_idx } => {
                self.replace_video_block_via_dialog(pane_id, block_idx)
            }
            VideoPlayerAction::Tick => {
                self.prune_stale_video_sessions();
                for session in self.media.video_players.values_mut() {
                    let _ = session.poll_latest_frame();
                }
                Task::none()
            }
        }
    }

    fn replace_video_block_via_dialog(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Task<Message> {
        let Some((doc_id, tab_id)) = self.active_tab_ids(pane_id) else {
            return Task::none();
        };
        let Some(picked) = pick_video_file_dialog() else {
            return self.focus_editor();
        };
        let stored_path = picked.to_string_lossy().to_string();
        let caption = picked
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Video")
            .to_owned();
        if let Some(block_id) = self.documents.get(&doc_id).and_then(|d| {
            d.doc.read(|doc| {
                (block_idx < doc.block_count()).then(|| doc.block(block_idx).id)
            })
        }) {
            self.media.video_players.remove(&(tab_id, block_id));
        }
        self.media.video_failed.remove(stored_path.trim());
        let base_dir = self
            .documents
            .get(&doc_id)
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        self.ensure_video_loaded(&stored_path, base_dir.as_deref());
        if let Some(tab) = self.tab_models.get_mut(&tab_id) {
            let doc_handle = tab.doc.clone();
            let cur = tab.session.cursor;
            doc_handle.edit(folio_core::EditOrigin::User, |doc| {
                let _ = doc.set_video_block(block_idx, stored_path.clone(), caption, cur);
            });
            tab.images_layout_epoch = tab.images_layout_epoch.saturating_add(1);
        }
        self.mark_document_dirty(doc_id);
        self.focus_editor()
    }

    pub(super) fn view_video_overlay<'a>(
        &'a self,
        pane_id: PaneId,
        tab_id: TabId,
        rect: &VisibleVideoRect,
        loaded: &'a LoadedVideo,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let session = self
            .media
            .video_players
            .get(&(tab_id, rect.block_id))
            .filter(|s| s.path() == loaded.path);
        let is_playing = session.is_some_and(VideoPlaybackSession::is_playing);
        let is_muted = session.is_some_and(VideoPlaybackSession::is_muted);
        let pos_secs = session.map_or(0.0, VideoPlaybackSession::position_secs);
        let dur_secs = loaded.meta.duration_secs.max(0.0);
        let frame_handle = session.map_or(&loaded.poster, VideoPlaybackSession::current_frame);

        let frame_img = image(frame_handle.clone())
            .width(Length::Fixed(rect.width))
            .height(Length::Fixed(rect.height))
            .content_fit(iced::ContentFit::Fill);

        let block_idx = rect.block_idx;
        let surface_h = (rect.height - 34.0).max(1.0);
        // Leave `mouse_interaction` as `None` (no `opaque` / custom cursor) so `CursorMoved`
        // still reaches `DocumentWidget` for hover chrome ("Replace video…", drag gripper),
        // while `on_press` captures left clicks to toggle playback cleanly.
        let surface_click = mouse_area(
            container(space::horizontal())
                .width(Length::Fixed(rect.width))
                .height(Length::Fixed(surface_h)),
        )
        .on_press(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
            pane_id,
            block_idx,
        }));
        let mut video_stack = stack![frame_img, surface_click];

        if !is_playing {
            video_stack = video_stack.push(view_video_center_play_button(
                pane_id,
                block_idx,
                rect.width,
                rect.height,
            ));
        }

        let play_icon = if is_playing {
            icons::PAUSE_SVG
        } else {
            icons::PLAY_SVG
        };
        let play_btn = container(
            button(icons::icon_svg(play_icon, 14.0, Color::WHITE))
                .padding([4, 6])
                .style(video_bar_button_style)
                .on_press(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
                    pane_id,
                    block_idx,
                })),
        )
        .id(Id::from(format!("video-toggle-play-{block_idx}")));

        let seek_max = dur_secs.max(0.1);
        let seek_val = pos_secs.clamp(0.0, seek_max);
        let accent = kit::rgba(p.accent);
        let seek_bar = slider(0.0..=seek_max, seek_val, move |position_secs| {
            Message::VideoPlayer(VideoPlayerAction::Seek {
                pane_id,
                block_idx,
                position_secs,
            })
        })
        .step(0.05)
        .width(Length::Fill)
        .style(move |_, _| slider::Style {
            rail: slider::Rail {
                backgrounds: (
                    Background::Color(accent),
                    Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.28)),
                ),
                width: 3.0,
                border: Border {
                    radius: 1.5.into(),
                    ..Border::default()
                },
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Circle { radius: 5.5 },
                background: Background::Color(Color::WHITE),
                border_width: 1.0,
                border_color: accent,
            },
        });

        let time_label = text(format!(
            "{} / {}",
            format_video_time(pos_secs),
            format_video_time(dur_secs)
        ))
        .size(11.0)
        .wrapping(text::Wrapping::None)
        .color(Color::from_rgba(0.95, 0.95, 0.96, 0.92));

        let mute_icon = if is_muted {
            icons::VOLUME_MUTE_SVG
        } else {
            icons::VOLUME_ON_SVG
        };
        let mute_btn = container(
            button(icons::icon_svg(mute_icon, 14.0, Color::WHITE))
                .padding([4, 6])
                .style(video_bar_button_style)
                .on_press(Message::VideoPlayer(VideoPlayerAction::ToggleMute {
                    pane_id,
                    block_idx,
                })),
        )
        .id(Id::from(format!("video-toggle-mute-{block_idx}")));

        let controls = container(
            row![play_btn, seek_bar, time_label, mute_btn]
                .spacing(8)
                .align_y(Alignment::Center)
                .width(Length::Fill),
        )
        .width(Length::Fixed(rect.width))
        .height(Length::Fixed(34.0))
        .padding([4, 10])
        .align_y(Alignment::Center)
        .style(|_| container::Style {
            background: Some(Background::Color(Color::from_rgba(0.06, 0.06, 0.08, 0.78))),
            ..container::Style::default()
        });

        video_stack = video_stack.push(
            column![space::vertical(), opaque(controls)]
                .width(Length::Fixed(rect.width))
                .height(Length::Fixed(rect.height)),
        );

        video_stack.into()
    }
}

fn view_video_center_play_button<'a>(
    pane_id: PaneId,
    block_idx: usize,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    let play_circle = container(
        button(
            container(icons::icon_svg(icons::PLAY_SVG, 22.0, Color::WHITE))
                .width(Length::Fixed(48.0))
                .height(Length::Fixed(48.0))
                .center_x(Length::Fixed(48.0))
                .center_y(Length::Fixed(48.0)),
        )
        .padding(0)
        .style(move |_, status| {
            let alpha = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                0.86
            } else {
                0.72
            };
            button::Style {
                background: Some(Background::Color(Color::from_rgba(0.08, 0.08, 0.10, alpha))),
                text_color: Color::WHITE,
                border: Border {
                    color: Color::from_rgba(1.0, 1.0, 1.0, 0.28),
                    width: 1.0,
                    radius: 24.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                    offset: Vector::new(0.0, 4.0),
                    blur_radius: 12.0,
                },
                ..button::Style::default()
            }
        })
        .on_press(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
            pane_id,
            block_idx,
        })),
    )
    .id(Id::from(format!("video-play-center-{block_idx}")));
    let avail_h = (height - 34.0).max(48.0);
    container(play_circle)
        .width(Length::Fixed(width))
        .height(Length::Fixed(avail_h))
        .center_x(Length::Fixed(width))
        .center_y(Length::Fixed(avail_h))
        .into()
}

pub(super) fn pick_video_file_dialog() -> Option<PathBuf> {
    #[cfg(all(
        not(target_arch = "wasm32"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        rfd::FileDialog::new()
            .add_filter("Video files", &["mp4", "webm", "mov", "mkv", "m4v", "ogv"])
            .pick_file()
    }
    #[cfg(any(target_arch = "wasm32", target_os = "android", target_os = "ios"))]
    {
        None
    }
}

fn video_bar_button_style(_: &iced::Theme, status: button::Status) -> button::Style {
    let bg = if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.18)))
    } else {
        None
    };
    button::Style {
        background: bg,
        text_color: Color::WHITE,
        border: Border {
            radius: 4.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}
