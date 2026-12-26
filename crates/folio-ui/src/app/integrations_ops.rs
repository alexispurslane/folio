//! External account integrations (`Settings > Integrations`), ATProto authentication/scanning,
//! and local browser archive / credential persistence for `FolioApp`.

use super::citations_ops::spawn_local_browser_watcher;
use super::publish_ops::PublishFinishedPayload;
use super::substack_ops::resolve_substack_config_path;
use super::widgets::open_url_in_browser;
use super::{FolioApp, Message};
use crate::workspace::DocId;
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoAuthOutcome, AtprotoClient, AtprotoClientConfig,
    AtprotoCredentials, DEFAULT_ATPROTO_MOBILE_REDIRECT_URI, PendingAtprotoDeepLinkOAuth,
    PublicationFormat, PublicationPublishResult, ScannedPublication,
    complete_atproto_deep_link_oauth, complete_atproto_oauth, create_legacy_session,
    scan_publications, start_atproto_deep_link_oauth, start_atproto_oauth,
};
use folio_integrations::{EndpointPolicy, build_no_redirect_http_client};
use folio_integrations::firefox_sync::FirefoxSyncCredentials;
use folio_integrations::substack::{DiscoveredSubstackPublication, SubstackPublishOutcome};
use iced::Task;
use iced::widget::image;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Stable semantic widget IDs for `Settings > Integrations`.
pub const SETTINGS_NAV_INTEGRATIONS_ID: &str = "settings-nav-integrations";
pub const SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID: &str = "settings-local-firefox-checkbox";
pub const SETTINGS_LOCAL_CHROME_CHECKBOX_ID: &str = "settings-local-chrome-checkbox";
pub const SETTINGS_FIREFOX_SIGNIN_ID: &str = "settings-firefox-signin";
pub const SETTINGS_FIREFOX_SYNC_CHECKBOX_ID: &str = "settings-firefox-sync-checkbox";
pub const SETTINGS_FIREFOX_DISCONNECT_ID: &str = "settings-firefox-disconnect";
pub const SETTINGS_ATPROTO_SIGNIN_ID: &str = "settings-atproto-signin";
pub const ATPROTO_HANDLE_INPUT_ID: &str = "atproto-handle-input";
pub const ATPROTO_OAUTH_START_ID: &str = "atproto-oauth-start";
pub const ATPROTO_TOGGLE_LEGACY_MODE_ID: &str = "atproto-toggle-legacy-mode";
pub const ATPROTO_PASSWORD_INPUT_ID: &str = "atproto-password-input";
pub const ATPROTO_2FA_INPUT_ID: &str = "atproto-2fa-input";
pub const ATPROTO_LEGACY_SUBMIT_ID: &str = "atproto-legacy-submit";
pub const ATPROTO_SIGNIN_CANCEL_ID: &str = "atproto-signin-cancel";
pub const SETTINGS_ATPROTO_CHECKBOX_ID: &str = "settings-atproto-checkbox";
pub const SETTINGS_ATPROTO_DISCONNECT_ID: &str = "settings-atproto-disconnect";

const OAUTH_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

/// Single-use cloneable wrapper carrying an in-flight ATProto deep-link OAuth session across
/// `IntegrationsAction` (since `PendingAtprotoDeepLinkOAuth` intentionally does not derive `Clone`).
#[derive(Clone)]
pub struct PendingAtprotoDeepLinkPayload(Arc<Mutex<Option<PendingAtprotoDeepLinkOAuth>>>);

impl std::fmt::Debug for PendingAtprotoDeepLinkPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingAtprotoDeepLinkPayload")
            .finish_non_exhaustive()
    }
}

impl PendingAtprotoDeepLinkPayload {
    pub(super) fn new(pending: PendingAtprotoDeepLinkOAuth) -> Self {
        Self(Arc::new(Mutex::new(Some(pending))))
    }

    pub(super) fn take(&self) -> Option<PendingAtprotoDeepLinkOAuth> {
        self.0.lock().ok().and_then(|mut guard| guard.take())
    }
}

/// Iced sub-messages routed to the Integrations and Publish owner.
#[derive(Debug, Clone)]
pub enum IntegrationsAction {
    SetLocalFirefoxArchiveEnabled(bool),
    SetLocalChromeArchiveEnabled(bool),
    SetFirefoxSyncEnabled(bool),
    SetAtprotoPublishingEnabled(bool),
    OpenAtprotoSignIn,
    CancelAtprotoSignIn,
    ToggleAtprotoLegacyMode,
    AtprotoHandleChanged(String),
    AtprotoPasswordChanged(String),
    AtprotoTwoFactorChanged(String),
    StartAtprotoOAuth,
    SubmitAtprotoLegacy,
    AtprotoDeepLinkPrepared {
        seq: u64,
        result: Result<PendingAtprotoDeepLinkPayload, String>,
    },
    AtprotoOAuthFinished {
        seq: u64,
        result: Result<Box<AtprotoAccountSession>, String>,
    },
    AtprotoLegacyFinished {
        seq: u64,
        result: Result<AtprotoAuthOutcome, String>,
    },
    RefreshAtprotoPublications,
    AtprotoScanFinished {
        seq: u64,
        updated_credentials: Option<Box<AtprotoCredentials>>,
        result: Result<Vec<ScannedPublication>, String>,
    },
    DisconnectAtproto,
    SetSubstackPublishingEnabled(bool),
    OpenSubstackConnectForm,
    OpenSubstackWizardAt(super::substack_ops::SubstackWizardStep),
    SetSubstackWizardStep(super::substack_ops::SubstackWizardStep),
    SetSubstackWizardBrowser(super::substack_ops::SubstackBrowserKind),
    OpenSubstackExtensionFolder,
    CopySubstackExtensionPath,
    CancelSubstackConnectForm,
    SubstackUrlChanged(String),
    SubstackNameChanged(String),
    AddSubstackPublication,
    RemoveSubstackPublication(String),
    DisconnectSubstack,
    StartSubstackBrowserDetect,
    SubstackDetectFinished {
        seq: u64,
        result: Result<Vec<DiscoveredSubstackPublication>, String>,
    },
    OpenPublishDialog,
    PublishDocPrepared {
        doc_id: DocId,
        doc_version: u64,
        common: Arc<folio_integrations::publish::CommonPublishDoc>,
        substack_notice: Option<String>,
    },
    ClosePublishDialog,
    PublishTitleChanged(String),
    PublishDescriptionChanged(String),
    TogglePublishPublication {
        uri: String,
        checked: bool,
    },
    SetPublicationFormatOverride {
        uri: String,
        format: PublicationFormat,
    },
    SubmitPublish,
    PublishFinished {
        seq: u64,
        doc_id: DocId,
        updated_credentials: Option<Box<AtprotoCredentials>>,
        results: Vec<PublicationPublishResult>,
        substack_results: Vec<SubstackPublishOutcome>,
    },
}

