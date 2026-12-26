//! Substack publication configuration, browser-extension discovery, CPU block PNG rasterization,
//! and one-shot loopback bridge publishing for `FolioApp`.

use super::integrations_ops::{IntegrationsAction, is_isolated_settings_path};
use super::publish_ops::{PublishFinishedPayload, run_unified_publish_job};
use super::widgets::{open_path_in_file_manager, open_url_in_browser};
use super::{ActiveOverlay, FolioApp, Message};
use folio_core::{DisplayProjection, RunStyle, StyledRun, SubstackDraftLink};
use folio_integrations::atproto::PublicationPublishResult;
use folio_integrations::publish::{CommonBlock, CommonPublishDoc, FacetKind, FacetedText};
use folio_integrations::substack::{
    DiscoveredSubstackPublication, InlineMathFallback, MaterializedSubstackExtension,
    RasterizedBlockImage, SUBSTACK_EXTENSION_DIR_NAME, SubstackAccountConfig,
    SubstackBridgeServer, SubstackBuildArgs, SubstackPublishOutcome, SubstackPublication,
    build_substack_draft_payload, convert_inline_math_for_substack, materialize_substack_extension,
    substack_blocks_requiring_rasterization,
};
use folio_typo::FontLibrary;
use folio_typo::block_raster::{
    BlockRasterOptions, rasterize_math_png, rasterize_styled_table_png,
};
use iced::Task;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Stable semantic widget IDs for the Substack row in `Settings > Integrations`, the 3-step
/// Substack onboarding modal wizard, and the pre-publish fallback notice inside `Publish`.
pub const SETTINGS_SUBSTACK_CONNECT_ID: &str = "settings-substack-connect";
pub const SETTINGS_SUBSTACK_CHECKBOX_ID: &str = "settings-substack-checkbox";
pub const SETTINGS_SUBSTACK_ADD_ID: &str = "settings-substack-add";
pub const SETTINGS_SUBSTACK_EXTENSION_ID: &str = "settings-substack-extension";
pub const SETTINGS_SUBSTACK_DISCONNECT_ID: &str = "settings-substack-disconnect";
pub const SUBSTACK_WIZARD_DIALOG_ID: &str = "substack-wizard-dialog";
pub const SUBSTACK_WIZARD_CLOSE_ID: &str = "substack-wizard-close";
pub const SUBSTACK_WIZARD_STEP_OVERVIEW_ID: &str = "substack-wizard-step-overview";
pub const SUBSTACK_WIZARD_STEP_INSTALL_ID: &str = "substack-wizard-step-install";
pub const SUBSTACK_WIZARD_STEP_CONNECT_ID: &str = "substack-wizard-step-connect";
pub const SUBSTACK_WIZARD_NEXT_ID: &str = "substack-wizard-next";
pub const SUBSTACK_WIZARD_BACK_ID: &str = "substack-wizard-back";
pub const SUBSTACK_WIZARD_SKIP_ID: &str = "substack-wizard-skip";
pub const SUBSTACK_WIZARD_BROWSER_GECKO_ID: &str = "substack-wizard-browser-gecko";
pub const SUBSTACK_WIZARD_BROWSER_CHROME_ID: &str = "substack-wizard-browser-chrome";
pub const SUBSTACK_WIZARD_OPEN_FOLDER_ID: &str = "substack-wizard-open-folder";
pub const SUBSTACK_WIZARD_COPY_PATH_ID: &str = "substack-wizard-copy-path";
pub const SUBSTACK_URL_INPUT_ID: &str = "substack-url-input";
pub const SUBSTACK_NAME_INPUT_ID: &str = "substack-name-input";
pub const SUBSTACK_ADD_SUBMIT_ID: &str = "substack-add-submit";
pub const SUBSTACK_DETECT_BROWSER_ID: &str = "substack-detect-browser";
pub const SUBSTACK_CONNECT_CANCEL_ID: &str = "substack-connect-cancel";
pub const PUBLISH_SUBSTACK_NOTICE_ID: &str = "publish-substack-notice";

/// Active step inside the guided 3-step Substack onboarding modal wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubstackWizardStep {
    #[default]
    Overview,
    Install,
    Connect,
}

/// Target browser family selected on Step 2 (`Install extension`) of the Substack wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubstackBrowserKind {
    #[default]
    Gecko,
    Chromium,
}

