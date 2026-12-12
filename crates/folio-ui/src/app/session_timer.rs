//! Quiet status-bar Session Timer, stopwatch/countdown clock, and session word/page target popover.
//!
//! Ephemeral per-session state only (never persisted to `.folio` documents or `settings.json`).
//! Emits zero timer subscriptions while stopped so idle CPU remains strictly 0%.

use super::{ActiveOverlay, FolioApp, Message};
use crate::kit::{self, SegmentOption};
use crate::workspace::DocId;
use iced::widget::{Id, button, column, container, mouse_area, opaque, row, space, stack, text};
use iced::{Alignment, Background, Border, Element, Length, Padding, Task};
use std::collections::HashMap;

/// Stable semantic widget ID for the bottom status bar session timer trigger button.
pub const STATUS_SESSION_TIMER_TRIGGER_ID: &str = "status-session-timer-trigger";
/// Stable semantic widget ID for the floating Session Timer & Target popover card.
pub const SESSION_TIMER_POPOVER_ID: &str = "session-timer-popover";
/// Stable semantic widget ID for the Start / Pause clock toggle button.
pub const SESSION_TIMER_START_PAUSE_ID: &str = "session-timer-start-pause";
/// Stable semantic widget ID for the Reset clock button.
pub const SESSION_TIMER_RESET_ID: &str = "session-timer-reset";
/// Stable semantic widget ID for the 25:00 countdown preset button.
pub const SESSION_TIMER_PRESET_25_ID: &str = "session-timer-preset-25";
/// Stable semantic widget ID for the 45:00 countdown preset button.
pub const SESSION_TIMER_PRESET_45_ID: &str = "session-timer-preset-45";
/// Stable semantic widget ID for the custom countdown minutes input.
pub const SESSION_TIMER_CUSTOM_INPUT_ID: &str = "session-timer-custom-input";
/// Stable semantic widget ID for the custom countdown start button.
pub const SESSION_TIMER_CUSTOM_APPLY_ID: &str = "session-timer-custom-apply";
/// Stable semantic widget ID for the Words target unit segment.
pub const SESSION_TIMER_TARGET_WORDS_ID: &str = "session-timer-target-words";
/// Stable semantic widget ID for the Pages target unit segment.
pub const SESSION_TIMER_TARGET_PAGES_ID: &str = "session-timer-target-pages";
/// Stable semantic widget ID for the numeric target input.
pub const SESSION_TIMER_TARGET_INPUT_ID: &str = "session-timer-target-input";
/// Stable semantic widget ID for the Clear target button.
pub const SESSION_TIMER_TARGET_CLEAR_ID: &str = "session-timer-target-clear";

/// Optional writing target for the current session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionTarget {
    Words(u32),
    Pages(u32),
}

/// Unit selector for the Session Target input inside the popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionTargetKind {
    #[default]
    Words,
    Pages,
}

/// Clock mode for the session timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimerMode {
    #[default]
    Stopwatch,
    Countdown {
        total_secs: u64,
        remaining_secs: u64,
    },
}

/// Running state of the session clock (drives zero-idle-CPU subscription gating).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TimerRunState {
    #[default]
    Idle,
    Running,
    Paused,
}

/// Iced sub-messages handled by the Session Timer owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionTimerAction {
    TogglePopover,
    ClosePopover,
    ToggleStartPause,
    ResetClock,
    StartCountdownPreset(u32),
    CustomMinutesChanged(String),
    ApplyCustomCountdown,
    SelectTargetKind(SessionTargetKind),
    TargetInputChanged(String),
    ApplyTarget,
    ClearTarget,
    ResetSessionStats,
}

/// Read-only snapshot of Session Timer state for UI rendering and headless tests.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionTimerSnapshot {
    pub elapsed_secs: u64,
    pub remaining_secs: Option<u64>,
    pub net_words_added: i64,
    pub net_pages_added: f64,
    pub target: Option<SessionTarget>,
    pub progress_ratio: Option<f32>,
    pub is_ticking: bool,
    pub popover_open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ScriptPageBaseline {
    pub(super) height_px: f64,
    pub(super) initial_version: u64,
}