/// Inline sign-in state inside the ATProto row of `Settings > Integrations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum AtprotoSignInMode {
    #[default]
    Collapsed,
    OAuth,
    Legacy,
    LegacyNeeds2Fa,
}

/// Owned ATProto account session and ephemeral sign-in/scan state on `FolioApp`.
#[derive(Default)]
pub struct AtprotoUiState {
    pub(super) account_path: Option<PathBuf>,
    pub(super) session: Option<AtprotoAccountSession>,
    pub(super) icon_handles: HashMap<String, image::Handle>,
    pub(super) client_config_override: Option<AtprotoClientConfig>,
    pub(super) signin_mode: AtprotoSignInMode,
    pub(super) handle_input: String,
    pub(super) password_input: String,
    pub(super) two_factor_input: String,
    pub(super) signin_message: Option<String>,
    pub(super) signin_is_error: bool,
    pub(super) auth_seq: u64,
    pub(super) auth_completed_seq: u64,
    pub(super) pending_deep_link_oauth: Option<(u64, PendingAtprotoDeepLinkOAuth)>,
    pub(super) scan_seq: u64,
    pub(super) scan_completed_seq: u64,
}

impl AtprotoUiState {
    pub(super) fn new(
        account_path: Option<PathBuf>,
        session: Option<AtprotoAccountSession>,
    ) -> Self {
        let icon_handles = session
            .as_ref()
            .map(|s| build_publication_icon_handles(&s.publications))
            .unwrap_or_default();
        Self {
            account_path,
            session,
            icon_handles,
            ..Self::default()
        }
    }

    pub(super) fn is_auth_in_flight(&self) -> bool {
        self.auth_seq > self.auth_completed_seq
    }

    pub(super) fn is_scan_in_flight(&self) -> bool {
        self.scan_seq > self.scan_completed_seq
    }

    fn reset_signin_form(&mut self) {
        self.signin_mode = AtprotoSignInMode::Collapsed;
        self.password_input.clear();
        self.two_factor_input.clear();
        self.signin_message = None;
        self.signin_is_error = false;
        self.pending_deep_link_oauth = None;
    }

    fn rebuild_icon_handles(&mut self) {
        self.icon_handles = self
            .session
            .as_ref()
            .map(|s| build_publication_icon_handles(&s.publications))
            .unwrap_or_default();
    }
}

fn build_publication_icon_handles(
    publications: &[ScannedPublication],
) -> HashMap<String, image::Handle> {
    publications
        .iter()
        .filter_map(|p| {
            let bytes = p.icon_bytes.as_ref().filter(|b| !b.is_empty())?;
            Some((p.at_uri.clone(), image::Handle::from_bytes(bytes.clone())))
        })
        .collect()
}

/// Resolved integration credential paths and load flags computed once during `boot_with_config`.
pub(super) struct BootIntegrationPaths {
    pub(super) firefox_sync_path: Option<PathBuf>,
    pub(super) atproto_account_path: Option<PathBuf>,
    pub(super) substack_config_path: Option<PathBuf>,
    pub(super) load_firefox_sync: bool,
    pub(super) load_atproto: bool,
    pub(super) load_substack: bool,
}

impl BootIntegrationPaths {
    pub(super) fn background_options<'a>(
        &'a self,
        citations_db_path: Option<&'a Path>,
        spawn_local_firefox_watcher: bool,
        spawn_local_chrome_watcher: bool,
    ) -> super::citations_ops::BackgroundBootOptions<'a> {
        super::citations_ops::BackgroundBootOptions {
            citations_db_path,
            spawn_local_firefox_watcher,
            spawn_local_chrome_watcher,
            load_firefox_sync_from_path: self
                .load_firefox_sync
                .then_some(self.firefox_sync_path.as_deref())
                .flatten(),
            load_atproto_from_path: self
                .load_atproto
                .then_some(self.atproto_account_path.as_deref())
                .flatten(),
            load_substack_from_path: self
                .load_substack
                .then_some(self.substack_config_path.as_deref())
                .flatten(),
        }
    }
}

pub(super) fn resolve_boot_integration_paths(
    settings_path: Option<&Path>,
    load_sync_creds: bool,
) -> BootIntegrationPaths {
    let isolated = is_isolated_settings_path(settings_path);
    let has_atproto_env =
        std::env::var_os("FOLIO_ATPROTO_ACCOUNT_PATH").is_some_and(|v| !v.is_empty());
    let has_substack_env =
        std::env::var_os("FOLIO_SUBSTACK_CONFIG_PATH").is_some_and(|v| !v.is_empty());
    BootIntegrationPaths {
        firefox_sync_path: resolve_firefox_sync_path(settings_path),
        atproto_account_path: resolve_atproto_account_path(settings_path),
        substack_config_path: resolve_substack_config_path(settings_path),
        load_firefox_sync: load_sync_creds || isolated,
        load_atproto: load_sync_creds || isolated || has_atproto_env,
        load_substack: load_sync_creds || isolated || has_substack_env,
    }
}

