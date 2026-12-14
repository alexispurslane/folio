//! External account integrations (`Settings > Integrations`), ATProto authentication/scanning,
//! and `standard.site` publishing state, persistence, and actions.

use super::citations_ops::spawn_local_browser_watcher;
use super::substack_ops::{
    PreparedSubstackSubJob, resolve_substack_config_path, run_substack_publish_subjob,
};
use super::widgets::open_url_in_browser;
use super::{ActiveOverlay, FolioApp, Message};
use crate::workspace::DocId;
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoAuthOutcome, AtprotoClient, AtprotoClientConfig,
    AtprotoCredentials, PublishRequest, PublicationFormat, PublicationPublishResult,
    ScannedPublication, complete_atproto_oauth, create_legacy_session, extract_common_publish_doc,
    publish_to_publications, scan_publications, slugify_ascii, start_atproto_oauth,
};
use folio_integrations::firefox_sync::FirefoxSyncCredentials;
use folio_integrations::publish::CommonPublishDoc;
use folio_integrations::substack::{
    DiscoveredSubstackPublication, SubstackPublishOutcome, SubstackPublication,
    analyze_substack_conversions, substack_target_id,
};
use iced::Task;
use iced::widget::image;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Stable semantic widget IDs for `Settings > Integrations`, titlebar `Publish`, and `Publish` modal.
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
pub const TITLEBAR_PUBLISH_ID: &str = "titlebar-publish";
pub const PUBLISH_DIALOG_ID: &str = "publish-dialog";
pub const PUBLISH_REFRESH_PUBLICATIONS_ID: &str = "publish-refresh-publications";
pub const PUBLISH_CLOSE_ID: &str = "publish-close";
pub const PUBLISH_TITLE_INPUT_ID: &str = "publish-title-input";
pub const PUBLISH_DESCRIPTION_INPUT_ID: &str = "publish-description-input";
pub const PUBLISH_CANCEL_ID: &str = "publish-cancel";
pub const PUBLISH_SUBMIT_ID: &str = "publish-submit";

const OAUTH_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

/// Display wrapper for `PublicationFormat` inside the Publish modal fallback dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicationFormatChoice(pub PublicationFormat);

impl fmt::Display for PublicationFormatChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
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

/// Ephemeral modal state while `ActiveOverlay::Publish` is open.
#[derive(Debug, Clone)]
pub(crate) struct PublishDialogState {
    pub(crate) doc_id: DocId,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) checked_uris: HashSet<String>,
    pub(crate) pre_existing_uris: HashSet<String>,
    pub(crate) in_flight: bool,
    pub(crate) status_message: Option<String>,
    pub(crate) is_error: bool,
    pub(crate) results: Vec<PublicationPublishResult>,
    pub(crate) substack_notice: Option<String>,
    pub(crate) substack_results: Vec<SubstackPublishOutcome>,
}

/// Read-only snapshot of the open `Publish` dialog for headless tests and model checking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublishDialogSnapshot {
    pub doc_id: DocId,
    pub title: String,
    pub description: String,
    pub checked_uris: BTreeSet<String>,
    pub in_flight: bool,
    pub status_message: Option<String>,
    pub is_error: bool,
    pub results: Vec<PublicationPublishResult>,
    pub substack_notice: Option<String>,
    pub substack_results: Vec<SubstackPublishOutcome>,
}

/// Single owner of unified publish job sequence numbers, cooperative bridge cancellation, and
/// pre-existing target snapshots across ATProto and Substack.
#[derive(Default)]
pub struct PublishRuntimeState {
    pub(super) seq: u64,
    pub(super) completed_seq: u64,
    pub(super) in_flight_doc_id: Option<DocId>,
    pub(super) pre_existing_uris: HashSet<String>,
    pub(super) cancel: Option<Arc<AtomicBool>>,
}

impl PublishRuntimeState {
    pub(super) fn is_in_flight(&self) -> bool {
        self.seq > self.completed_seq
    }