/// Ephemeral per-session writing clock, target, and word/page delta tracker.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionTimerState {
    pub(super) mode: TimerMode,
    pub(super) run_state: TimerRunState,
    pub(super) elapsed_secs: u64,
    pub(super) net_words_added: i64,
    pub(super) target: Option<SessionTarget>,
    pub(super) target_kind: SessionTargetKind,
    pub(super) target_input: String,
    pub(super) custom_minutes_input: String,
    pub(super) script_baselines_px: HashMap<DocId, ScriptPageBaseline>,
}

/// Formats `secs` as `MM:SS` under one hour, or `HH:MM:SS` at or above one hour.
pub fn format_session_clock(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem = secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{rem:02}")
    } else {
        format!("{mins:02}:{rem:02}")
    }
}

fn format_signed_words(net: i64) -> String {
    let unit = if net.abs() == 1 { "word" } else { "words" };
    if net >= 0 {
        format!("+{net} {unit}")
    } else {
        format!("{net} {unit}")
    }
}

fn format_signed_pages(net: f64) -> String {
    let clean = if net.abs() < 0.05 { 0.0 } else { net };
    if clean >= 0.0 {
        format!("+{clean:.1} pg")
    } else {
        format!("{clean:.1} pg")
    }
}

fn sanitize_positive_digits(raw: &str, max_len: usize) -> String {
    raw.chars()
        .filter(char::is_ascii_digit)
        .take(max_len)
        .collect()
}

impl SessionTimerState {
    pub(super) fn is_ticking(&self) -> bool {
        self.run_state == TimerRunState::Running
    }

    pub(super) fn record_word_delta(&mut self, delta: i64) {
        self.net_words_added = self.net_words_added.saturating_add(delta);
    }

    pub(super) fn ensure_doc_baseline(
        &mut self,
        doc_id: DocId,
        non_omitted_height_px: f64,
        version: u64,
    ) {
        self.script_baselines_px
            .entry(doc_id)
            .or_insert(ScriptPageBaseline {
                height_px: non_omitted_height_px,
                initial_version: version,
            });
    }

    pub(super) fn set_doc_baseline(
        &mut self,
        doc_id: DocId,
        non_omitted_height_px: f64,
        version: u64,
    ) {
        self.script_baselines_px.insert(
            doc_id,
            ScriptPageBaseline {
                height_px: non_omitted_height_px,
                initial_version: version,
            },
        );
    }

    /// Refreshes the baseline height after background `DerivedLayout` height convergence
    /// while the document still has zero user edits since open or stats reset.
    pub(super) fn sync_unmodified_baseline(
        &mut self,
        doc_id: DocId,
        non_omitted_height_px: f64,
        version: u64,
    ) {
        if let Some(base) = self.script_baselines_px.get_mut(&doc_id)
            && base.initial_version == version
        {
            base.height_px = non_omitted_height_px;
        }
    }

    pub(super) fn remove_doc_baseline(&mut self, doc_id: DocId) {
        self.script_baselines_px.remove(&doc_id);
    }

    /// Returns the quiet countdown badge text for the status bar while a countdown is active.
    pub(super) fn active_countdown_label(&self) -> Option<String> {
        match self.mode {
            TimerMode::Countdown { remaining_secs, .. }
                if self.run_state != TimerRunState::Idle && remaining_secs > 0 =>
            {
                Some(format_session_clock(remaining_secs))
            }
            _ => None,
        }
    }

    /// Computes target completion progress clamped to `[0.0, 1.0]`.
    pub(super) fn progress_ratio(&self, net_pages: f64) -> Option<f32> {
        let target = self.target?;
        let ratio = match target {
            SessionTarget::Words(goal) => {
                if goal == 0 {
                    1.0
                } else {
                    (self.net_words_added.max(0) as f64) / f64::from(goal)
                }
            }
            SessionTarget::Pages(goal) => {
                if goal == 0 {
                    1.0
                } else {
                    net_pages.max(0.0) / f64::from(goal)
                }
            }
        };
        Some(ratio.clamp(0.0, 1.0) as f32)
    }

    /// Advances the active clock by 1 second. Returns `true` when a countdown reaches `0`.
    pub(super) fn tick(&mut self) -> bool {
        if self.run_state != TimerRunState::Running {
            return false;
        }
        self.elapsed_secs = self.elapsed_secs.saturating_add(1);
        if let TimerMode::Countdown {
            ref mut remaining_secs,
            ..
        } = self.mode
        {
            *remaining_secs = remaining_secs.saturating_sub(1);
            if *remaining_secs == 0 {
                self.run_state = TimerRunState::Idle;
                return true;
            }
        }
        false
    }