/// Returns `true` when `settings_path` points to a non-default temporary/isolated settings file.
pub(super) fn is_isolated_settings_path(settings_path: Option<&Path>) -> bool {
    let default_settings = crate::settings::default_settings_path();
    settings_path.is_some_and(|sp| default_settings.as_deref() != Some(sp))
}

/// Resolves the Firefox Sync credential path (isolated beside temp `settings.json` in tests).
#[must_use]
pub fn resolve_firefox_sync_path(settings_path: Option<&Path>) -> Option<PathBuf> {
    if is_isolated_settings_path(settings_path)
        && let Some(parent) = settings_path.and_then(Path::parent)
    {
        return Some(parent.join("firefox_sync.json"));
    }
    FirefoxSyncCredentials::default_path()
}

/// Resolves the ATProto account credential & publication cache path:
/// `FOLIO_ATPROTO_ACCOUNT_PATH` -> `<settings_dir>/atproto_account.json` when using an isolated
/// non-default `settings.json` -> `AtprotoAccountSession::default_path()` in production.
#[must_use]
pub fn resolve_atproto_account_path(settings_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("FOLIO_ATPROTO_ACCOUNT_PATH")
        && !override_path.is_empty()
    {
        return Some(PathBuf::from(override_path));
    }
    if is_isolated_settings_path(settings_path)
        && let Some(parent) = settings_path.and_then(Path::parent)
    {
        return Some(parent.join("atproto_account.json"));
    }
    AtprotoAccountSession::default_path()
}

/// Resolves `AtprotoClientConfig` from an explicit test override or optional
/// `FOLIO_ATPROTO_PLC_URL` / `FOLIO_ATPROTO_PUBLIC_API_URL` environment variables.
#[must_use]
pub fn resolve_atproto_client_config(
    override_cfg: Option<&AtprotoClientConfig>,
) -> AtprotoClientConfig {
    if let Some(cfg) = override_cfg {
        return cfg.clone();
    }
    let mut cfg = AtprotoClientConfig::default();
    if let Ok(plc) = std::env::var("FOLIO_ATPROTO_PLC_URL")
        && !plc.trim().is_empty()
    {
        cfg.plc_directory_url = plc.trim().to_owned();
    }
    if let Ok(api) = std::env::var("FOLIO_ATPROTO_PUBLIC_API_URL")
        && !api.trim().is_empty()
    {
        cfg.public_api_url = api.trim().to_owned();
    }
    cfg
}

struct PreparedAtprotoOAuthStart {
    seq: u64,
    http: reqwest::Client,
    cfg: AtprotoClientConfig,
    handle: String,
}

enum AtprotoOAuthStartPrep {
    AlreadyInFlight,
    MissingHandle,
    Ready(PreparedAtprotoOAuthStart),
}

struct PreparedAtprotoDeepLinkComplete {
    seq: u64,
    http: reqwest::Client,
    pending: PendingAtprotoDeepLinkOAuth,
    callback_url: String,
}

struct PreparedLegacySignIn {
    seq: u64,
    http: reqwest::Client,
    cfg: AtprotoClientConfig,
    handle: String,
    password: String,
    two_factor: Option<String>,
}

struct PreparedScanJob {
    seq: u64,
    http: reqwest::Client,
    endpoint_policy: EndpointPolicy,
    session: AtprotoAccountSession,
}

async fn run_atproto_oauth_job(
    http: reqwest::Client,
    cfg: AtprotoClientConfig,
    handle: String,
) -> Result<Box<AtprotoAccountSession>, String> {
    let pending = Box::pin(start_atproto_oauth(&http, &handle, &cfg))
        .await
        .map_err(|e| e.to_string())?;
    open_url_in_browser(&pending.authorize_url);
    Box::pin(complete_atproto_oauth(&http, pending, OAUTH_CALLBACK_TIMEOUT))
        .await
        .map(Box::new)
        .map_err(|e| e.to_string())
}

async fn run_atproto_deep_link_prepare_job(
    job: PreparedAtprotoOAuthStart,
) -> Result<PendingAtprotoDeepLinkPayload, String> {
    Box::pin(start_atproto_deep_link_oauth(
        &job.http,
        &job.handle,
        DEFAULT_ATPROTO_MOBILE_REDIRECT_URI,
        &job.cfg,
    ))
    .await
    .map(PendingAtprotoDeepLinkPayload::new)
    .map_err(|e| e.to_string())
}

async fn run_atproto_deep_link_complete_job(
    job: PreparedAtprotoDeepLinkComplete,
) -> Result<Box<AtprotoAccountSession>, String> {
    Box::pin(complete_atproto_deep_link_oauth(
        &job.http,
        job.pending,
        &job.callback_url,
    ))
    .await
    .map(Box::new)
    .map_err(|e| e.to_string())
}

async fn run_atproto_legacy_job(
    job: PreparedLegacySignIn,
) -> Result<AtprotoAuthOutcome, String> {
    Box::pin(create_legacy_session(
        &job.http,
        &job.handle,
        &job.password,
        job.two_factor.as_deref(),
        &job.cfg,
    ))
    .await
    .map_err(|e| e.to_string())
}

async fn run_atproto_scan_job(
    mut job: PreparedScanJob,
) -> (Option<Box<AtprotoCredentials>>, Result<Vec<ScannedPublication>, String>) {
    let mut client =
        AtprotoClient::new(&job.http, &mut job.session).with_endpoint_policy(job.endpoint_policy);
    let outcome = Box::pin(scan_publications(&mut client))
        .await
        .map_err(|e| e.to_string());
    let dirty = client.take_credentials_dirty();
    let updated_credentials = dirty.then(|| Box::new(job.session.credentials));
    (updated_credentials, outcome)
}

/// Executes an ATProto async future on a dedicated `spawn_blocking` current-thread runtime on
/// native targets, or directly on the browser's single-threaded microtask executor on `wasm32`.
pub(super) async fn run_on_blocking_runtime<F, Fut, E, T>(build_future: F, on_err: E) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    E: Fn() -> T + Send + Sync + 'static,
    T: Send + 'static,
{
    #[cfg(not(target_arch = "wasm32"))]
    {
        let fallback = std::sync::Arc::new(on_err);
        let fallback_bg = std::sync::Arc::clone(&fallback);
        tokio::task::spawn_blocking(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map(|rt| rt.block_on(build_future()))
                .unwrap_or_else(|_| fallback_bg())
        })
        .await
        .unwrap_or_else(|_| fallback())
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = on_err;
        build_future().await
    }
}

