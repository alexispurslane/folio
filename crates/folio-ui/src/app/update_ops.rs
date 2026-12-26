//! Linux AppImage auto-update controller, calm status-bar indicator, anchored update popover,
//! and dedicated `Settings > Updates` page.

use super::{ActiveOverlay, FolioApp, Message};
use crate::theme::ThemePalette;
use crate::{icons, kit};
use folio_integrations::updater::{
    DEFAULT_GITHUB_RELEASES_HTML_URL, ReleaseUpdateInfo, UpdateCheckOutcome, UpdaterConfig,
    UpdaterOriginPolicy, build_updater_http_client, check_for_appimage_update,
    download_verify_and_install_appimage, is_appimage_dir_writable, relaunch_appimage,
    validate_release_html_url,
};
use iced::futures::stream;
use iced::widget::{Id, button, column, container, mouse_area, opaque, row, space, stack, text};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding, Task};
use std::ffi::OsString;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::platform::{Duration, Instant};

pub const SETTINGS_NAV_UPDATES_ID: &str = "settings-nav-updates";
pub const STATUS_UPDATE_TRIGGER_ID: &str = "status-update-trigger";
pub const UPDATE_POPOVER_ID: &str = "update-popover";
pub const UPDATE_POPOVER_INSTALL_ID: &str = "update-popover-install";
pub const UPDATE_POPOVER_SKIP_ID: &str = "update-popover-skip";
pub const UPDATE_POPOVER_RESTART_ID: &str = "update-popover-restart";
pub const UPDATE_POPOVER_CANCEL_ID: &str = "update-popover-cancel";
pub const UPDATE_POPOVER_OPEN_RELEASE_ID: &str = "update-popover-open-release";
pub const UPDATE_POPOVER_LATER_ID: &str = "update-popover-later";
pub const SETTINGS_AUTO_UPDATE_CHECKBOX_ID: &str = "settings-auto-update-checkbox";
pub const SETTINGS_UPDATE_CHECK_NOW_ID: &str = "settings-update-check-now";
pub const SETTINGS_UPDATE_INSTALL_ID: &str = "settings-update-install";
pub const SETTINGS_UPDATE_RESTART_ID: &str = "settings-update-restart";

/// Interval between quiet background GitHub Releases checks (6 hours, ETag-cached).
pub(super) const AUTO_UPDATE_CHECK_INTERVAL_SECS: u64 = 6 * 3600;
/// Delay after launch before the first background GitHub Releases check runs.
pub(super) const AUTO_UPDATE_STARTUP_DELAY_SECS: u64 = 5;

/// Iced sub-messages routed to the AppImage auto-updater controller.
#[derive(Debug, Clone)]
pub enum UpdateAction {
    SetAutoCheckEnabled(bool),
    CheckNow,
    AutoCheckTick,
    CheckFinished {
        seq: u64,
        manual: bool,
        result: Result<UpdateCheckOutcome, String>,
    },
    TogglePopover,
    ClosePopover,
    StartInstall,
    InstallProgress {
        seq: u64,
        downloaded: u64,
        total: Option<u64>,
    },
    InstallFinished {
        seq: u64,
        info: Box<ReleaseUpdateInfo>,
        result: Result<(), String>,
    },
    CancelInstall,
    SkipAvailableVersion,
    OpenReleasePage,
    RestartNow,
}

/// Lifecycle phase of the Linux AppImage updater.
#[derive(Debug, Clone, Default)]
pub(super) enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Box<ReleaseUpdateInfo>),
    Downloading {
        info: Box<ReleaseUpdateInfo>,
        downloaded: u64,
        total: Option<u64>,
    },
    ReadyToRestart(Box<ReleaseUpdateInfo>),
    Error(String),
}

/// Ephemeral runtime state for AppImage update checks and in-place replacement.
#[derive(Default)]
pub struct AppUpdateUiState {
    pub(super) config: Option<UpdaterConfig>,
    pub(super) phase: UpdatePhase,
    pub(super) etag: Option<String>,
    pub(super) check_seq: u64,
    pub(super) install_seq: u64,
    pub(super) cancel_flag: Option<Arc<AtomicBool>>,
    pub(super) writable_cache: Option<bool>,
}

impl AppUpdateUiState {
    pub(super) fn new(config: Option<UpdaterConfig>) -> Self {
        let writable_cache = config
            .as_ref()
            .map(|c| is_appimage_dir_writable(&c.appimage_path));
        Self {
            config,
            phase: UpdatePhase::Idle,
            etag: None,
            check_seq: 0,
            install_seq: 0,
            cancel_flag: None,
            writable_cache,
        }
    }