    pub(super) fn cancel_active(&mut self) {
        if let Some(flag) = self.cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.seq = self.seq.saturating_add(1);
        self.completed_seq = self.seq;
        self.in_flight_doc_id = None;
        self.pre_existing_uris.clear();
    }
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

/// Computes initial checked target IDs across any unified set of live publications:
/// if `defaults` intersects `live_ids`, checks that exact intersection; otherwise checks all.
#[must_use]
pub fn resolve_initial_checked_targets(
    live_ids: impl IntoIterator<Item = String>,
    defaults: &[String],
) -> HashSet<String> {
    let live: HashSet<String> = live_ids.into_iter().collect();
    let intersection: HashSet<String> = defaults
        .iter()
        .filter(|id| live.contains(*id))
        .cloned()
        .collect();
    if intersection.is_empty() {
        live
    } else {
        intersection
    }
}

/// Computes initial checked publication AT-URIs when opening the `Publish` modal:
/// if `defaults` intersects `publications`, checks that exact intersection; otherwise checks all.
#[must_use]
pub fn resolve_initial_checked_publications(
    publications: &[ScannedPublication],
    defaults: &[String],
) -> HashSet<String> {
    resolve_initial_checked_targets(publications.iter().map(|p| p.at_uri.clone()), defaults)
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
    session: AtprotoAccountSession,
}

pub(super) struct PreparedAtprotoSubJob {
    pub(super) http: reqwest::Client,
    pub(super) session: AtprotoAccountSession,
    pub(super) request: PublishRequest,
}

pub(super) struct PreparedPublishJob {
    pub(super) seq: u64,
    pub(super) doc_id: DocId,
    pub(super) common: CommonPublishDoc,
    pub(super) now_iso8601: String,
    pub(super) atproto: Option<PreparedAtprotoSubJob>,
    pub(super) substack: Option<PreparedSubstackSubJob>,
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
    let mut client = AtprotoClient::new(&job.http, &mut job.session);
    let outcome = Box::pin(scan_publications(&mut client))
        .await
        .map_err(|e| e.to_string());
    let dirty = client.take_credentials_dirty();
    let updated_credentials = dirty.then(|| Box::new(job.session.credentials));
    (updated_credentials, outcome)
}

pub(super) async fn run_unified_publish_job<F>(
    job: PreparedPublishJob,
    open_handoff: F,
) -> (
    Option<Box<AtprotoCredentials>>,
    Vec<PublicationPublishResult>,
    Vec<SubstackPublishOutcome>,
)
where
    F: FnMut(String) + Send + 'static,
{
    let substack_task = job.substack.map(|sub_job| {
        let doc = job.common.clone();
        let now = job.now_iso8601.clone();
        tokio::task::spawn_blocking(move || {
            run_substack_publish_subjob(&sub_job, &doc, &now, open_handoff)
        })
    });

    let (updated_credentials, atproto_results) = if let Some(mut at_job) = job.atproto {
        let mut client = AtprotoClient::new(&at_job.http, &mut at_job.session);
        let results = Box::pin(publish_to_publications(&mut client, &at_job.request)).await;
        let dirty = client.take_credentials_dirty();
        let updated = dirty.then(|| Box::new(at_job.session.credentials));
        (updated, results)
    } else {
        (None, Vec::new())
    };

    let substack_results = match substack_task {
        Some(handle) => handle.await.unwrap_or_default(),
        None => Vec::new(),
    };
    (updated_credentials, atproto_results, substack_results)
}

/// Executes an ATProto async future on a dedicated `spawn_blocking` current-thread runtime so
/// `iced::Task::perform` receives a `Send + 'static` future even when upstream OAuth helpers
/// hold `!Send` locals across awaits.
async fn run_on_blocking_runtime<F, Fut, E, T>(build_future: F, on_err: E) -> T
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = T>,
    E: Fn() -> T + Send + Sync + 'static,
    T: Send + 'static,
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
    /// Single-owner predicate controlling titlebar `Publish`, Command Palette `Publish`, and modal.
    #[must_use]
    pub fn is_atproto_publish_available(&self) -> bool {
        self.atproto_ui.session.is_some()
            && self.settings.integrations.publishing.atproto_publishing_enabled
    }