fn merge_scanned_publications(
    existing: &[ScannedPublication],
    mut scanned: Vec<ScannedPublication>,
) -> Vec<ScannedPublication> {
    let prev_overrides: HashMap<&str, PublicationFormat> = existing
        .iter()
        .filter_map(|p| p.format_override.map(|f| (p.at_uri.as_str(), f)))
        .collect();
    for pub_rec in &mut scanned {
        if let Some(&fmt) = prev_overrides.get(pub_rec.at_uri.as_str()) {
            pub_rec.format_override = Some(fmt);
        }
    }
    scanned
}

impl FolioApp {
    /// Returns the currently signed-in ATProto session, if any.
    #[must_use]
    pub fn atproto_session(&self) -> Option<&AtprotoAccountSession> {
        self.atproto_ui.session.as_ref()
    }

    /// Returns the resolved ATProto account persistence path, if any.
    #[must_use]
    pub fn atproto_account_path(&self) -> Option<&Path> {
        self.atproto_ui.account_path.as_deref()
    }

    /// Returns `true` when Firefox Sync cloud credentials are connected.
    #[must_use]
    pub fn is_firefox_sync_signed_in(&self) -> bool {
        self.citations_ui.cloud_sync.creds.is_some()
    }

    /// Returns `true` when a local Firefox/Zen SQLite watcher is currently spawned.
    #[must_use]
    pub fn has_firefox_watcher_running(&self) -> bool {
        self.citations_ui.firefox_watcher.is_some()
    }

    /// Overrides `AtprotoClientConfig` for isolated parallel mock-PDS tests.
    pub fn set_atproto_client_config_for_tests(&mut self, cfg: Option<AtprotoClientConfig>) {
        self.atproto_ui.client_config_override = cfg;
    }

    /// Overrides whether native mobile OAuth deep links are active in headless tests.
    pub fn set_mobile_oauth_deep_link_supported_for_tests(&mut self, override_val: Option<bool>) {
        self.test_hooks.mobile_oauth_deep_link_override = override_val;
    }

    /// Returns `true` when Firefox Sync is waiting for an OAuth callback.
    #[must_use]
    pub fn has_pending_firefox_sync_auth(&self) -> bool {
        self.citations_ui.cloud_sync.pending_fxa.is_some()
    }

    /// Returns `true` when a Firefox Sync token exchange or sync request is in flight.
    #[must_use]
    pub fn is_firefox_sync_in_flight(&self) -> bool {
        self.citations_ui.cloud_sync.in_flight
    }

    /// Returns the current Firefox Sync redirect URL input buffer.
    #[must_use]
    pub fn firefox_sync_redirect_input(&self) -> &str {
        &self.citations_ui.cloud_sync.fxa_redirect_input
    }

    /// Returns `true` when an ATProto deep-link OAuth flow is waiting for a callback URL.
    #[must_use]
    pub fn has_pending_atproto_deep_link(&self) -> bool {
        self.atproto_ui.pending_deep_link_oauth.is_some()
    }

    /// Returns `true` when an ATProto sign-in request is currently in flight.
    #[must_use]
    pub fn is_atproto_auth_in_flight(&self) -> bool {
        self.atproto_ui.is_auth_in_flight()
    }

    /// Returns the current inline ATProto sign-in status message, if any.
    #[must_use]
    pub fn atproto_signin_message(&self) -> Option<&str> {
        self.atproto_ui.signin_message.as_deref()
    }

    /// Starts an ATProto deep-link OAuth flow against a live or mock PDS in headless tests.
    pub async fn drive_atproto_deep_link_start_async(&mut self) {
        if !self.supports_mobile_oauth_deep_link() {
            return;
        }
        let AtprotoOAuthStartPrep::Ready(job) = self.prepare_atproto_oauth_start() else {
            return;
        };
        let seq = job.seq;
        let result = run_atproto_deep_link_prepare_job(job).await;
        let _ = self.update(Message::Integrations(
            IntegrationsAction::AtprotoDeepLinkPrepared { seq, result },
        ));
    }

    /// Completes a matching pending ATProto deep-link callback in headless tests.
    pub async fn drive_atproto_deep_link_callback_async(&mut self, callback_url: String) -> bool {
        let Some(job) = self.prepare_atproto_deep_link_complete(&callback_url) else {
            return false;
        };
        let seq = job.seq;
        let result = run_atproto_deep_link_complete_job(job).await;
        let _ = self.update(Message::Integrations(
            IntegrationsAction::AtprotoOAuthFinished { seq, result },
        ));
        true
    }