    pub(super) fn from_boot(detect_appimage: bool) -> Self {
        let cfg = detect_appimage
            .then(|| UpdaterConfig::from_current_env(env!("CARGO_PKG_VERSION")))
            .flatten();
        Self::new(cfg)
    }

    pub(super) fn is_appimage(&self) -> bool {
        self.config.is_some()
    }

    pub(super) fn should_auto_check(&self, settings: &crate::settings::AppSettings) -> bool {
        self.config.is_some() && settings.integrations.updates.auto_check_updates
    }

    fn is_dir_writable(&self) -> bool {
        self.writable_cache.unwrap_or(false)
    }

    fn cancel_active_download(&mut self) {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Release);
        }
        self.install_seq = self.install_seq.saturating_add(1);
    }

    fn current_release_url(&self) -> &str {
        match &self.phase {
            UpdatePhase::Available(info)
            | UpdatePhase::Downloading { info, .. }
            | UpdatePhase::ReadyToRestart(info) => info.html_url.as_str(),
            _ => DEFAULT_GITHUB_RELEASES_HTML_URL,
        }
    }
}

impl FolioApp {
    pub(super) fn update_app_updater(&mut self, action: UpdateAction) -> Task<Message> {
        match action {
            UpdateAction::SetAutoCheckEnabled(enabled) => {
                self.settings.integrations.updates.auto_check_updates = enabled;
                self.persist_settings();
                Task::none()
            }
            UpdateAction::CheckNow => self.start_update_check(true),
            UpdateAction::AutoCheckTick => {
                if self.app_update.should_auto_check(&self.settings) {
                    self.start_update_check(false)
                } else {
                    Task::none()
                }
            }
            UpdateAction::CheckFinished {
                seq,
                manual,
                result,
            } => {
                self.handle_update_check_finished(seq, manual, result);
                Task::none()
            }
            UpdateAction::TogglePopover => {
                if self.overlay.is_update_popover() {
                    self.overlay.close_update_popover();
                    self.focus_editor()
                } else {
                    self.open_overlay(ActiveOverlay::UpdatePopover);
                    Task::none()
                }
            }
            UpdateAction::ClosePopover => {
                self.overlay.close_update_popover();
                self.focus_editor()
            }
            UpdateAction::StartInstall => self.start_update_install(),
            UpdateAction::InstallProgress {
                seq,
                downloaded,
                total,
            } => {
                if seq == self.app_update.install_seq
                    && let UpdatePhase::Downloading {
                        downloaded: ref mut cur,
                        total: ref mut tot,
                        ..
                    } = self.app_update.phase
                {
                    *cur = downloaded;
                    *tot = total;
                }
                Task::none()
            }
            UpdateAction::InstallFinished { seq, info, result } => {
                self.handle_update_install_finished(seq, info, result);
                Task::none()
            }
            UpdateAction::CancelInstall => {
                self.cancel_update_install();
                Task::none()
            }
            UpdateAction::SkipAvailableVersion => {
                self.skip_available_update_version();
                self.focus_editor()
            }
            UpdateAction::OpenReleasePage => {
                let raw_url = self.app_update.current_release_url();
                let safe_url =
                    validate_release_html_url(raw_url, &UpdaterOriginPolicy::GitHubReleases)
                        .map(String::from)
                        .unwrap_or_else(|_| DEFAULT_GITHUB_RELEASES_HTML_URL.to_owned());
                if self.allow_external_open() {
                    super::widgets::open_url_in_browser(&safe_url);
                }
                self.overlay.close_update_popover();
                self.focus_editor()
            }
            UpdateAction::RestartNow => self.restart_updated_appimage(),
        }
    }

    fn allow_external_open(&self) -> bool {
        self.settings_path
            .as_deref()
            .is_none_or(|p| Some(p) == crate::settings::default_settings_path().as_deref())
    }

    fn start_update_check(&mut self, manual: bool) -> Task<Message> {
        let Some(cfg) = self.app_update.config.clone() else {
            return Task::none();
        };
        if matches!(
            self.app_update.phase,
            UpdatePhase::Checking
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::ReadyToRestart(_)
        ) {
            return Task::none();
        }
        self.app_update.check_seq = self.app_update.check_seq.saturating_add(1);
        let seq = self.app_update.check_seq;
        // Manual checks bypass the cached ETag so users always see a fresh answer.
        let etag = if manual {
            None
        } else {
            self.app_update.etag.clone()
        };
        if manual {
            self.app_update.phase = UpdatePhase::Checking;
        }
        let client = build_updater_http_client(Duration::from_secs(15), cfg.origin_policy.clone());
        Task::perform(
            async move { check_for_appimage_update(&client, &cfg, etag.as_deref()).await },
            move |result| {
                Message::Update(UpdateAction::CheckFinished {
                    seq,
                    manual,
                    result,
                })
            },
        )
    }