    /// Verifies integration/publish state invariants on demand.
    pub(super) fn check_integrations_invariants(&self) {
        assert!(
            !self.overlay.is_publish() || self.is_publish_available(),
            "ActiveOverlay::Publish must never be open when publishing is unavailable"
        );
    }

    /// Returns `true` when `ActiveOverlay::Publish` is open.
    #[must_use]
    pub fn is_publish_dialog_open(&self) -> bool {
        self.overlay.is_publish()
    }

    /// Returns a read-only snapshot of the open `Publish` dialog, if any.
    #[must_use]
    pub fn publish_dialog_snapshot(&self) -> Option<PublishDialogSnapshot> {
        self.overlay.as_publish().map(|d| PublishDialogSnapshot {
            doc_id: d.doc_id,
            title: d.title.clone(),
            description: d.description.clone(),
            checked_uris: d.checked_uris.iter().cloned().collect(),
            in_flight: d.in_flight,
            status_message: d.status_message.clone(),
            is_error: d.is_error,
            results: d.results.clone(),
            substack_notice: d.substack_notice.clone(),
            substack_results: d.substack_results.clone(),
        })
    }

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

    /// Deterministically completes an in-flight publish in headless tests through the real handler.
    pub fn complete_publish_for_tests(&mut self, results: Vec<PublicationPublishResult>) {
        self.complete_unified_publish_for_tests(results, Vec::new());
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

    /// Submits the open `Publish` modal against a live or mock PDS.
    pub async fn drive_publish_submit_async(&mut self) {
        self.drive_publish_submit_with_browser_hook_async(|url| {
            open_url_in_browser(&url);
        })
        .await;
    }

    pub(super) fn save_atproto_session(&self) {
        if let (Some(session), Some(path)) = (
            self.atproto_ui.session.as_ref(),
            self.atproto_ui.account_path.as_deref(),
        ) {
            let _ = session.save(path);
        }
    }

    fn apply_dirty_atproto_credentials(&mut self, updated: Option<Box<AtprotoCredentials>>) {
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
                if !enabled {
                    if self.publish_runtime.is_in_flight() {
                        self.publish_runtime.cancel_active();
                    }
                    self.overlay.close_publish();
                }
                Task::none()
            }
            IntegrationsAction::OpenAtprotoSignIn => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::OAuth;
                self.atproto_ui.signin_message = None;
                self.atproto_ui.signin_is_error = false;
                self.focus_chrome_input(ATPROTO_HANDLE_INPUT_ID)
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
            IntegrationsAction::OpenPublishDialog => self.open_publish_dialog(),
            IntegrationsAction::ClosePublishDialog => {
                if self.publish_runtime.is_in_flight() {
                    self.publish_runtime.cancel_active();
                }
                self.overlay.close_publish();
                self.focus_editor()
            }
            IntegrationsAction::PublishTitleChanged(title) => {
                if let Some(d) = self.overlay.as_publish_mut() {
                    d.title = title;
                }
                Task::none()
            }
            IntegrationsAction::PublishDescriptionChanged(desc) => {
                if let Some(d) = self.overlay.as_publish_mut() {
                    d.description = desc;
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
        }
    }

    fn sync_local_browser_watcher(&mut self) {
        self.citations_ui.firefox_watcher = None;
        if !self.citations_ui.allow_firefox_watcher {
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
        self.settings.integrations.local_firefox_archive_enabled = enabled;
        self.persist_settings();
        self.sync_local_browser_watcher();
        Task::none()
    }

    fn set_local_chrome_archive_enabled(&mut self, enabled: bool) -> Task<Message> {
        self.settings.integrations.local_chrome_archive_enabled = enabled;
        self.persist_settings();
        self.sync_local_browser_watcher();
        Task::none()
    }

    fn toggle_atproto_legacy_mode(&mut self) -> Task<Message> {
        self.atproto_ui.signin_message = None;
        self.atproto_ui.signin_is_error = false;
        match self.atproto_ui.signin_mode {
            AtprotoSignInMode::Collapsed | AtprotoSignInMode::OAuth => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::Legacy;
                self.focus_chrome_input(ATPROTO_PASSWORD_INPUT_ID)
            }
            AtprotoSignInMode::Legacy | AtprotoSignInMode::LegacyNeeds2Fa => {
                self.atproto_ui.signin_mode = AtprotoSignInMode::OAuth;
                self.atproto_ui.password_input.clear();
                self.atproto_ui.two_factor_input.clear();
                self.focus_chrome_input(ATPROTO_HANDLE_INPUT_ID)
            }
        }
    }

    fn start_atproto_oauth_task(&mut self) -> Task<Message> {
        if self.atproto_ui.is_auth_in_flight() {
            return Task::none();
        }
        let handle = self.atproto_ui.handle_input.trim().to_owned();
        if handle.is_empty() {
            self.atproto_ui.signin_message = Some("Enter your ATProto handle or DID.".into());
            self.atproto_ui.signin_is_error = true;
            return self.focus_chrome_input(ATPROTO_HANDLE_INPUT_ID);
        }
        self.atproto_ui.auth_seq = self.atproto_ui.auth_seq.saturating_add(1);
        let seq = self.atproto_ui.auth_seq;
        self.atproto_ui.signin_message = Some("Waiting for browser authorization…".into());
        self.atproto_ui.signin_is_error = false;
        let http = self.citations_ui.http_client.clone();
        let cfg = resolve_atproto_client_config(self.atproto_ui.client_config_override.as_ref());
        Task::perform(
            run_on_blocking_runtime(
                move || run_atproto_oauth_job(http, cfg, handle),
                || Err("ATProto OAuth task failed".into()),
            ),
            move |result| Message::Integrations(IntegrationsAction::AtprotoOAuthFinished { seq, result }),
        )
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
        Some(PreparedLegacySignIn {
            seq,
            http: self.citations_ui.http_client.clone(),
            cfg: resolve_atproto_client_config(self.atproto_ui.client_config_override.as_ref()),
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
                self.focus_chrome_input(ATPROTO_2FA_INPUT_ID)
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
        self.atproto_ui.scan_seq = self.atproto_ui.scan_seq.saturating_add(1);
        Some(PreparedScanJob {
            seq: self.atproto_ui.scan_seq,
            http: self.citations_ui.http_client.clone(),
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

    fn active_publish_target_ids(&self) -> Vec<String> {
        let mut live = Vec::new();
        if self.is_atproto_publish_available()
            && let Some(session) = self.atproto_ui.session.as_ref()
        {
            live.extend(session.publications.iter().map(|p| p.at_uri.clone()));
        }
        if self.is_substack_publish_available() {
            live.extend(
                self.substack_ui
                    .config
                    .publications
                    .iter()
                    .map(|p| p.id.clone()),
            );
        }
        live
    }

    pub(super) fn reconcile_publish_dialog_checked_after_scan(&mut self) {
        let live_vec = self.active_publish_target_ids();
        let live: HashSet<String> = live_vec.iter().cloned().collect();
        let fallback = resolve_initial_checked_targets(
            live_vec,
            &self.settings.integrations.default_publish_publications,
        );
        if let Some(d) = self.overlay.as_publish_mut() {
            d.checked_uris.retain(|u| live.contains(u));
            if d.checked_uris.is_empty() {
                d.checked_uris = fallback;
            }
        }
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

    fn open_publish_dialog(&mut self) -> Task<Message> {
        if !self.is_publish_available() {
            return Task::none();
        }
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return Task::none();
        };
        let snapshot = open.doc.read(|doc| doc.snapshot());
        let doc_dir = open.path.as_deref().and_then(Path::parent);
        let common = extract_common_publish_doc(&snapshot, doc_dir, &open.title);
        let substack_notice = analyze_substack_conversions(&common).summary_label();
        let checked_uris = resolve_initial_checked_targets(
            self.active_publish_target_ids(),
            &self.settings.integrations.default_publish_publications,
        );
        let same_in_flight =
            self.publish_runtime.is_in_flight() && self.publish_runtime.in_flight_doc_id == Some(doc_id);
        let pre_existing_uris = if same_in_flight {
            self.publish_runtime.pre_existing_uris.clone()
        } else {
            HashSet::new()
        };
        self.open_overlay(ActiveOverlay::Publish(Box::new(PublishDialogState {
            doc_id,
            title: common.title,
            description: common.description.unwrap_or_default(),
            checked_uris,
            pre_existing_uris,
            in_flight: same_in_flight,
            status_message: same_in_flight.then(|| "Publishing…".into()),
            is_error: false,
            results: Vec::new(),
            substack_notice,
            substack_results: Vec::new(),
        })));
        Task::none()
    }

    fn set_publication_format_override(&mut self, uri: &str, format: PublicationFormat) {
        if let Some(ref mut session) = self.atproto_ui.session
            && let Some(pub_rec) = session.publications.iter_mut().find(|p| p.at_uri == uri)
        {
            pub_rec.format_override = Some(format);
            self.save_atproto_session();
        }
    }

    pub(super) fn prepare_publish_job(&mut self) -> Option<PreparedPublishJob> {
        let (doc_id, title_edit, desc_edit, checked_uris) = {
            let d = self.overlay.as_publish()?;
            if d.in_flight || d.checked_uris.is_empty() {
                return None;
            }
            (
                d.doc_id,
                d.title.clone(),
                d.description.clone(),
                d.checked_uris.clone(),
            )
        };

        let selected_atproto: Vec<ScannedPublication> = if self.is_atproto_publish_available() {
            self.atproto_ui
                .session
                .as_ref()
                .map(|s| {
                    s.publications
                        .iter()
                        .filter(|p| checked_uris.contains(&p.at_uri))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let selected_substack: Vec<SubstackPublication> = if self.is_substack_publish_available() {
            self.substack_ui
                .config
                .publications
                .iter()
                .filter(|p| checked_uris.contains(&p.id))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        if selected_atproto.is_empty() && selected_substack.is_empty() {
            return None;
        }

        let mut ordered_ids: Vec<String> =
            selected_atproto.iter().map(|p| p.at_uri.clone()).collect();
        ordered_ids.extend(selected_substack.iter().map(|p| p.id.clone()));
        self.settings.integrations.default_publish_publications = ordered_ids;
        self.settings.integrations = self.settings.integrations.clone().sanitized();
        self.persist_settings();

        let open = self.documents.get(&doc_id)?;
        let snapshot = open.doc.read(|doc| doc.snapshot());
        let doc_dir = open.path.as_deref().and_then(Path::parent);
        let mut common = extract_common_publish_doc(&snapshot, doc_dir, &open.title);
        let trimmed_title = title_edit.trim();
        if !trimmed_title.is_empty() && trimmed_title != common.title {
            common.title = trimmed_title.to_owned();
            common.slug = slugify_ascii(trimmed_title);
        }
        let trimmed_desc = desc_edit.trim();
        common.description = (!trimmed_desc.is_empty()).then(|| trimmed_desc.to_owned());
        let existing_links = open.sidecar.published_posts.clone();
        let existing_drafts = open.sidecar.substack_drafts.clone();

        let mut pre_existing: HashSet<String> = existing_links.keys().cloned().collect();
        pre_existing.extend(existing_drafts.keys().map(|u| substack_target_id(u)));

        if let Some(prev) = self.publish_runtime.cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.publish_runtime.seq = self.publish_runtime.seq.saturating_add(1);
        let seq = self.publish_runtime.seq;
        self.publish_runtime.in_flight_doc_id = Some(doc_id);
        self.publish_runtime.pre_existing_uris = pre_existing.clone();
        self.publish_runtime.cancel = Some(Arc::clone(&cancel));
        if let Some(d) = self.overlay.as_publish_mut() {
            d.pre_existing_uris = pre_existing;
            d.in_flight = true;
            d.results.clear();
            d.substack_results.clear();
            d.status_message = Some("Publishing…".into());
            d.is_error = false;
        }
        let now_iso8601 = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let atproto = if !selected_atproto.is_empty()
            && let Some(session) = self.atproto_ui.session.clone()
        {
            Some(PreparedAtprotoSubJob {
                http: self.citations_ui.http_client.clone(),
                session,
                request: PublishRequest {
                    doc: common.clone(),
                    publications: selected_atproto,
                    existing_links,
                    now_iso8601: now_iso8601.clone(),
                },
            })
        } else {
            None
        };
        let substack = (!selected_substack.is_empty()).then(|| PreparedSubstackSubJob {
            publications: selected_substack,
            existing_drafts,
            fonts: self
                .services
                .layout
                .lock()
                .expect("layout lock")
                .fonts()
                .clone(),
            cancel,
        });
        Some(PreparedPublishJob {
            seq,
            doc_id,
            common,
            now_iso8601,
            atproto,
            substack,
        })
    }

    fn submit_publish_task(&mut self) -> Task<Message> {
        let Some(job) = self.prepare_publish_job() else {
            return Task::none();
        };
        let seq = job.seq;
        let doc_id = job.doc_id;
        Task::perform(
            run_on_blocking_runtime(
                move || {
                    run_unified_publish_job(job, |url| {
                        open_url_in_browser(&url);
                    })
                },
                || (None, Vec::new(), Vec::new()),
            ),
            move |(updated_credentials, results, substack_results)| {
                Message::Integrations(IntegrationsAction::PublishFinished {
                    seq,
                    doc_id,
                    updated_credentials,
                    results,
                    substack_results,
                })
            },
        )
    }

    pub(super) fn handle_publish_finished(
        &mut self,
        payload: PublishFinishedPayload,
    ) -> Task<Message> {
        let PublishFinishedPayload {
            seq,
            doc_id,
            updated_credentials,
            results,
            substack_results,
        } = payload;
        // Persist rotated credentials immediately even on partial or total publish failure.
        self.apply_dirty_atproto_credentials(updated_credentials);
        if seq != self.publish_runtime.seq {
            return Task::none();
        }
        self.publish_runtime.completed_seq = seq;
        self.publish_runtime.in_flight_doc_id = None;
        self.publish_runtime.cancel = None;
        let saved_pre_existing = std::mem::take(&mut self.publish_runtime.pre_existing_uris);

        let mut atproto_ok = 0usize;
        let mut substack_ok = 0usize;
        let mut err_count = 0usize;
        for item in &results {
            match &item.outcome {
                Ok(link) => {
                    atproto_ok += 1;
                    self.record_published_post(doc_id, link.clone());
                }
                Err(_) => err_count += 1,
            }
        }
        for item in &substack_results {
            match &item.outcome {
                Ok(link) => {
                    substack_ok += 1;
                    self.record_substack_draft(doc_id, link.clone());
                }
                Err(_) => err_count += 1,
            }
        }

        let summary = format_unified_publish_summary(atproto_ok, substack_ok, err_count);

        if let Some(d) = self.overlay.as_publish_mut()
            && d.doc_id == doc_id
        {
            if d.pre_existing_uris.is_empty() && !saved_pre_existing.is_empty() {
                d.pre_existing_uris = saved_pre_existing;
            }
            d.in_flight = false;
            d.status_message = Some(summary.clone());
            d.is_error = err_count > 0;
            d.results = results;
            d.substack_results = substack_results;
        }
        self.status_toast = summary;
        Task::none()
    }
}

pub(super) struct PublishFinishedPayload {
    pub(super) seq: u64,
    pub(super) doc_id: DocId,
    pub(super) updated_credentials: Option<Box<AtprotoCredentials>>,
    pub(super) results: Vec<PublicationPublishResult>,
    pub(super) substack_results: Vec<SubstackPublishOutcome>,
}

fn format_unified_publish_summary(
    atproto_ok: usize,
    substack_ok: usize,
    err_count: usize,
) -> String {
    let ok_total = atproto_ok + substack_ok;
    if err_count > 0 && ok_total == 0 {
        return format!("Publish failed for {err_count} publication(s)");
    }
    if err_count > 0 {
        return format!("Completed {ok_total}, failed {err_count}");
    }
    match (atproto_ok, substack_ok) {
        (0, s) if s > 0 => format!(
            "Substack {} ready ({s})",
            if s == 1 { "draft" } else { "drafts" }
        ),
        (a, 0) => format!(
            "Published to {a} {}",
            if a == 1 {
                "publication"
            } else {
                "publications"
            }
        ),
        (a, s) => format!(
            "Published to {a} · {s} Substack {} ready",
            if s == 1 { "draft" } else { "drafts" }
        ),
    }
}