const SUBSTACK_BRIDGE_TIMEOUT: Duration = Duration::from_secs(120);
const SUBSTACK_DETECT_TIMEOUT: Duration = Duration::from_secs(90);

/// Ephemeral state owned by `ActiveOverlay::SubstackWizard` while the guided modal is open.
#[derive(Debug, Clone)]
pub(crate) struct SubstackWizardState {
    pub(crate) step: SubstackWizardStep,
    pub(crate) browser: SubstackBrowserKind,
    pub(crate) return_to_settings: bool,
    pub(crate) extension: Option<MaterializedSubstackExtension>,
    pub(crate) extension_error: Option<String>,
    pub(crate) action_feedback: Option<String>,
}

/// Owned Substack publication config and ephemeral setup/detection state on `FolioApp`.
#[derive(Default)]
pub struct SubstackUiState {
    pub(super) config_path: Option<PathBuf>,
    pub(super) config: SubstackAccountConfig,
    pub(super) url_input: String,
    pub(super) name_input: String,
    pub(super) status_message: Option<String>,
    pub(super) status_is_error: bool,
    pub(super) detect_seq: u64,
    pub(super) detect_completed_seq: u64,
    pub(super) detect_cancel: Option<Arc<AtomicBool>>,
}

impl SubstackUiState {
    pub(super) fn new(config_path: Option<PathBuf>, config: SubstackAccountConfig) -> Self {
        Self {
            config_path,
            config,
            ..Self::default()
        }
    }

    pub(super) fn is_detect_in_flight(&self) -> bool {
        self.detect_seq > self.detect_completed_seq
    }

    pub(super) fn cancel_detect(&mut self) {
        if let Some(flag) = self.detect_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.detect_seq = self.detect_seq.saturating_add(1);
        self.detect_completed_seq = self.detect_seq;
    }

    pub(super) fn reset_connect_inputs(&mut self) {
        self.url_input.clear();
        self.name_input.clear();
        self.status_message = None;
        self.status_is_error = false;
    }
}

/// Prepared off-thread Substack sub-job bundled inside a unified publish submission.
pub(super) struct PreparedSubstackSubJob {
    pub(super) publications: Vec<SubstackPublication>,
    pub(super) existing_drafts: BTreeMap<String, SubstackDraftLink>,
    pub(super) fonts: FontLibrary,
    pub(super) cancel: Arc<AtomicBool>,
}

/// Resolves the Substack config persistence path (`FOLIO_SUBSTACK_CONFIG_PATH` ->
/// `<settings_dir>/substack_config.json` in isolated tests -> `SubstackAccountConfig::default_path()`).
#[must_use]
pub fn resolve_substack_config_path(settings_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("FOLIO_SUBSTACK_CONFIG_PATH")
        && !override_path.is_empty()
    {
        return Some(PathBuf::from(override_path));
    }
    if super::integrations_ops::is_isolated_settings_path(settings_path)
        && let Some(parent) = settings_path.and_then(Path::parent)
    {
        return Some(parent.join("substack_config.json"));
    }
    SubstackAccountConfig::default_path()
}

fn faceted_text_to_display_projection(ft: &FacetedText) -> DisplayProjection {
    if ft.plaintext.is_empty() {
        return DisplayProjection::from_styled_runs(String::new(), Vec::new());
    }
    let boundaries = ft.facet_boundaries();
    let mut display_text = String::with_capacity(ft.plaintext.len());
    let mut runs = Vec::new();
    for pair in boundaries.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let mut style = RunStyle::default();
        let mut math_tex: Option<&str> = None;
        let mut math_starts_here = false;
        for f in &ft.facets {
            if f.byte_start > start || f.byte_end < end {
                continue;
            }
            match &f.kind {
                FacetKind::Bold => style.set_bold(true),
                FacetKind::Italic => style.set_italic(true),
                FacetKind::Code => style.set_code(true),
                FacetKind::Strikethrough => style.set_strikethrough(true),
                FacetKind::Underline => style.set_underline(true),
                FacetKind::Link(_) => style.set_link(true),
                FacetKind::FootnoteRef(_) => style.set_footnote_ref(true),
                FacetKind::InlineMath { tex } => {
                    math_tex = Some(tex.as_str());
                    math_starts_here = f.byte_start == start;
                }
            }
        }
        let seg_text = if let Some(tex) = math_tex {
            if !math_starts_here {
                continue;
            }
            match convert_inline_math_for_substack(tex) {
                InlineMathFallback::Unicode(rendered) => rendered,
                InlineMathFallback::Code(raw) => {
                    style.set_code(true);
                    raw
                }
            }
        } else {
            ft.plaintext[start..end].to_owned()
        };
        if seg_text.is_empty() {
            continue;
        }
        let disp_start = display_text.len();
        display_text.push_str(&seg_text);
        let disp_end = display_text.len();
        runs.push(StyledRun {
            display_range: disp_start..disp_end,
            style,
            object: None,
        });
    }
    DisplayProjection::from_styled_runs(display_text, runs)
}