    /// Deterministically installs or clears a Firefox Sync session in headless tests.
    pub fn set_firefox_sync_session_for_tests(&mut self, creds: Option<FirefoxSyncCredentials>) {
        self.citations_ui.cloud_sync.pending_fxa = None;
        self.citations_ui.cloud_sync.fxa_redirect_input.clear();
        self.citations_ui.cloud_sync.in_flight = false;
        if let Some(ref c) = creds {
            if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
                let _ = c.save(path);
            }
        } else if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
            let _ = FirefoxSyncCredentials::delete(path);
        }
        self.citations_ui.cloud_sync.creds = creds;
    }

    /// Deterministically installs or clears an ATProto session in headless tests.
    pub fn set_atproto_session_for_tests(&mut self, session: Option<AtprotoAccountSession>) {
        if self.atproto_ui.is_auth_in_flight() {
            self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
            self.atproto_ui.auth_completed_seq = self.atproto_ui.auth_seq;
        }
        self.atproto_ui.reset_signin_form();
        self.atproto_ui.session = session;
        self.atproto_ui.rebuild_icon_handles();
        if self.atproto_ui.session.is_some() {
            self.save_atproto_session();
        } else {
            self.overlay.close_publish();
            if let Some(ref path) = self.atproto_ui.account_path {
                let _ = AtprotoAccountSession::delete(path);
            }
        }
    }

    /// Runs the pending ATProto legacy sign-in request against a live or mock PDS.
    pub async fn drive_atproto_legacy_signin_async(&mut self) {
        let Some(job) = self.prepare_atproto_legacy_signin() else {
            return;
        };
        let seq = job.seq;
        let result = run_atproto_legacy_job(job).await;
        let _ = self.update(Message::Integrations(
            IntegrationsAction::AtprotoLegacyFinished { seq, result },
        ));
    }

    /// Runs an ATProto publication scan against a live or mock PDS.
    pub async fn drive_atproto_scan_publications_async(&mut self) {
        let Some(job) = self.prepare_atproto_scan_job() else {
            return;
        };
        let seq = job.seq;
        let (updated_credentials, result) = run_atproto_scan_job(job).await;
        let _ = self.update(Message::Integrations(
            IntegrationsAction::AtprotoScanFinished {
                seq,
                updated_credentials,
                result,
            },
        ));
    }

    pub(super) fn save_atproto_session(&self) {
        if let (Some(session), Some(path)) = (
            self.atproto_ui.session.as_ref(),
            self.atproto_ui.account_path.as_deref(),
        ) {
            let _ = session.save(path);
        }
    }

    pub(super) fn apply_dirty_atproto_credentials(
        &mut self,
        updated: Option<Box<AtprotoCredentials>>,
    ) {
        if let (Some(creds), Some(session)) = (updated, self.atproto_ui.session.as_mut()) {
            session.credentials = *creds;
            self.save_atproto_session();
        }
    }

    pub(super) fn update_integrations(&mut self, action: IntegrationsAction) -> Task<Message> {
        match action {
            IntegrationsAction::SetLocalFirefoxArchiveEnabled(enabled) => {
                self.set_local_firefox_archive_enabled(enabled)
            }
            IntegrationsAction::SetLocalChromeArchiveEnabled(enabled) => {
                self.set_local_chrome_archive_enabled(enabled)
            }
            IntegrationsAction::SetFirefoxSyncEnabled(enabled) => {
                self.settings.integrations.firefox_sync_enabled = enabled;
                self.persist_settings();
                Task::none()
            }
            IntegrationsAction::SetAtprotoPublishingEnabled(enabled) => {
                self.settings.integrations.publishing.atproto_publishing_enabled = enabled;
                self.persist_settings();
                if !enabled && !self.is_publish_available() {
                    self.publish_runtime.cancel_active();
                    self.overlay.close_publish();
                } else if !enabled {
                    self.reconcile_publish_dialog_checked_after_scan();
                }
                Task::none()
            }
            IntegrationsAction::OpenAtprotoSignIn => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::OAuth;
                self.atproto_ui.signin_message = None;
                self.atproto_ui.signin_is_error = false;
                self.focus_chrome_input_for_pointer(ATPROTO_HANDLE_INPUT_ID)
            }
            IntegrationsAction::CancelAtprotoSignIn => {
                self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
                self.atproto_ui.auth_completed_seq = self.atproto_ui.auth_seq;
                self.atproto_ui.reset_signin_form();
                Task::none()
            }
            IntegrationsAction::ToggleAtprotoLegacyMode => self.toggle_atproto_legacy_mode(),
            IntegrationsAction::AtprotoHandleChanged(v) => {
                self.atproto_ui.handle_input = v;
                Task::none()
            }
            IntegrationsAction::AtprotoPasswordChanged(v) => {
                self.atproto_ui.password_input = v;
                Task::none()
            }
            IntegrationsAction::AtprotoTwoFactorChanged(v) => {
                self.atproto_ui.two_factor_input = v;
                Task::none()
            }
            IntegrationsAction::StartAtprotoOAuth => self.start_atproto_oauth_task(),
            IntegrationsAction::SubmitAtprotoLegacy => self.submit_atproto_legacy_task(),
            IntegrationsAction::AtprotoDeepLinkPrepared { seq, result } => {
                self.handle_atproto_deep_link_prepared(seq, result)
            }
            IntegrationsAction::AtprotoOAuthFinished { seq, result } => {
                self.handle_atproto_oauth_finished(seq, result)
            }
            IntegrationsAction::AtprotoLegacyFinished { seq, result } => {
                self.handle_atproto_legacy_finished(seq, result)
            }
            IntegrationsAction::RefreshAtprotoPublications => self.spawn_atproto_scan_task(),
            IntegrationsAction::AtprotoScanFinished {
                seq,
                updated_credentials,
                result,
            } => self.handle_atproto_scan_finished(seq, updated_credentials, result),
            IntegrationsAction::DisconnectAtproto => self.disconnect_atproto(),
            action @ (IntegrationsAction::SetSubstackPublishingEnabled(_)
            | IntegrationsAction::OpenSubstackConnectForm
            | IntegrationsAction::OpenSubstackWizardAt(_)
            | IntegrationsAction::SetSubstackWizardStep(_)
            | IntegrationsAction::SetSubstackWizardBrowser(_)
            | IntegrationsAction::OpenSubstackExtensionFolder
            | IntegrationsAction::CopySubstackExtensionPath
            | IntegrationsAction::CancelSubstackConnectForm
            | IntegrationsAction::SubstackUrlChanged(_)
            | IntegrationsAction::SubstackNameChanged(_)
            | IntegrationsAction::AddSubstackPublication
            | IntegrationsAction::RemoveSubstackPublication(_)
            | IntegrationsAction::DisconnectSubstack
            | IntegrationsAction::StartSubstackBrowserDetect
            | IntegrationsAction::SubstackDetectFinished { .. }) => {
                self.update_substack_action(action)
            }
            action => self.update_publish_action(action),
        }
    }

    fn update_publish_action(&mut self, action: IntegrationsAction) -> Task<Message> {
        match action {
            IntegrationsAction::OpenPublishDialog => self.open_publish_dialog(),
            IntegrationsAction::PublishDocPrepared {
                doc_id,
                doc_version,
                common,
                substack_notice,
            } => {
                self.handle_publish_doc_prepared(doc_id, doc_version, common, substack_notice);
                Task::none()
            }
            IntegrationsAction::ClosePublishDialog => {
                if self.overlay.is_publish() {
                    self.dismiss_top_overlay()
                } else {
                    if self.publish_runtime.is_in_flight() {
                        self.publish_runtime.cancel_active();
                    }
                    self.focus_editor()
                }
            }
            IntegrationsAction::PublishTitleChanged(title) => {
                if let Some(d) = self.overlay.as_publish_mut() {
                    d.title = title;
                    d.edited_fields |= 1;
                }
                Task::none()
            }
            IntegrationsAction::PublishDescriptionChanged(desc) => {
                if let Some(d) = self.overlay.as_publish_mut() {
                    d.description = desc;
                    d.edited_fields |= 2;
                }
                Task::none()
            }
            IntegrationsAction::TogglePublishPublication { uri, checked } => {
                if let Some(d) = self.overlay.as_publish_mut() {
                    if checked {
                        d.checked_uris.insert(uri);
                    } else {
                        d.checked_uris.remove(&uri);
                    }
                }
                Task::none()
            }
            IntegrationsAction::SetPublicationFormatOverride { uri, format } => {
                self.set_publication_format_override(&uri, format);
                Task::none()
            }
            IntegrationsAction::SubmitPublish => self.submit_publish_task(),
            IntegrationsAction::PublishFinished {
                seq,
                doc_id,
                updated_credentials,
                results,
                substack_results,
            } => self.handle_publish_finished(PublishFinishedPayload {
                seq,
                doc_id,
                updated_credentials,
                results,
                substack_results,
            }),
            _ => Task::none(),
        }
    }

    /// Single authority deciding whether ATProto OAuth uses the native mobile deep-link flow.
    pub(super) fn supports_mobile_oauth_deep_link(&self) -> bool {
        self.test_hooks
            .mobile_oauth_deep_link_override
            .unwrap_or_else(crate::platform::supports_native_mobile_oauth_deep_link)
    }

    /// Routes an incoming OAuth callback URL from a native deep link or auth sheet to the
    /// matching pending ATProto or Firefox Sync flow, leaving state untouched when unmatched.
    pub(super) fn handle_platform_oauth_callback(&mut self, callback_url: String) -> Task<Message> {
        if let Some(job) = self.prepare_atproto_deep_link_complete(&callback_url) {
            let seq = job.seq;
            return Task::perform(
                run_on_blocking_runtime(
                    move || run_atproto_deep_link_complete_job(job),
                    || Err("ATProto OAuth callback task failed".into()),
                ),
                move |result| {
                    Message::Integrations(IntegrationsAction::AtprotoOAuthFinished { seq, result })
                },
            );
        }
        if !self.citations_ui.cloud_sync.in_flight
            && self
                .citations_ui
                .cloud_sync
                .pending_fxa
                .as_ref()
                .is_some_and(|pending| {
                    folio_integrations::oauth_callback_matches_redirect_uri(
                        &callback_url,
                        &pending.endpoints.redirect_uri,
                    )
                })
        {
            self.citations_ui.cloud_sync.fxa_redirect_input = callback_url;
            return self.complete_firefox_sync_signin();
        }
        Task::none()
    }

    /// Single authority deciding whether local desktop browser SQLite archive settings and
    /// profile watchers are available on the current platform (or test override).
    pub(super) fn supports_local_browser_archive_settings(&self) -> bool {
        self.test_hooks
            .local_browser_archive_override
            .unwrap_or_else(crate::platform::supports_local_desktop_browser_watcher)
    }

    pub(super) fn sync_local_browser_watcher(&mut self) {
        self.citations_ui.firefox_watcher = None;
        if !self.citations_ui.allow_firefox_watcher
            || !self.supports_local_browser_archive_settings()
        {
            return;
        }
        let watch_firefox = self.settings.integrations.local_firefox_archive_enabled;
        let watch_chrome = self.settings.integrations.local_chrome_archive_enabled;
        if watch_firefox || watch_chrome {
            self.citations_ui.firefox_watcher = spawn_local_browser_watcher(
                watch_firefox,
                watch_chrome,
                &self.citations_ui.store,
                self.worker_events_tx.clone(),
            );
        }
    }

    fn set_local_firefox_archive_enabled(&mut self, enabled: bool) -> Task<Message> {
        if !self.supports_local_browser_archive_settings() {
            return Task::none();
        }
        self.settings.integrations.local_firefox_archive_enabled = enabled;
        self.persist_settings();
        self.sync_local_browser_watcher();
        Task::none()
    }

    fn set_local_chrome_archive_enabled(&mut self, enabled: bool) -> Task<Message> {
        if !self.supports_local_browser_archive_settings() {
            return Task::none();
        }
        self.settings.integrations.local_chrome_archive_enabled = enabled;
        self.persist_settings();
        self.sync_local_browser_watcher();
        Task::none()
    }

    fn toggle_atproto_legacy_mode(&mut self) -> Task<Message> {
        if self.atproto_ui.is_auth_in_flight() {
            self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
            self.atproto_ui.auth_completed_seq = self.atproto_ui.auth_seq;
        }
        self.atproto_ui.pending_deep_link_oauth = None;
        self.atproto_ui.signin_message = None;
        self.atproto_ui.signin_is_error = false;
        match self.atproto_ui.signin_mode {
            AtprotoSignInMode::Collapsed | AtprotoSignInMode::OAuth => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::Legacy;
                self.focus_chrome_input_for_pointer(ATPROTO_PASSWORD_INPUT_ID)
            }
            AtprotoSignInMode::Legacy | AtprotoSignInMode::LegacyNeeds2Fa => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::OAuth;
                self.atproto_ui.password_input.clear();
                self.atproto_ui.two_factor_input.clear();
                self.focus_chrome_input_for_pointer(ATPROTO_HANDLE_INPUT_ID)
            }
        }
    }

    fn prepare_atproto_oauth_start(&mut self) -> AtprotoOAuthStartPrep {
        if self.atproto_ui.is_auth_in_flight() {
            return AtprotoOAuthStartPrep::AlreadyInFlight;
        }
        let handle = self.atproto_ui.handle_input.trim().to_owned();
        if handle.is_empty() {
            self.atproto_ui.signin_message = Some("Enter your ATProto handle or DID.".into());
            self.atproto_ui.signin_is_error = true;
            return AtprotoOAuthStartPrep::MissingHandle;
        }
        self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
        let seq = self.atproto_ui.auth_seq;
        self.atproto_ui.pending_deep_link_oauth = None;
        self.atproto_ui.signin_message = Some("Waiting for browser authorization…".into());
        self.atproto_ui.signin_is_error = false;
        let cfg = resolve_atproto_client_config(self.atproto_ui.client_config_override.as_ref());
        let http = build_no_redirect_http_client(Duration::from_secs(15), cfg.endpoint_policy);
        AtprotoOAuthStartPrep::Ready(PreparedAtprotoOAuthStart {
            seq,
            http,
            cfg,
            handle,
        })
    }

    fn start_atproto_oauth_task(&mut self) -> Task<Message> {
        let job = match self.prepare_atproto_oauth_start() {
            AtprotoOAuthStartPrep::AlreadyInFlight => return Task::none(),
            AtprotoOAuthStartPrep::MissingHandle => {
                return self.focus_chrome_input_for_pointer(ATPROTO_HANDLE_INPUT_ID);
            }
            AtprotoOAuthStartPrep::Ready(job) => job,
        };
        let seq = job.seq;
        if self.supports_mobile_oauth_deep_link() {
            return Task::perform(
                run_on_blocking_runtime(
                    move || run_atproto_deep_link_prepare_job(job),
                    || Err("ATProto OAuth task failed".into()),
                ),
                move |result| {
                    Message::Integrations(IntegrationsAction::AtprotoDeepLinkPrepared {
                        seq,
                        result,
                    })
                },
            );
        }
        Task::perform(
            run_on_blocking_runtime(
                move || run_atproto_oauth_job(job.http, job.cfg, job.handle),
                || Err("ATProto OAuth task failed".into()),
            ),
            move |result| {
                Message::Integrations(IntegrationsAction::AtprotoOAuthFinished { seq, result })
            },
        )
    }

    fn handle_atproto_deep_link_prepared(
        &mut self,
        seq: u64,
        result: Result<PendingAtprotoDeepLinkPayload, String>,
    ) -> Task<Message> {
        if seq != self.atproto_ui.auth_seq
            || !self.atproto_ui.is_auth_in_flight()
            || self.atproto_ui.session.is_some()
        {
            return Task::none();
        }
        match result {
            Ok(payload) => {
                let Some(pending) = payload.take() else {
                    return Task::none();
                };
                open_url_in_browser(&pending.authorize_url);
                self.atproto_ui.pending_deep_link_oauth = Some((seq, pending));
                self.atproto_ui.signin_message = Some(
                    "Complete sign-in in your browser. Folio will finish automatically.".into(),
                );
                self.atproto_ui.signin_is_error = false;
                Task::none()
            }
            Err(err) => {
                self.atproto_ui.auth_completed_seq = seq;
                self.atproto_ui.pending_deep_link_oauth = None;
                self.atproto_ui.signin_message = Some(err.clone());
                self.atproto_ui.signin_is_error = true;
                self.status_toast = format!("ATProto sign-in failed: {err}");
                Task::none()
            }
        }
    }

    fn prepare_atproto_deep_link_complete(
        &mut self,
        callback_url: &str,
    ) -> Option<PreparedAtprotoDeepLinkComplete> {
        let matches = self
            .atproto_ui
            .pending_deep_link_oauth
            .as_ref()
            .is_some_and(|(_, pending)| {
                folio_integrations::oauth_callback_matches_redirect_uri(
                    callback_url,
                    &pending.redirect_uri,
                )
            });
        if !matches {
            return None;
        }
        let (seq, pending) = self.atproto_ui.pending_deep_link_oauth.take()?;
        if seq != self.atproto_ui.auth_seq {
            return None;
        }
        self.atproto_ui.signin_message = Some("Completing ATProto sign-in…".into());
        self.atproto_ui.signin_is_error = false;
        let cfg = resolve_atproto_client_config(self.atproto_ui.client_config_override.as_ref());
        let http = build_no_redirect_http_client(Duration::from_secs(15), cfg.endpoint_policy);
        Some(PreparedAtprotoDeepLinkComplete {
            seq,
            http,
            pending,
            callback_url: callback_url.to_owned(),
        })
    }

    fn prepare_atproto_legacy_signin(&mut self) -> Option<PreparedLegacySignIn> {
        if self.atproto_ui.is_auth_in_flight() {
            return None;
        }
        let handle = self.atproto_ui.handle_input.trim().to_owned();
        let password = self.atproto_ui.password_input.clone();
        if handle.is_empty() || password.is_empty() {
            self.atproto_ui.signin_message =
                Some("Enter your handle and app password or account password.".into());
            self.atproto_ui.signin_is_error = true;
            return None;
        }
        let two_factor = (self.atproto_ui.signin_mode == AtprotoSignInMode::LegacyNeeds2Fa)
            .then(|| self.atproto_ui.two_factor_input.trim().to_owned())
            .filter(|s| !s.is_empty());
        self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
        let seq = self.atproto_ui.auth_seq;
        self.atproto_ui.signin_message = Some("Signing in…".into());
        self.atproto_ui.signin_is_error = false;
        let cfg = resolve_atproto_client_config(self.atproto_ui.client_config_override.as_ref());
        Some(PreparedLegacySignIn {
            seq,
            http: build_no_redirect_http_client(Duration::from_secs(15), cfg.endpoint_policy),
            cfg,
            handle,
            password,
            two_factor,
        })
    }

    fn submit_atproto_legacy_task(&mut self) -> Task<Message> {
        let Some(job) = self.prepare_atproto_legacy_signin() else {
            return Task::none();
        };
        let seq = job.seq;
        Task::perform(
            run_on_blocking_runtime(
                move || run_atproto_legacy_job(job),
                || Err("ATProto sign-in task failed".into()),
            ),
            move |result| {
                Message::Integrations(IntegrationsAction::AtprotoLegacyFinished { seq, result })
            },
        )
    }

    fn handle_atproto_oauth_finished(
        &mut self,
        seq: u64,
        result: Result<Box<AtprotoAccountSession>, String>,
    ) -> Task<Message> {
        if seq != self.atproto_ui.auth_seq {
            return Task::none();
        }
        self.atproto_ui.auth_completed_seq = seq;
        self.atproto_ui.pending_deep_link_oauth = None;
        match result {
            Ok(session) => self.install_authenticated_atproto_session(*session),
            Err(err) => {
                self.atproto_ui.signin_message = Some(err.clone());
                self.atproto_ui.signin_is_error = true;
                self.status_toast = format!("ATProto sign-in failed: {err}");
                Task::none()
            }
        }
    }

    fn handle_atproto_legacy_finished(
        &mut self,
        seq: u64,
        result: Result<AtprotoAuthOutcome, String>,
    ) -> Task<Message> {
        if seq != self.atproto_ui.auth_seq {
            return Task::none();
        }
        self.atproto_ui.auth_completed_seq = seq;
        match result {
            Ok(AtprotoAuthOutcome::Authenticated(session)) => {
                self.install_authenticated_atproto_session(*session)
            }
            Ok(AtprotoAuthOutcome::NeedsEmail2Fa { message, .. }) => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::LegacyNeeds2Fa;
                self.atproto_ui.signin_message = Some(message);
                self.atproto_ui.signin_is_error = false;
                self.focus_chrome_input_for_pointer(ATPROTO_2FA_INPUT_ID)
            }
            Err(err) => {
                self.atproto_ui.signin_message = Some(err.clone());
                self.atproto_ui.signin_is_error = true;
                self.status_toast = format!("ATProto sign-in failed: {err}");
                Task::none()
            }
        }
    }

    fn install_authenticated_atproto_session(
        &mut self,
        session: AtprotoAccountSession,
    ) -> Task<Message> {
        let handle = session.handle.clone();
        self.atproto_ui.session = Some(session);
        self.atproto_ui.rebuild_icon_handles();
        self.atproto_ui.reset_signin_form();
        self.atproto_ui.handle_input.clear();
        self.save_atproto_session();
        self.status_toast = format!("Connected @{handle}; scanning publications…");
        self.spawn_atproto_scan_task()
    }

    fn prepare_atproto_scan_job(&mut self) -> Option<PreparedScanJob> {
        let session = self.atproto_ui.session.clone()?;
        let endpoint_policy =
            resolve_atproto_client_config(self.atproto_ui.client_config_override.as_ref())
                .endpoint_policy;
        self.atproto_ui.scan_seq = self.atproto_ui.scan_seq.saturating_add(1);
        Some(PreparedScanJob {
            seq: self.atproto_ui.scan_seq,
            http: build_no_redirect_http_client(Duration::from_secs(15), endpoint_policy),
            endpoint_policy,
            session,
        })
    }

    fn spawn_atproto_scan_task(&mut self) -> Task<Message> {
        let Some(job) = self.prepare_atproto_scan_job() else {
            return Task::none();
        };
        let seq = job.seq;
        Task::perform(
            run_on_blocking_runtime(
                move || run_atproto_scan_job(job),
                || (None, Err("ATProto scan task failed".into())),
            ),
            move |(updated_credentials, result)| {
                Message::Integrations(IntegrationsAction::AtprotoScanFinished {
                    seq,
                    updated_credentials,
                    result,
                })
            },
        )
    }

    fn handle_atproto_scan_finished(
        &mut self,
        seq: u64,
        updated_credentials: Option<Box<AtprotoCredentials>>,
        result: Result<Vec<ScannedPublication>, String>,
    ) -> Task<Message> {
        // Persist rotated credentials immediately even on scan failure or superseded sequence.
        self.apply_dirty_atproto_credentials(updated_credentials);
        if seq != self.atproto_ui.scan_seq {
            return Task::none();
        }
        self.atproto_ui.scan_completed_seq = seq;
        match result {
            Ok(scanned) => {
                if let Some(ref mut session) = self.atproto_ui.session {
                    let merged = merge_scanned_publications(&session.publications, scanned);
                    let count = merged.len();
                    session.publications = merged;
                    self.atproto_ui.rebuild_icon_handles();
                    self.save_atproto_session();
                    self.reconcile_publish_dialog_checked_after_scan();
                    self.status_toast = format!(
                        "Found {count} ATProto {}",
                        if count == 1 {
                            "publication"
                        } else {
                            "publications"
                        }
                    );
                }
            }
            Err(err) => {
                if let Some(d) = self.overlay.as_publish_mut() {
                    d.status_message = Some(format!("Refresh failed: {err}"));
                    d.is_error = true;
                }
                self.status_toast = format!("ATProto publication scan failed: {err}");
            }
        }
        Task::none()
    }

    fn disconnect_atproto(&mut self) -> Task<Message> {
        self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
        self.atproto_ui.auth_completed_seq = self.atproto_ui.auth_seq;
        self.atproto_ui.scan_seq = self.atproto_ui.scan_seq.saturating_add(1);
        self.atproto_ui.scan_completed_seq = self.atproto_ui.scan_seq;
        self.publish_runtime.cancel_active();
        self.atproto_ui.session = None;
        self.atproto_ui.icon_handles.clear();
        self.atproto_ui.reset_signin_form();
        self.overlay.close_publish();
        if let Some(ref path) = self.atproto_ui.account_path {
            let _ = AtprotoAccountSession::delete(path);
        }
        self.status_toast = "Disconnected ATProto account".into();
        Task::none()
    }
}