    fn handle_update_check_finished(
        &mut self,
        seq: u64,
        manual: bool,
        result: Result<UpdateCheckOutcome, String>,
    ) {
        if seq != self.app_update.check_seq {
            return;
        }
        match result {
            Ok(UpdateCheckOutcome::UpToDate { etag }) => {
                if etag.is_some() {
                    self.app_update.etag = etag;
                }
                if manual || matches!(self.app_update.phase, UpdatePhase::Checking) {
                    self.app_update.phase = UpdatePhase::UpToDate;
                    if manual {
                        self.status_toast = "Folio is up to date".into();
                    }
                }
            }
            Ok(UpdateCheckOutcome::UpdateAvailable { info, etag }) => {
                if etag.is_some() {
                    self.app_update.etag = etag;
                }
                let tag = info.tag_name.clone();
                if manual
                    && self.settings.integrations.updates.skipped_update_version.as_deref()
                        == Some(tag.as_str())
                {
                    self.settings.integrations.updates.skipped_update_version = None;
                    self.persist_settings();
                }
                self.app_update.phase = UpdatePhase::Available(info);
                if manual {
                    self.status_toast = format!("Folio {tag} is available");
                }
            }
            Err(err) => {
                if manual {
                    self.app_update.phase = UpdatePhase::Error(err);
                }
            }
        }
    }

    fn start_update_install(&mut self) -> Task<Message> {
        let Some(cfg) = self.app_update.config.clone() else {
            return Task::none();
        };
        let info = match &self.app_update.phase {
            UpdatePhase::Available(info) => info.clone(),
            _ => return Task::none(),
        };
        if !self.app_update.is_dir_writable() {
            self.app_update.phase = UpdatePhase::Error(
                "This AppImage sits in a read-only folder. Download the update from GitHub Releases."
                    .into(),
            );
            return Task::none();
        }
        self.app_update.cancel_active_download();
        let seq = self.app_update.install_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.app_update.cancel_flag = Some(Arc::clone(&cancel));
        let total_hint = info.asset_size;
        self.app_update.phase = UpdatePhase::Downloading {
            info: info.clone(),
            downloaded: 0,
            total: total_hint,
        };

        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
        let client = build_updater_http_client(Duration::from_secs(600), cfg.origin_policy.clone());

        crate::platform::spawn_async_task(async move {
            let mut last_emit = Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now);
            let tx_prog = tx.clone();
            let res = download_verify_and_install_appimage(
                &client,
                &cfg,
                &info,
                cancel,
                move |downloaded, total| {
                    if last_emit.elapsed() >= Duration::from_millis(80)
                        || total.is_some_and(|t| downloaded >= t)
                    {
                        let _ = tx_prog.send(Message::Update(UpdateAction::InstallProgress {
                            seq,
                            downloaded,
                            total,
                        }));
                        last_emit = Instant::now();
                    }
                },
            )
            .await
            .map(|_| ());
            let _ = tx.send(Message::Update(UpdateAction::InstallFinished {
                seq,
                info,
                result: res,
            }));
        });