/// Rasterizes all Markdown tables and over-limit display math blocks in `doc` to crisp high-DPI
/// PNGs on a background thread using `folio-typo::block_raster`.
pub(super) fn rasterize_substack_blocks(
    doc: &CommonPublishDoc,
    fonts: &FontLibrary,
) -> Result<BTreeMap<usize, RasterizedBlockImage>, String> {
    let indices = substack_blocks_requiring_rasterization(doc);
    if indices.is_empty() {
        return Ok(BTreeMap::new());
    }
    let opts = BlockRasterOptions::default();
    let mut out = BTreeMap::new();
    for idx in indices {
        let Some(block) = doc.blocks.get(idx) else {
            continue;
        };
        let rendered = match block {
            CommonBlock::Table { headers, rows } => {
                let header_projs: Vec<DisplayProjection> = headers
                    .iter()
                    .map(faceted_text_to_display_projection)
                    .collect();
                let row_projs: Vec<Vec<DisplayProjection>> = rows
                    .iter()
                    .map(|r| r.iter().map(faceted_text_to_display_projection).collect())
                    .collect();
                rasterize_styled_table_png(&header_projs, &row_projs, fonts, &opts)?
            }
            CommonBlock::MathBlock { tex } => rasterize_math_png(tex, fonts, &opts)?,
            _ => continue,
        };
        out.insert(
            idx,
            RasterizedBlockImage {
                png_bytes: rendered.png_bytes,
                width: rendered.width,
                height: rendered.height,
            },
        );
    }
    Ok(out)
}

/// Executes a prepared Substack publish sub-job off the UI thread, handing each publication's
/// one-shot `#folio_job` URL to `open_handoff`.
pub(super) fn run_substack_publish_subjob<F>(
    sub_job: &PreparedSubstackSubJob,
    doc: &CommonPublishDoc,
    now_iso8601: &str,
    mut open_handoff: F,
) -> Vec<SubstackPublishOutcome>
where
    F: FnMut(String),
{
    let rasterized = match rasterize_substack_blocks(doc, &sub_job.fonts) {
        Ok(map) => map,
        Err(err) => {
            return sub_job
                .publications
                .iter()
                .map(|pub_rec| SubstackPublishOutcome {
                    target_id: pub_rec.id.clone(),
                    publication_url: pub_rec.url.clone(),
                    publication_name: pub_rec.name.clone(),
                    outcome: Err(format!("Failed to render Substack block image: {err}")),
                })
                .collect();
        }
    };

    let ctx = SubstackDraftContext {
        doc,
        rasterized: &rasterized,
        now_iso8601,
        cancel: &sub_job.cancel,
    };
    let mut outcomes = Vec::with_capacity(sub_job.publications.len());
    for pub_rec in &sub_job.publications {
        if sub_job.cancel.load(Ordering::Relaxed) {
            break;
        }
        let existing = sub_job.existing_drafts.get(&pub_rec.url);
        let outcome = run_single_substack_draft(&ctx, pub_rec, existing, &mut open_handoff);
        outcomes.push(SubstackPublishOutcome {
            target_id: pub_rec.id.clone(),
            publication_url: pub_rec.url.clone(),
            publication_name: pub_rec.name.clone(),
            outcome,
        });
    }
    outcomes
}

struct SubstackDraftContext<'a> {
    doc: &'a CommonPublishDoc,
    rasterized: &'a BTreeMap<usize, RasterizedBlockImage>,
    now_iso8601: &'a str,
    cancel: &'a Arc<AtomicBool>,
}

