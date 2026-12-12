//! Inline playable Video block lifecycle, poster loading, playback actions, and control bar view.

use super::{FolioApp, Message};
use crate::icons;
use crate::kit;
use crate::render_list::VisibleVideoRect;
use crate::video_player::{
    LoadedVideo, VideoPlaybackSession, format_video_time, probe_and_decode_poster,
};
use crate::workspace::PaneId;
use folio_core::BlockData;
use iced::widget::{
    Id, button, column, container, image, mouse_area, opaque, row, slider, space, stack, text,
};
use iced::{Alignment, Background, Border, Color, Element, Length, Shadow, Task, Vector};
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

impl FolioApp {
    /// Returns `true` when at least one embedded Video block is actively playing.
    pub fn has_playing_video(&self) -> bool {
        self.media.video_players.values().any(VideoPlaybackSession::is_playing)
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

    pub(super) fn ensure_video_loaded(&mut self, raw_path: &str, base_dir: Option<&Path>) {
        let key = raw_path.trim();
        if key.is_empty() || self.media.video_cache.contains_key(key) {
            return;
        }
        let resolved = self.resolve_video_path(key, base_dir);
        let Ok(loaded) = probe_and_decode_poster(&resolved) else {
            return;
        };
        let mut next_dims = (**self.services.image_dimensions.load()).clone();
        next_dims.insert(key.to_owned(), (loaded.meta.width, loaded.meta.height));
        self.services.image_dimensions.store(Arc::new(next_dims));
        self.media.video_cache.insert(key.to_owned(), loaded);
        for tab_arc in self.tab_models.values() {
            if let Ok(mut tab) = tab_arc.lock() {
                tab.images_layout_epoch = tab.images_layout_epoch.saturating_add(1);
            }
        }
    }

    fn ensure_video_session_for_block(
        &mut self,
        pane_id: PaneId,
        block_idx: usize,
    ) -> Option<&mut VideoPlaybackSession> {
        let doc_id = self.workspace.active_tab_of(pane_id)?.doc_id;
        let raw_path = self.documents.get(&doc_id)?.doc.read(|doc| {
            if block_idx >= doc.block_count() {
                return None;
            }
            match &doc.block(block_idx).data {
                BlockData::Video { path, .. } => Some(path.trim().to_owned()),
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
        let key = (pane_id, block_idx);
        let needs_replace = self
            .media
            .video_players
            .get(&key)
            .is_none_or(|sess| sess.path() != loaded.path);
        if needs_replace {
            self.media.video_players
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
        let Some((doc_id, tab_arc)) = self.active_tab_entry_and_model(pane_id) else {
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
        self.media.video_players.remove(&(pane_id, block_idx));
        let base_dir = self
            .documents
            .get(&doc_id)
            .and_then(|d| d.path.as_deref())
            .and_then(Path::parent)
            .map(Path::to_path_buf);
        self.ensure_video_loaded(&stored_path, base_dir.as_deref());
        if let Ok(mut tab) = tab_arc.lock() {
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
        rect: &VisibleVideoRect,
        loaded: &'a LoadedVideo,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let session = self.media.video_players.get(&(pane_id, rect.block_idx));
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
    rfd::FileDialog::new()
        .add_filter("Video files", &["mp4", "webm", "mov", "mkv", "m4v", "ogv"])
        .pick_file()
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