        Task::stream(stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|msg| (msg, rx))
        }))
    }

    fn handle_update_install_finished(
        &mut self,
        seq: u64,
        info: Box<ReleaseUpdateInfo>,
        result: Result<(), String>,
    ) {
        if seq != self.app_update.install_seq {
            return;
        }
        self.app_update.cancel_flag = None;
        match result {
            Ok(()) => {
                let tag = info.tag_name.clone();
                self.app_update.phase = UpdatePhase::ReadyToRestart(info);
                self.status_toast = format!("Folio {tag} installed. Restart to finish.");
            }
            Err(err) => {
                self.app_update.phase = UpdatePhase::Error(err);
            }
        }
    }

    fn cancel_update_install(&mut self) {
        self.app_update.cancel_active_download();
        let prev = std::mem::take(&mut self.app_update.phase);
        self.app_update.phase = match prev {
            UpdatePhase::Downloading { info, .. } => UpdatePhase::Available(info),
            other => other,
        };
    }

    fn skip_available_update_version(&mut self) {
        if let UpdatePhase::Available(ref info) = self.app_update.phase {
            self.settings.integrations.updates.skipped_update_version = Some(info.tag_name.clone());
            self.persist_settings();
        }
        self.overlay.close_update_popover();
    }

    fn restart_updated_appimage(&mut self) -> Task<Message> {
        if self.app_update.config.is_none()
            || !matches!(self.app_update.phase, UpdatePhase::ReadyToRestart(_))
        {
            return Task::none();
        }
        if self.settings.writing.autosave_enabled {
            let unautosaved = self.force_flush_all_dirty_autosaves_sync();
            if !unautosaved.is_empty() {
                let docs = self.collect_dirty_summaries_for_ids(&unautosaved);
                if !docs.is_empty() {
                    self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
                        super::UnsavedChangesDialogState {
                            action: super::PendingCloseAction::RestartAppImage,
                            docs,
                        },
                    ));
                    return Task::none();
                }
            }
        } else {
            let docs = self.collect_open_dirty_summaries();
            if !docs.is_empty() {
                self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
                    super::UnsavedChangesDialogState {
                        action: super::PendingCloseAction::RestartAppImage,
                        docs,
                    },
                ));
                return Task::none();
            }
        }
        self.finish_restart_updated_appimage()
    }

    pub(super) fn finish_restart_updated_appimage(&mut self) -> Task<Message> {
        let Some(cfg) = self.app_update.config.clone() else {
            return Task::none();
        };
        if !matches!(self.app_update.phase, UpdatePhase::ReadyToRestart(_)) {
            return Task::none();
        }
        self.flush_autosave_worker_sync();
        let open_paths: Vec<OsString> = self
            .documents
            .values()
            .filter_map(|doc| doc.path.as_ref().map(|p| p.as_os_str().to_os_string()))
            .collect();
        match relaunch_appimage(&cfg.appimage_path, &open_paths) {
            Ok(()) => iced::exit(),
            Err(err) => {
                self.app_update.phase = UpdatePhase::Error(err);
                Task::none()
            }
        }
    }

    pub fn is_update_popover_open(&self) -> bool {
        self.overlay.is_update_popover()
    }

    /// Returns `true` when the quiet status-bar update icon should be shown.
    ///
    /// Stays completely hidden while up to date, idle, errored, or when the user skipped the
    /// currently offered version.
    pub fn should_show_status_update_indicator(&self) -> bool {
        match &self.app_update.phase {
            UpdatePhase::Available(info) => {
                self.settings
                    .integrations
                    .updates
                    .skipped_update_version
                    .as_deref()
                    != Some(info.tag_name.as_str())
            }
            UpdatePhase::Downloading { .. } | UpdatePhase::ReadyToRestart(_) => true,
            UpdatePhase::Idle | UpdatePhase::Checking | UpdatePhase::UpToDate | UpdatePhase::Error(_) => {
                false
            }
        }
    }

    pub fn is_update_ready_to_restart(&self) -> bool {
        matches!(self.app_update.phase, UpdatePhase::ReadyToRestart(_))
    }

    pub fn is_appimage_updater_configured(&self) -> bool {
        self.app_update.is_appimage()
    }

    pub fn set_appimage_updater_for_tests(&mut self, config: Option<UpdaterConfig>) {
        self.app_update = AppUpdateUiState::new(config);
    }

    pub fn inject_available_update_for_tests(&mut self, info: ReleaseUpdateInfo) {
        self.app_update.phase = UpdatePhase::Available(Box::new(info));
    }

    pub fn app_update_check_seq(&self) -> u64 {
        self.app_update.check_seq
    }

    pub fn app_update_install_seq(&self) -> u64 {
        self.app_update.install_seq
    }

    pub fn app_update_phase_name(&self) -> &'static str {
        match self.app_update.phase {
            UpdatePhase::Idle => "idle",
            UpdatePhase::Checking => "checking",
            UpdatePhase::UpToDate => "up_to_date",
            UpdatePhase::Available(_) => "available",
            UpdatePhase::Downloading { .. } => "downloading",
            UpdatePhase::ReadyToRestart(_) => "ready_to_restart",
            UpdatePhase::Error(_) => "error",
        }
    }

    pub fn should_auto_check_updates(&self) -> bool {
        self.app_update.should_auto_check(&self.settings)
    }

    /// Transitions an `Available` update into `Downloading` with an incremented `install_seq`
    /// without spawning a live HTTP download (for deterministic state-machine PBT).
    pub fn start_update_download_for_tests(&mut self) -> Option<u64> {
        let _ = self.app_update.config.as_ref()?;
        let info = match &self.app_update.phase {
            UpdatePhase::Available(info) => info.clone(),
            _ => return None,
        };
        if !self.app_update.is_dir_writable() {
            self.app_update.phase = UpdatePhase::Error(
                "This AppImage sits in a read-only folder. Download the update from GitHub Releases."
                    .into(),
            );
            return None;
        }
        self.app_update.cancel_active_download();
        let seq = self.app_update.install_seq;
        let total = info.asset_size;
        self.app_update.phase = UpdatePhase::Downloading {
            info,
            downloaded: 0,
            total,
        };
        Some(seq)
    }

    /// Ultra-subtle status-bar icon: muted circle-up-arrow with a very pale yellow dot in its
    /// upper-right corner when a release is available. Renders nothing when up to date.
    pub(super) fn view_status_update_trigger(
        &self,
        p: ThemePalette,
        surface_bg: [f32; 4],
    ) -> Option<Element<'_, Message>> {
        if !self.should_show_status_update_indicator() {
            return None;
        }
        let active = self.overlay.is_update_popover();
        let veil = self.motion.focus_veil.value();
        let is_dark = p.paper[0] < 0.5;
        let (mut icon_color, mut dot_color, progress_pct) = match &self.app_update.phase {
            UpdatePhase::Available(_) => {
                let pale_yellow = if is_dark {
                    Color::from_rgba(0.95, 0.87, 0.52, 0.88)
                } else {
                    Color::from_rgba(0.84, 0.74, 0.34, 0.90)
                };
                let ic = if active {
                    kit::rgba(p.accent)
                } else {
                    kit::rgba(p.muted_ink)
                };
                (ic, pale_yellow, None)
            }
            UpdatePhase::Downloading {
                downloaded, total, ..
            } => {
                let pct = total
                    .filter(|&t| t > 0)
                    .map(|t| ((*downloaded as f64 / t as f64) * 100.0).round() as u32);
                (kit::rgba(p.accent), kit::rgba(p.accent), pct)
            }
            UpdatePhase::ReadyToRestart(_) => {
                let soft_ready = if is_dark {
                    Color::from_rgba(0.62, 0.86, 0.68, 0.92)
                } else {
                    Color::from_rgba(0.28, 0.62, 0.40, 0.92)
                };
                let ic = if active {
                    kit::rgba(p.accent)
                } else {
                    kit::rgba(p.muted_ink)
                };
                (ic, soft_ready, None)
            }
            _ => return None,
        };
        icon_color.a *= veil;
        dot_color.a *= veil;

        let halo = kit::rgba(if active { p.selection } else { surface_bg });
        let dot = container(space::horizontal())
            .width(Length::Fixed(5.0))
            .height(Length::Fixed(5.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(dot_color)),
                border: Border {
                    color: halo,
                    width: 1.0,
                    radius: 999.0.into(),
                },
                ..Default::default()
            });

        let badged_icon = stack![
            container(icons::icon_svg(icons::CIRCLE_ARROW_UP_SVG, 14.0, icon_color))
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(22.0))
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center),
            container(dot)
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(22.0))
                .padding(Padding {
                    top: 3.0,
                    right: 3.0,
                    bottom: 0.0,
                    left: 0.0,
                })
                .align_x(iced::alignment::Horizontal::Right)
                .align_y(iced::alignment::Vertical::Top),
        ];

        let trigger_btn = if let Some(pct) = progress_pct {
            button(
                row![
                    badged_icon,
                    text(format!("{pct}%"))
                        .size(10.5)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(3)
                .align_y(Alignment::Center),
            )
            .height(Length::Fixed(22.0))
            .padding(Padding {
                top: 0.0,
                right: 6.0,
                bottom: 0.0,
                left: 0.0,
            })
        } else {
            button(badged_icon)
                .width(Length::Fixed(22.0))
                .height(Length::Fixed(22.0))
                .padding(0)
        };

        Some(kit::with_id(
            STATUS_UPDATE_TRIGGER_ID,
            trigger_btn
                .style(move |_, status| status_update_trigger_style(active, status, p))
                .on_press(Message::Update(UpdateAction::TogglePopover)),
        ))
    }

    /// Calm bottom-right anchored popover opened from the subtle status-bar update icon.
    pub(super) fn view_update_popover(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let resp = self.responsive_metrics();
        let card_w = resp.clamp_popover_width(308.0);
        let bottom_pad = self.bottom_popover_clearance();
        let max_card_h = (resp.window_size.height - bottom_pad - 8.0).max(140.0);
        let side_pad = if resp.is_phone_width() { 8.0 } else { 16.0 };
        let bar_w = (card_w - 28.0).clamp(120.0, 280.0);
        let current_ver = self
            .app_update
            .config
            .as_ref()
            .map(|c| c.current_version.to_string())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let (heading, body_el, footer_el) = self.build_update_popover_parts(&current_ver, bar_w, p);

        let header = row![
            icons::icon_svg(icons::CIRCLE_ARROW_UP_SVG, 14.0, kit::rgba(p.accent)),
            text(heading)
                .size(12.5)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            space::horizontal(),
            kit::subtle_button(
                "Close",
                Message::Update(UpdateAction::ClosePopover),
                p,
            ),
        ]
        .spacing(7)
        .align_y(Alignment::Center);

        let card = opaque(
            container(
                column![
                    container(header).padding([8, 12]),
                    kit::hairline_h(p.border),
                    container(
                        iced::widget::scrollable(container(body_el).padding([10, 12]))
                            .height(Length::Shrink),
                    )
                    .width(Length::Fill)
                    .max_height((max_card_h - 88.0).max(60.0)),
                    kit::hairline_h(p.border),
                    container(footer_el).padding([8, 12]),
                ]
                .width(Length::Fill),
            )
            .id(Id::new(UPDATE_POPOVER_ID))
            .width(Length::Fixed(card_w))
            .max_height(max_card_h)
            .style(move |_| kit::elevated_popover_surface(p)),
        );

        let backdrop = mouse_area(
            container(space::horizontal())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::Update(UpdateAction::ClosePopover));

        let anchored = container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(iced::alignment::Horizontal::Right)
            .align_y(iced::alignment::Vertical::Bottom)
            .padding(Padding {
                top: 8.0,
                right: side_pad,
                bottom: bottom_pad,
                left: side_pad,
            });

        stack![backdrop, anchored].into()
    }

    fn build_available_popover_parts<'a>(
        &'a self,
        info: &'a ReleaseUpdateInfo,
        current_ver: &str,
        p: ThemePalette,
    ) -> (&'static str, Element<'a, Message>, Element<'a, Message>) {
        let writable = self.app_update.is_dir_writable();
        let notes_preview = summarize_release_notes(&info.body);
        let mut body = column![
            text(format!("Folio {} is available", info.tag_name))
                .size(12.5)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            text(format!("Installed: v{current_ver} · SHA-256 verified"))
                .size(11.0)
                .color(kit::rgba(p.muted_ink)),
        ]
        .spacing(4);
        if !notes_preview.is_empty() {
            body = body.push(text(notes_preview).size(11.0).color(kit::rgba(p.muted_ink)));
        }
        if !writable {
            body = body.push(
                text("AppImage directory is read-only; download manually from GitHub.")
                    .size(11.0)
                    .color(kit::rgba(p.spell_error)),
            );
        }
        let mut footer = row![
            kit::with_id(
                UPDATE_POPOVER_SKIP_ID,
                kit::subtle_button(
                    "Skip",
                    Message::Update(UpdateAction::SkipAvailableVersion),
                    p,
                ),
            ),
            kit::with_id(
                UPDATE_POPOVER_OPEN_RELEASE_ID,
                kit::subtle_button(
                    "Notes",
                    Message::Update(UpdateAction::OpenReleasePage),
                    p,
                ),
            ),
            space::horizontal(),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        if writable {
            footer = footer.push(kit::with_id(
                UPDATE_POPOVER_INSTALL_ID,
                kit::primary_button("Update now", Message::Update(UpdateAction::StartInstall), p),
            ));
        }
        ("Update available", body.into(), footer.into())
    }

    fn build_update_popover_parts<'a>(
        &'a self,
        current_ver: &str,
        bar_w: f32,
        p: ThemePalette,
    ) -> (&'static str, Element<'a, Message>, Element<'a, Message>) {
        match &self.app_update.phase {
            UpdatePhase::Available(info) => {
                self.build_available_popover_parts(info, current_ver, p)
            }
            UpdatePhase::Downloading {
                info,
                downloaded,
                total,
            } => {
                let ratio = total
                    .filter(|&t| t > 0)
                    .map_or(0.0, |t| (*downloaded as f32 / t as f32).clamp(0.0, 1.0));
                let status_line = match total {
                    Some(t) if *t > 0 => format!(
                        "{} / {}",
                        format_megabytes(*downloaded),
                        format_megabytes(*t)
                    ),
                    _ => format!("{} downloaded", format_megabytes(*downloaded)),
                };
                let body = column![
                    text(format!("Downloading Folio {}…", info.tag_name))
                        .size(12.0)
                        .color(kit::rgba(p.ink)),
                    kit::progress_bar(ratio, bar_w, 4.0, p),
                    text(status_line).size(11.0).color(kit::rgba(p.muted_ink)),
                ]
                .spacing(6);
                let footer = row![
                    space::horizontal(),
                    kit::with_id(
                        UPDATE_POPOVER_CANCEL_ID,
                        kit::subtle_button("Cancel", Message::Update(UpdateAction::CancelInstall), p),
                    ),
                ]
                .align_y(Alignment::Center);
                ("Downloading update", body.into(), footer.into())
            }
            UpdatePhase::ReadyToRestart(info) => {
                let body = column![
                    text(format!("Folio {} is installed", info.tag_name))
                        .size(12.5)
                        .font(kit::ui_font_semibold())
                        .color(kit::rgba(p.ink)),
                    text("Restart Folio to switch to the updated AppImage.")
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                ]
                .spacing(4);
                let footer = row![
                    kit::with_id(
                        UPDATE_POPOVER_LATER_ID,
                        kit::subtle_button("Later", Message::Update(UpdateAction::ClosePopover), p),
                    ),
                    space::horizontal(),
                    kit::with_id(
                        UPDATE_POPOVER_RESTART_ID,
                        kit::primary_button(
                            "Restart now",
                            Message::Update(UpdateAction::RestartNow),
                            p,
                        ),
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                ("Ready to restart", body.into(), footer.into())
            }
            UpdatePhase::Error(err) => {
                let body = column![
                    text(err.as_str()).size(11.5).color(kit::rgba(p.spell_error)),
                ];
                let footer = row![
                    kit::with_id(
                        UPDATE_POPOVER_OPEN_RELEASE_ID,
                        kit::subtle_button(
                            "GitHub Releases",
                            Message::Update(UpdateAction::OpenReleasePage),
                            p,
                        ),
                    ),
                    space::horizontal(),
                    kit::secondary_button("Check again", Message::Update(UpdateAction::CheckNow), p),
                ]
                .spacing(6)
                .align_y(Alignment::Center);
                ("Update failed", body.into(), footer.into())
            }
            UpdatePhase::Idle | UpdatePhase::Checking | UpdatePhase::UpToDate => {
                let body = column![
                    text(format!("Folio v{current_ver} is up to date."))
                        .size(11.5)
                        .color(kit::rgba(p.muted_ink)),
                ];
                let footer = row![
                    space::horizontal(),
                    kit::secondary_button("Check now", Message::Update(UpdateAction::CheckNow), p),
                ];
                ("App updates", body.into(), footer.into())
            }
        }
    }

    /// Dedicated `Settings > Updates` tab view.
    pub(super) fn view_settings_updates(&self) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        let current_ver = self
            .app_update
            .config
            .as_ref()
            .map(|c| c.current_version.to_string())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());

        let stacked = self.settings_stack_rows();
        let (intro, rows): (&str, Vec<Element<'_, Message>>) = if !self.app_update.is_appimage() {
            let info = column![
                text(format!("Folio v{current_ver}"))
                    .size(12.5)
                    .font(kit::ui_font_semibold())
                    .color(kit::rgba(p.ink)),
                text("Automatic updates are managed outside Folio for this installation.")
                    .size(11.0)
                    .color(kit::rgba(p.muted_ink)),
            ]
            .spacing(3)
            .width(Length::Fill);
            let btn = kit::secondary_button(
                "GitHub Releases",
                Message::Update(UpdateAction::OpenReleasePage),
                p,
            );
            let row_el: Element<'_, Message> = if stacked {
                column![info, btn].spacing(8).width(Length::Fill).into()
            } else {
                row![info, btn]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .into()
            };
            (
                "Automatic in-place updates apply to Linux AppImage builds. Packages installed through Nix, Homebrew, or your distribution update through their package manager.",
                vec![row_el],
            )
        } else {
            let (status_text, is_error, action_btn) = self.settings_update_status(p);
            let info = column![
                text(format!("Folio v{current_ver}"))
                    .size(12.5)
                    .font(kit::ui_font_semibold())
                    .color(kit::rgba(p.ink)),
                text(status_text)
                    .size(11.0)
                    .color(kit::rgba(if is_error { p.spell_error } else { p.muted_ink })),
            ]
            .spacing(3)
            .width(Length::Fill);
            let status_row: Element<'_, Message> = if stacked {
                column![info, action_btn]
                    .spacing(8)
                    .width(Length::Fill)
                    .into()
            } else {
                row![info, action_btn]
                    .spacing(12)
                    .align_y(Alignment::Center)
                    .into()
            };

            let toggle_row: Element<'_, Message> = column![
                kit::with_id(
                    SETTINGS_AUTO_UPDATE_CHECKBOX_ID,
                    kit::checkbox_option(
                        self.settings.integrations.updates.auto_check_updates,
                        "Automatically check for AppImage updates",
                        |v| Message::Update(UpdateAction::SetAutoCheckEnabled(v)),
                        p,
                    ),
                ),
                container(
                    text("Checks once at launch and every 6 hours using ETag caching.")
                        .size(11.0)
                        .color(kit::rgba(p.muted_ink)),
                )
                .padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 0.0,
                    left: 22.0,
                }),
            ]
            .spacing(4)
            .into();

            (
                "Folio checks GitHub Releases quietly in the background and verifies downloads with SHA-256 before replacing your AppImage.",
                vec![status_row, toggle_row],
            )
        };

        let body = column![
            text(intro).size(11.5).color(kit::rgba(p.muted_ink)),
            kit::grouped_card(rows, p),
        ]
        .spacing(10);

        kit::topic_section("App updates", body, p)
    }

    fn settings_update_status(&self, p: ThemePalette) -> (String, bool, Element<'_, Message>) {
        match &self.app_update.phase {
            UpdatePhase::Idle => (
                "Watches GitHub Releases for new AppImage builds.".into(),
                false,
                kit::with_id(
                    SETTINGS_UPDATE_CHECK_NOW_ID,
                    kit::secondary_button("Check now", Message::Update(UpdateAction::CheckNow), p),
                ),
            ),
            UpdatePhase::Checking => (
                "Checking GitHub Releases…".into(),
                false,
                text("Checking…")
                    .size(11.5)
                    .color(kit::rgba(p.muted_ink))
                    .into(),
            ),
            UpdatePhase::UpToDate => (
                "You are running the latest release.".into(),
                false,
                kit::with_id(
                    SETTINGS_UPDATE_CHECK_NOW_ID,
                    kit::secondary_button("Check now", Message::Update(UpdateAction::CheckNow), p),
                ),
            ),
            UpdatePhase::Available(info) => {
                let btn = if self.app_update.is_dir_writable() {
                    kit::with_id(
                        SETTINGS_UPDATE_INSTALL_ID,
                        kit::primary_button(
                            "Update now",
                            Message::Update(UpdateAction::StartInstall),
                            p,
                        ),
                    )
                } else {
                    kit::secondary_button(
                        "Release page",
                        Message::Update(UpdateAction::OpenReleasePage),
                        p,
                    )
                };
                (
                    format!("Folio {} is available.", info.tag_name),
                    false,
                    btn,
                )
            }
            UpdatePhase::Downloading {
                info,
                downloaded,
                total,
            } => {
                let detail = match total {
                    Some(t) if *t > 0 => format!(
                        "Downloading {} ({} / {})…",
                        info.tag_name,
                        format_megabytes(*downloaded),
                        format_megabytes(*t)
                    ),
                    _ => format!(
                        "Downloading {} ({})…",
                        info.tag_name,
                        format_megabytes(*downloaded)
                    ),
                };
                (
                    detail,
                    false,
                    kit::subtle_button("Cancel", Message::Update(UpdateAction::CancelInstall), p),
                )
            }
            UpdatePhase::ReadyToRestart(info) => (
                format!("Folio {} installed. Restart to finish updating.", info.tag_name),
                false,
                kit::with_id(
                    SETTINGS_UPDATE_RESTART_ID,
                    kit::primary_button("Restart now", Message::Update(UpdateAction::RestartNow), p),
                ),
            ),
            UpdatePhase::Error(err) => (
                err.clone(),
                true,
                kit::with_id(
                    SETTINGS_UPDATE_CHECK_NOW_ID,
                    kit::secondary_button("Retry", Message::Update(UpdateAction::CheckNow), p),
                ),
            ),
        }
    }
}

fn status_update_trigger_style(
    active: bool,
    status: button::Status,
    p: ThemePalette,
) -> button::Style {
    let bg = if active {
        Some(Background::Color(kit::rgba(p.selection)))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(kit::rgba(p.code_bg)))
    } else {
        None
    };
    button::Style {
        background: bg,
        text_color: kit::rgba(if active { p.accent } else { p.muted_ink }),
        border: Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

fn format_megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

fn summarize_release_notes(body: &str) -> String {
    let lines: Vec<&str> = body
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .take(2)
        .collect();
    let joined = lines.join("\n");
    if joined.chars().count() > 140 {
        let clipped: String = joined.chars().take(137).collect();
        format!("{clipped}…")
    } else {
        joined
    }
}