fn run_single_substack_draft<F>(
    ctx: &SubstackDraftContext<'_>,
    pub_rec: &SubstackPublication,
    existing: Option<&SubstackDraftLink>,
    open_handoff: &mut F,
) -> Result<SubstackDraftLink, String>
where
    F: FnMut(String),
{
    let (mut payload, _notice) = build_substack_draft_payload(&SubstackBuildArgs {
        doc: ctx.doc,
        publication_url: &pub_rec.url,
        existing_draft_id: existing.map(|e| e.draft_id.as_str()),
        rasterized_blocks: ctx.rasterized,
    })
    .map_err(|e| e.to_string())?;
    payload.substack_url = pub_rec.substack_url.clone();
    let server = SubstackBridgeServer::start_draft_job(payload)
        .map_err(|e| e.to_string())?
        .with_cancel_flag(Arc::clone(ctx.cancel));
    open_handoff(server.handoff_url().to_owned());
    let result = server
        .wait_for_draft_result(SUBSTACK_BRIDGE_TIMEOUT)
        .map_err(|e| e.to_string())?;
    Ok(SubstackDraftLink {
        publication_url: pub_rec.url.clone(),
        draft_id: result.draft_id,
        draft_url: result.draft_url,
        post_url: result
            .post_url
            .or_else(|| existing.and_then(|e| e.post_url.clone())),
        created_at: existing
            .map(|e| e.created_at.clone())
            .unwrap_or_else(|| ctx.now_iso8601.to_owned()),
        updated_at: ctx.now_iso8601.to_owned(),
    })
}

fn run_substack_browser_detect_blocking(
    cancel: Arc<AtomicBool>,
) -> Result<Vec<DiscoveredSubstackPublication>, String> {
    let server = SubstackBridgeServer::start_discover_job()
        .map_err(|e| e.to_string())?
        .with_cancel_flag(cancel);
    open_url_in_browser(server.handoff_url());
    server
        .wait_for_discover_result(SUBSTACK_DETECT_TIMEOUT)
        .map_err(|e| e.to_string())
}

impl FolioApp {
    /// Returns `true` when Substack publishing is configured and enabled in Settings.
    #[must_use]
    pub fn is_substack_publish_available(&self) -> bool {
        !self.substack_ui.config.publications.is_empty()
            && self
                .settings
                .integrations
                .publishing
                .substack_publishing_enabled
    }

    /// Single-owner predicate controlling titlebar `Publish`, Command Palette `Publish`, and
    /// `ActiveOverlay::Publish` across all publishing targets (ATProto and Substack).
    #[must_use]
    pub fn is_publish_available(&self) -> bool {
        self.is_atproto_publish_available() || self.is_substack_publish_available()
    }

    /// Returns the persisted Substack configuration currently loaded on `FolioApp`.
    #[must_use]
    pub fn substack_config(&self) -> &SubstackAccountConfig {
        &self.substack_ui.config
    }

    /// Returns the resolved Substack configuration file path, if any.
    #[must_use]
    pub fn substack_config_path(&self) -> Option<&Path> {
        self.substack_ui.config_path.as_deref()
    }

    /// Returns `true` when the guided Substack onboarding modal wizard is open.
    #[must_use]
    pub fn is_substack_wizard_open(&self) -> bool {
        self.overlay.is_substack_wizard()
    }

    /// Returns the current step of the Substack onboarding wizard when open.
    #[must_use]
    pub fn substack_wizard_step(&self) -> Option<SubstackWizardStep> {
        self.overlay.as_substack_wizard().map(|w| w.step)
    }

    /// Resolves the persistent user-data directory where Folio materializes the Substack browser
    /// extension files (`<settings_dir>/extensions/folio-substack-bridge` in isolated tests, or
    /// `$XDG_DATA_HOME/folio/extensions/folio-substack-bridge` in desktop sessions).
    #[must_use]
    pub fn resolve_substack_extension_dir(&self) -> PathBuf {
        if is_isolated_settings_path(self.settings_path.as_deref())
            && let Some(parent) = self.settings_path.as_deref().and_then(Path::parent)
        {
            return parent
                .join("extensions")
                .join(SUBSTACK_EXTENSION_DIR_NAME);
        }
        crate::platform::default_data_dir()
            .join("extensions")
            .join(SUBSTACK_EXTENSION_DIR_NAME)
    }