    fn start_countdown_minutes(&mut self, minutes: u32) {
        let clamped = minutes.clamp(1, 999);
        let total = u64::from(clamped) * 60;
        self.mode = TimerMode::Countdown {
            total_secs: total,
            remaining_secs: total,
        };
        self.run_state = TimerRunState::Running;
    }

    fn toggle_start_pause(&mut self) {
        match self.run_state {
            TimerRunState::Running => self.run_state = TimerRunState::Paused,
            TimerRunState::Paused => self.run_state = TimerRunState::Running,
            TimerRunState::Idle => {
                if let TimerMode::Countdown {
                    total_secs,
                    ref mut remaining_secs,
                } = self.mode
                    && *remaining_secs == 0
                {
                    *remaining_secs = total_secs;
                }
                self.run_state = TimerRunState::Running;
            }
        }
    }

    fn reset_clock(&mut self) {
        self.run_state = TimerRunState::Idle;
        self.elapsed_secs = 0;
        self.mode = TimerMode::Stopwatch;
    }
}

/// Renders a compact subtle progress track for both the status-bar trigger and the popover.
pub(super) fn view_session_progress_bar<'a>(
    ratio: f32,
    width_px: f32,
    height_px: f32,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let clamped = ratio.clamp(0.0, 1.0);
    let fill_w = (width_px * clamped).round();
    let fill_el = container(space::horizontal())
        .width(Length::Fixed(fill_w))
        .height(Length::Fixed(height_px))
        .style(move |_| container::Style {
            background: Some(Background::Color(kit::rgba(p.accent))),
            border: Border {
                radius: (height_px * 0.5).into(),
                ..Border::default()
            },
            ..container::Style::default()
        });
    container(fill_el)
        .width(Length::Fixed(width_px))
        .height(Length::Fixed(height_px))
        .style(move |_| container::Style {
            background: Some(Background::Color(kit::rgba_alpha(p.border, 0.75))),
            border: Border {
                radius: (height_px * 0.5).into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

impl FolioApp {
    /// Returns `true` strictly while the Session Timer clock is actively running.
    pub fn session_timer_is_ticking(&self) -> bool {
        self.session_timer.is_ticking()
    }

    /// Computes net session pages for the active document (55-line screenplay page height when
    /// screenplay blocks are present; 250 words per page for pure prose).
    pub(super) fn active_session_net_pages(&self) -> f64 {
        if self.active_doc_has_script_blocks()
            && let Some(doc_id) = self.active_doc_id()
            && let Some(open) = self.documents.get(&doc_id)
        {
            let (cur_h, cur_ver) = open.doc.read(|doc| {
                (
                    doc.non_omitted_height_between(0, doc.block_count()),
                    doc.version(),
                )
            });
            let Some(base) = self.session_timer.script_baselines_px.get(&doc_id).copied() else {
                return 0.0;
            };
            if cur_ver == base.initial_version {
                return 0.0;
            }
            let page_h = f64::from(folio_typo::screenplay_page_body_height_px(&self.typo)).max(1.0);
            return (cur_h - base.height_px) / page_h;
        }
        (self.session_timer.net_words_added as f64) / 250.0
    }

    /// Records the initial non-omitted height of `doc_id` for session screenplay page tracking.
    pub(super) fn record_doc_script_baseline(&mut self, doc_id: DocId) {
        if let Some(open) = self.documents.get(&doc_id) {
            let (h, ver) = open.doc.read(|doc| {
                (
                    doc.non_omitted_height_between(0, doc.block_count()),
                    doc.version(),
                )
            });
            self.session_timer.ensure_doc_baseline(doc_id, h, ver);
        }
    }

    /// Updates session net word delta after any user document mutation.
    pub(super) fn record_session_word_delta(&mut self, old_words: usize, new_words: usize) {
        let delta = new_words as i64 - old_words as i64;
        if delta != 0 {
            self.session_timer.record_word_delta(delta);
        }
    }

    /// Returns a read-only snapshot of live Session Timer metrics, countdown, and target progress.
    pub fn session_timer_snapshot(&self) -> SessionTimerSnapshot {
        let net_pages_added = self.active_session_net_pages();
        SessionTimerSnapshot {
            elapsed_secs: self.session_timer.elapsed_secs,
            remaining_secs: match self.session_timer.mode {
                TimerMode::Stopwatch => None,
                TimerMode::Countdown { remaining_secs, .. } => Some(remaining_secs),
            },
            net_words_added: self.session_timer.net_words_added,
            net_pages_added,
            target: self.session_timer.target,
            progress_ratio: self.session_timer.progress_ratio(net_pages_added),
            is_ticking: self.session_timer.is_ticking(),
            popover_open: self.overlay.is_session_timer_popover(),
        }
    }

    pub(super) fn handle_session_timer_tick(&mut self) -> Task<Message> {
        if self.session_timer.tick() {
            self.status_toast = "Session timer complete".into();
        }
        Task::none()
    }

    pub(super) fn update_session_timer(&mut self, action: SessionTimerAction) -> Task<Message> {
        match action {
            SessionTimerAction::TogglePopover => {
                if self.overlay.is_session_timer_popover() {
                    self.overlay.close_session_timer_popover();
                    return self.focus_editor();
                }
                self.open_overlay(ActiveOverlay::SessionTimerPopover);
                Task::none()
            }
            SessionTimerAction::ClosePopover => {
                self.overlay.close_session_timer_popover();
                self.focus_editor()
            }
            SessionTimerAction::ToggleStartPause => {
                self.session_timer.toggle_start_pause();
                Task::none()
            }
            SessionTimerAction::ResetClock => {
                self.session_timer.reset_clock();
                Task::none()
            }
            SessionTimerAction::StartCountdownPreset(minutes) => {
                self.session_timer.start_countdown_minutes(minutes);
                Task::none()
            }
            SessionTimerAction::CustomMinutesChanged(val) => {
                self.session_timer.custom_minutes_input = sanitize_positive_digits(&val, 3);
                Task::none()
            }
            SessionTimerAction::ApplyCustomCountdown => {
                if let Ok(mins) = self.session_timer.custom_minutes_input.parse::<u32>()
                    && mins > 0
                {
                    self.session_timer.start_countdown_minutes(mins);
                }
                Task::none()
            }
            SessionTimerAction::SelectTargetKind(kind) => {
                self.session_timer.target_kind = kind;
                Task::none()
            }
            SessionTimerAction::TargetInputChanged(val) => {
                self.session_timer.target_input = sanitize_positive_digits(&val, 6);
                Task::none()
            }
            SessionTimerAction::ApplyTarget => {
                if let Ok(goal) = self.session_timer.target_input.parse::<u32>()
                    && goal > 0
                {
                    self.session_timer.target = Some(match self.session_timer.target_kind {
                        SessionTargetKind::Words => SessionTarget::Words(goal),
                        SessionTargetKind::Pages => SessionTarget::Pages(goal),
                    });
                }
                Task::none()
            }
            SessionTimerAction::ClearTarget => {
                self.session_timer.target = None;
                self.session_timer.target_input.clear();
                Task::none()
            }
            SessionTimerAction::ResetSessionStats => {
                self.session_timer.net_words_added = 0;
                if let Some(doc_id) = self.active_doc_id()
                    && let Some(open) = self.documents.get(&doc_id)
                {
                    let (h, ver) = open.doc.read(|doc| {
                        (
                            doc.non_omitted_height_between(0, doc.block_count()),
                            doc.version(),
                        )
                    });
                    self.session_timer.set_doc_baseline(doc_id, h, ver);
                }
                Task::none()
            }
        }
    }

    pub(super) fn view_session_timer_popover(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let snap = self.session_timer_snapshot();

        let header = row![
            text("Session Timer").size(12.5).color(kit::rgba(p.ink)),
            space::horizontal(),
            kit::subtle_button(
                "Reset stats",
                Message::SessionTimer(SessionTimerAction::ResetSessionStats),
                p,
            ),
            kit::subtle_button(
                "Close",
                Message::SessionTimer(SessionTimerAction::ClosePopover),
                p,
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let metrics_band = container(
            row![
                metric_cell("Elapsed", format_session_clock(snap.elapsed_secs), p),
                metric_cell("Net words", format_signed_words(snap.net_words_added), p),
                metric_cell("Net pages", format_signed_pages(snap.net_pages_added), p),
            ]
            .spacing(12)
            .width(Length::Fill),
        )
        .padding([8, 10])
        .width(Length::Fill)
        .style(move |_| kit::tinted_band_surface(p));

        let target_section = self.view_session_target_section(&snap);
        let clock_section = self.view_session_clock_section(&snap);

        let card = opaque(
            container(
                column![
                    container(header).padding([8, 10]),
                    kit::hairline_h(p.border),
                    metrics_band,
                    kit::hairline_h(p.border),
                    container(target_section).padding([9, 10]),
                    kit::hairline_h(p.border),
                    container(clock_section).padding([9, 10]),
                ]
                .width(Length::Fill),
            )
            .id(Id::new(SESSION_TIMER_POPOVER_ID))
            .width(Length::Fixed(316.0))
            .style(move |_| kit::elevated_popover_surface(p)),
        );

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::SessionTimer(SessionTimerAction::ClosePopover));

        let anchored = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(iced::alignment::Horizontal::Left)
            .align_y(iced::alignment::Vertical::Bottom)
            .padding(Padding {
                top: 0.0,
                right: 16.0,
                bottom: 34.0,
                left: 16.0,
            });

        stack![backdrop, anchored].into()
    }

    fn view_session_target_section(&self, snap: &SessionTimerSnapshot) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let kind_switch = kit::segmented_control(
            [
                SegmentOption {
                    label: "Words",
                    active: self.session_timer.target_kind == SessionTargetKind::Words,
                    on_press: Message::SessionTimer(SessionTimerAction::SelectTargetKind(
                        SessionTargetKind::Words,
                    )),
                    id: Some(SESSION_TIMER_TARGET_WORDS_ID),
                },
                SegmentOption {
                    label: "Pages",
                    active: self.session_timer.target_kind == SessionTargetKind::Pages,
                    on_press: Message::SessionTimer(SessionTimerAction::SelectTargetKind(
                        SessionTargetKind::Pages,
                    )),
                    id: Some(SESSION_TIMER_TARGET_PAGES_ID),
                },
            ],
            false,
            p,
        );

        let target_placeholder = match self.session_timer.target_kind {
            SessionTargetKind::Words => "Goal words (e.g. 500)",
            SessionTargetKind::Pages => "Goal pages (e.g. 5)",
        };
        let target_input = kit::text_field(
            target_placeholder,
            &self.session_timer.target_input,
            |v| Message::SessionTimer(SessionTimerAction::TargetInputChanged(v)),
            p,
        )
        .id(Id::new(SESSION_TIMER_TARGET_INPUT_ID))
        .on_submit(Message::SessionTimer(SessionTimerAction::ApplyTarget));

        let mut col = column![
            row![
                text("Session target").size(11.0).color(kit::rgba(p.muted_ink)),
                space::horizontal(),
                kind_switch,
            ]
            .spacing(8)
            .align_y(Alignment::Center),
            row![
                target_input,
                kit::secondary_button(
                    "Set",
                    Message::SessionTimer(SessionTimerAction::ApplyTarget),
                    p,
                ),
                kit::with_id(
                    SESSION_TIMER_TARGET_CLEAR_ID,
                    kit::subtle_button(
                        "Clear",
                        Message::SessionTimer(SessionTimerAction::ClearTarget),
                        p,
                    ),
                ),
            ]
            .spacing(6)
            .align_y(Alignment::Center),
        ]
        .spacing(7);

        if let (Some(target), Some(ratio)) = (snap.target, snap.progress_ratio) {
            let pct = (ratio * 100.0).round() as u32;
            let goal_desc = match target {
                SessionTarget::Words(g) => format!("{} / {g} words", snap.net_words_added.max(0)),
                SessionTarget::Pages(g) => format!("{:.1} / {g} pages", snap.net_pages_added.max(0.0)),
            };
            col = col.push(
                column![
                    row![
                        text(goal_desc).size(11.0).color(kit::rgba(p.ink)),
                        space::horizontal(),
                        text(format!("{pct}%"))
                            .size(11.0)
                            .color(kit::rgba(p.accent)),
                    ]
                    .align_y(Alignment::Center),
                    view_session_progress_bar(ratio, 294.0, 5.0, p),
                ]
                .spacing(4),
            );
        }

        col.into()
    }

    fn view_session_clock_section(&self, snap: &SessionTimerSnapshot) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let start_pause_label = if snap.is_ticking { "Pause" } else { "Start" };
        let clock_display = match snap.remaining_secs {
            Some(rem) => format!("Countdown · {}", format_session_clock(rem)),
            None => format!("Stopwatch · {}", format_session_clock(snap.elapsed_secs)),
        };

        let controls_row = row![
            kit::with_id(
                SESSION_TIMER_START_PAUSE_ID,
                if snap.is_ticking {
                    kit::secondary_button(
                        start_pause_label,
                        Message::SessionTimer(SessionTimerAction::ToggleStartPause),
                        p,
                    )
                } else {
                    kit::primary_button(
                        start_pause_label,
                        Message::SessionTimer(SessionTimerAction::ToggleStartPause),
                        p,
                    )
                },
            ),
            kit::with_id(
                SESSION_TIMER_RESET_ID,
                kit::subtle_button(
                    "Reset",
                    Message::SessionTimer(SessionTimerAction::ResetClock),
                    p,
                ),
            ),
            space::horizontal(),
            kit::with_id(
                SESSION_TIMER_PRESET_25_ID,
                kit::secondary_button(
                    "25:00",
                    Message::SessionTimer(SessionTimerAction::StartCountdownPreset(25)),
                    p,
                ),
            ),
            kit::with_id(
                SESSION_TIMER_PRESET_45_ID,
                kit::secondary_button(
                    "45:00",
                    Message::SessionTimer(SessionTimerAction::StartCountdownPreset(45)),
                    p,
                ),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        let custom_input = kit::text_field(
            "Custom mins",
            &self.session_timer.custom_minutes_input,
            |v| Message::SessionTimer(SessionTimerAction::CustomMinutesChanged(v)),
            p,
        )
        .id(Id::new(SESSION_TIMER_CUSTOM_INPUT_ID))
        .on_submit(Message::SessionTimer(
            SessionTimerAction::ApplyCustomCountdown,
        ));

        let custom_row = row![
            custom_input,
            kit::with_id(
                SESSION_TIMER_CUSTOM_APPLY_ID,
                kit::secondary_button(
                    "Start countdown",
                    Message::SessionTimer(SessionTimerAction::ApplyCustomCountdown),
                    p,
                ),
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);

        column![
            text(clock_display)
                .size(11.0)
                .color(kit::rgba(if snap.is_ticking {
                    p.accent
                } else {
                    p.muted_ink
                })),
            controls_row,
            custom_row,
        ]
        .spacing(7)
        .into()
    }
}

fn metric_cell<'a>(
    caption: &'static str,
    value: String,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    column![
        text(caption).size(10.0).color(kit::rgba(p.muted_ink)),
        text(value).size(12.0).color(kit::rgba(p.ink)),
    ]
    .spacing(2)
    .width(Length::Fill)
    .into()
}

/// Builds the clickable quiet status-bar trigger button containing document metrics, optional
/// active countdown badge, and optional subtle target progress fill bar.
pub(super) fn view_status_timer_trigger<'a>(
    app: &'a FolioApp,
    metrics: String,
) -> Element<'a, Message> {
    let p = app.settings.theme.palette();
    let active = app.overlay.is_session_timer_popover();
    let mut inner = row![
        text(metrics)
            .size(11.5)
            .color(kit::rgba(if active { p.accent } else { p.muted_ink })),
    ]
    .spacing(8)
    .align_y(Alignment::Center);

    if let Some(badge) = app.session_timer.active_countdown_label() {
        inner = inner.push(kit::token_badge(
            badge,
            kit::rgba(p.selection),
            kit::rgba(p.accent),
        ));
    }

    let net_pages = app.active_session_net_pages();
    if let Some(ratio) = app.session_timer.progress_ratio(net_pages) {
        let pct = (ratio * 100.0).round() as u32;
        inner = inner
            .push(view_session_progress_bar(ratio, 44.0, 4.0, p))
            .push(
                text(format!("{pct}%"))
                    .size(10.5)
                    .color(kit::rgba(p.accent)),
            );
    }

    kit::with_id(
        STATUS_SESSION_TIMER_TRIGGER_ID,
        button(inner)
            .padding([2, 6])
            .style(move |_, status| kit::chrome_toggle_style(active, status, p))
            .on_press(Message::SessionTimer(SessionTimerAction::TogglePopover)),
    )
}