    fn materialize_substack_extension_now(&self) -> Result<MaterializedSubstackExtension, String> {
        let env_dir = std::env::var_os("FOLIO_EXTENSIONS_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        let exe_path = std::env::current_exe().ok();
        let bundled = folio_integrations::substack::resolve_bundled_extension_dir_with_policy(
            env_dir.as_deref(),
            exe_path.as_deref(),
            cfg!(any(test, debug_assertions)),
        );
        let target = self.resolve_substack_extension_dir();
        materialize_substack_extension(bundled.as_deref(), &target)
    }

    fn ensure_wizard_extension_materialized(&mut self) -> Option<MaterializedSubstackExtension> {
        if let Some(ext) = self
            .overlay
            .as_substack_wizard()
            .and_then(|w| w.extension.clone())
        {
            return Some(ext);
        }
        match self.materialize_substack_extension_now() {
            Ok(mat) => {
                if let Some(wiz) = self.overlay.as_substack_wizard_mut() {
                    wiz.extension = Some(mat.clone());
                    wiz.extension_error = None;
                }
                Some(mat)
            }
            Err(err) => {
                if let Some(wiz) = self.overlay.as_substack_wizard_mut() {
                    wiz.extension_error = Some(err);
                }
                None
            }
        }
    }

    fn open_substack_wizard(&mut self, step: SubstackWizardStep) -> Task<Message> {
        let return_to_settings = self.overlay.is_settings()
            || self
                .overlay
                .as_substack_wizard()
                .is_some_and(|w| w.return_to_settings);
        self.substack_ui.status_message = None;
        self.substack_ui.status_is_error = false;
        self.open_overlay(ActiveOverlay::SubstackWizard(Box::new(SubstackWizardState {
            step,
            browser: SubstackBrowserKind::Gecko,
            return_to_settings,
            extension: None,
            extension_error: None,
            action_feedback: None,
        })));
        self.apply_substack_wizard_step(step)
    }

    fn apply_substack_wizard_step(&mut self, step: SubstackWizardStep) -> Task<Message> {
        if let Some(wiz) = self.overlay.as_substack_wizard_mut() {
            wiz.step = step;
            wiz.action_feedback = None;
        }
        match step {
            SubstackWizardStep::Overview => Task::none(),
            SubstackWizardStep::Install => {
                let _ = self.ensure_wizard_extension_materialized();
                Task::none()
            }
            SubstackWizardStep::Connect => self.focus_chrome_input_for_pointer(SUBSTACK_URL_INPUT_ID),
        }
    }

    fn close_substack_wizard_overlay(&mut self) -> Task<Message> {
        let return_to_settings = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::SubstackWizard(w) => w.return_to_settings,
            other => {
                self.overlay = other;
                false
            }
        };
        if return_to_settings {
            self.chrome.settings_tab = super::SettingsTab::Integrations;
            self.open_overlay(ActiveOverlay::Settings {
                compact_detail_open: true,
            });
            Task::none()
        } else {
            self.focus_editor()
        }
    }

    pub(super) fn save_substack_config(&self) {
        let Some(path) = self.substack_ui.config_path.as_deref() else {
            return;
        };
        if self.substack_ui.config.publications.is_empty() {
            let _ = SubstackAccountConfig::delete(path);
        } else {
            let _ = self.substack_ui.config.save(path);
        }
    }

    /// Deterministically installs a Substack configuration in headless tests.
    pub fn set_substack_config_for_tests(&mut self, config: SubstackAccountConfig) {
        self.substack_ui.reset_connect_inputs();
        self.substack_ui.config = config;
        if self.substack_ui.config.publications.is_empty() {
            self.overlay.close_publish();
        }
        self.save_substack_config();
    }

    /// Deterministically completes a unified ATProto + Substack publish in headless tests.
    pub fn complete_unified_publish_for_tests(
        &mut self,
        atproto_results: Vec<PublicationPublishResult>,
        substack_results: Vec<SubstackPublishOutcome>,
    ) {
        let Some(doc_id) = self.overlay.as_publish().map(|d| d.doc_id) else {
            return;
        };
        let seq = self.publish_runtime.seq;
        let _ = self.handle_publish_finished(PublishFinishedPayload {
            seq,
            doc_id,
            updated_credentials: None,
            results: atproto_results,
            substack_results,
        });
    }

    /// Submits the open unified `Publish` modal against live/mock ATProto and Substack targets,
    /// calling `open_handoff(url)` instead of launching the OS browser.
    pub async fn drive_publish_submit_with_browser_hook_async<F>(&mut self, open_handoff: F)
    where
        F: FnMut(String) + Send + 'static,
    {
        let Some(job) = self.prepare_publish_job() else {
            return;
        };
        let seq = job.seq;
        let doc_id = job.doc_id;
        let (updated_credentials, results, substack_results) =
            run_unified_publish_job(job, open_handoff).await;
        let _ = self.update(Message::Integrations(IntegrationsAction::PublishFinished {
            seq,
            doc_id,
            updated_credentials,
            results,
            substack_results,
        }));
    }

    pub(super) fn update_substack_action(&mut self, action: IntegrationsAction) -> Task<Message> {
        match action {
            IntegrationsAction::SetSubstackPublishingEnabled(enabled) => {
                self.settings
                    .integrations
                    .publishing
                    .substack_publishing_enabled = enabled;
                self.persist_settings();
                if !enabled && !self.is_publish_available() {
                    self.publish_runtime.cancel_active();
                    self.overlay.close_publish();
                } else if !enabled {
                    self.reconcile_publish_dialog_checked_after_scan();
                }
                Task::none()
            }
            IntegrationsAction::OpenSubstackConnectForm => {
                self.open_substack_wizard(SubstackWizardStep::Overview)
            }
            IntegrationsAction::OpenSubstackWizardAt(step) => self.open_substack_wizard(step),
            IntegrationsAction::SetSubstackWizardStep(step) => {
                if self.overlay.is_substack_wizard() {
                    self.apply_substack_wizard_step(step)
                } else {
                    Task::none()
                }
            }
            IntegrationsAction::SetSubstackWizardBrowser(browser) => {
                if let Some(wiz) = self.overlay.as_substack_wizard_mut() {
                    wiz.browser = browser;
                    wiz.action_feedback = None;
                }
                Task::none()
            }
            IntegrationsAction::OpenSubstackExtensionFolder => {
                self.open_substack_extension_folder()
            }
            IntegrationsAction::CopySubstackExtensionPath => self.copy_substack_extension_path(),
            IntegrationsAction::CancelSubstackConnectForm => {
                self.substack_ui.cancel_detect();
                self.substack_ui.reset_connect_inputs();
                self.close_substack_wizard_overlay()
            }
            IntegrationsAction::SubstackUrlChanged(v) => {
                self.substack_ui.url_input = v;
                Task::none()
            }
            IntegrationsAction::SubstackNameChanged(v) => {
                self.substack_ui.name_input = v;
                Task::none()
            }
            IntegrationsAction::AddSubstackPublication => self.add_substack_publication(),
            IntegrationsAction::RemoveSubstackPublication(id) => {
                self.remove_substack_publication(&id)
            }
            IntegrationsAction::DisconnectSubstack => self.disconnect_substack(),
            IntegrationsAction::StartSubstackBrowserDetect => self.start_substack_browser_detect(),
            IntegrationsAction::SubstackDetectFinished { seq, result } => {
                self.handle_substack_detect_finished(seq, result)
            }
            _ => Task::none(),
        }
    }

    fn open_substack_extension_folder(&mut self) -> Task<Message> {
        let Some(mat) = self.ensure_wizard_extension_materialized() else {
            return Task::none();
        };
        let browser = self
            .overlay
            .as_substack_wizard()
            .map(|w| w.browser)
            .unwrap_or_default();
        let target_dir = match browser {
            SubstackBrowserKind::Gecko => mat.root_dir,
            SubstackBrowserKind::Chromium => mat.chrome_dir,
        };
        if !is_isolated_settings_path(self.settings_path.as_deref()) {
            open_path_in_file_manager(&target_dir);
        }
        if let Some(wiz) = self.overlay.as_substack_wizard_mut() {
            wiz.action_feedback = Some("Opened extension folder".into());
        }
        Task::none()
    }

    fn copy_substack_extension_path(&mut self) -> Task<Message> {
        let Some(mat) = self.ensure_wizard_extension_materialized() else {
            return Task::none();
        };
        let browser = self
            .overlay
            .as_substack_wizard()
            .map(|w| w.browser)
            .unwrap_or_default();
        let path_str = match browser {
            SubstackBrowserKind::Gecko => mat.xpi_path.display().to_string(),
            SubstackBrowserKind::Chromium => mat.chrome_dir.display().to_string(),
        };
        if let Some(wiz) = self.overlay.as_substack_wizard_mut() {
            wiz.action_feedback = Some("Copied path to clipboard".into());
        }
        self.clipboard.record_text_copy(&path_str);
        iced::clipboard::write(path_str)
    }

    fn add_substack_publication(&mut self) -> Task<Message> {
        let name_opt = Some(self.substack_ui.name_input.as_str());
        match SubstackPublication::from_url(&self.substack_ui.url_input, name_opt) {
            Ok(pub_rec) => {
                let name = pub_rec.name.clone();
                self.substack_ui.config.upsert_publication(pub_rec);
                self.save_substack_config();
                self.substack_ui.reset_connect_inputs();
                self.status_toast = format!("Added Substack publication {name}");
                self.close_substack_wizard_overlay()
            }
            Err(err) => {
                let raw = err.to_string();
                let clean = raw.strip_prefix("protocol error: ").unwrap_or(&raw);
                self.substack_ui.status_message = Some(clean.to_owned());
                self.substack_ui.status_is_error = true;
                self.focus_chrome_input_for_pointer(SUBSTACK_URL_INPUT_ID)
            }
        }
    }

    fn remove_substack_publication(&mut self, id: &str) -> Task<Message> {
        let before = self.substack_ui.config.publications.len();
        self.substack_ui.config.publications.retain(|p| p.id != id);
        if self.substack_ui.config.publications.len() != before {
            self.save_substack_config();
            if !self.is_publish_available() {
                self.publish_runtime.cancel_active();
                self.overlay.close_publish();
            } else {
                self.reconcile_publish_dialog_checked_after_scan();
            }
        }
        Task::none()
    }

    fn disconnect_substack(&mut self) -> Task<Message> {
        self.substack_ui.cancel_detect();
        self.publish_runtime.cancel_active();
        self.substack_ui.config.publications.clear();
        self.substack_ui.reset_connect_inputs();
        self.overlay.close_publish();
        self.save_substack_config();
        self.status_toast = "Disconnected Substack".into();
        Task::none()
    }

    fn start_substack_browser_detect(&mut self) -> Task<Message> {
        if self.substack_ui.is_detect_in_flight() {
            return Task::none();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.substack_ui.detect_cancel = Some(Arc::clone(&cancel));
        self.substack_ui.detect_seq = self.substack_ui.detect_seq.saturating_add(1);
        let seq = self.substack_ui.detect_seq;
        self.substack_ui.status_message =
            Some("Waiting for the Folio Substack browser extension…".into());
        self.substack_ui.status_is_error = false;
        Task::perform(
            async move {
                crate::platform::run_blocking(move || run_substack_browser_detect_blocking(cancel))
                    .await
                    .unwrap_or_else(|| Err("Substack browser detection task failed".into()))
            },
            move |result| {
                Message::Integrations(IntegrationsAction::SubstackDetectFinished { seq, result })
            },
        )
    }

    fn handle_substack_detect_finished(
        &mut self,
        seq: u64,
        result: Result<Vec<DiscoveredSubstackPublication>, String>,
    ) -> Task<Message> {
        if seq != self.substack_ui.detect_seq {
            return Task::none();
        }
        self.substack_ui.detect_completed_seq = seq;
        self.substack_ui.detect_cancel = None;
        match result {
            Ok(discovered) => {
                let mut added = 0usize;
                for item in discovered {
                    if let Ok(mut pub_rec) =
                        SubstackPublication::from_url(&item.url, Some(item.name.as_str()))
                    {
                        pub_rec.substack_url = item.substack_url;
                        self.substack_ui.config.upsert_publication(pub_rec);
                        added += 1;
                    }
                }
                if added == 0 {
                    self.substack_ui.status_message = Some(
                        "No Substack publications were returned. Sign in to Substack in your browser or enter the URL manually."
                            .into(),
                    );
                    self.substack_ui.status_is_error = true;
                } else {
                    self.save_substack_config();
                    self.substack_ui.reset_connect_inputs();
                    self.status_toast = format!(
                        "Connected {added} Substack {}",
                        if added == 1 {
                            "publication"
                        } else {
                            "publications"
                        }
                    );
                    return self.close_substack_wizard_overlay();
                }
            }
            Err(err) => {
                self.substack_ui.status_message = Some(err.clone());
                self.substack_ui.status_is_error = true;
                self.status_toast = format!("Substack detection failed: {err}");
            }
        }
        Task::none()
    }
}
