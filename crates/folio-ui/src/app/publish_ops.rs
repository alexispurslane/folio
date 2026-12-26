//! Unified `Publish` dialog state, publication target selection, and ATProto + Substack
//! publishing execution for `FolioApp`.

use super::integrations_ops::{IntegrationsAction, run_on_blocking_runtime};
use super::substack_ops::{PreparedSubstackSubJob, run_substack_publish_subjob};
use super::widgets::open_url_in_browser;
use super::{ActiveOverlay, FolioApp, Message};
use crate::workspace::DocId;
use folio_core::{DocumentSnapshot, PublishedPostLink};
use folio_integrations::atproto::{
    AtprotoAccountSession, AtprotoClient, AtprotoCredentials, PublishRequest, PublicationFormat,
    PublicationPublishResult, ScannedPublication, extract_common_publish_doc,
    publish_to_publications, slugify_ascii,
};
use folio_integrations::publish::CommonPublishDoc;
use folio_integrations::{EndpointPolicy, build_no_redirect_http_client};
use folio_integrations::substack::{
    SubstackPublishOutcome, SubstackPublication, analyze_substack_conversions, substack_target_id,
};
use iced::Task;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Maximum blocks extracted synchronously when opening the Publish modal before offloading
/// `extract_common_publish_doc` to a background task.
const SYNC_PUBLISH_EXTRACT_MAX_BLOCKS: usize = 2_048;

/// Stable semantic widget IDs for titlebar `Publish` and the `Publish` modal.
pub const TITLEBAR_PUBLISH_ID: &str = "titlebar-publish";
pub const PUBLISH_DIALOG_ID: &str = "publish-dialog";
pub const PUBLISH_REFRESH_PUBLICATIONS_ID: &str = "publish-refresh-publications";
pub const PUBLISH_CLOSE_ID: &str = "publish-close";
pub const PUBLISH_TITLE_INPUT_ID: &str = "publish-title-input";
pub const PUBLISH_DESCRIPTION_INPUT_ID: &str = "publish-description-input";
pub const PUBLISH_CANCEL_ID: &str = "publish-cancel";
pub const PUBLISH_SUBMIT_ID: &str = "publish-submit";

/// Display wrapper for `PublicationFormat` inside the Publish modal fallback dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublicationFormatChoice(pub PublicationFormat);

impl fmt::Display for PublicationFormatChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.display_name())
    }
}

/// Ephemeral modal state while `ActiveOverlay::Publish` is open.
#[derive(Debug, Clone)]
pub(crate) struct PublishDialogState {
    pub(crate) doc_id: DocId,
    pub(crate) title: String,
    pub(crate) description: String,
    /// Bit 0 = title edited by user, bit 1 = description edited by user.
    pub(crate) edited_fields: u8,
    /// Extracted `CommonPublishDoc` cached by `(doc_version, doc)` so submit reuses it in O(1).
    pub(crate) cached_common: Option<(u64, Arc<CommonPublishDoc>)>,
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

pub(super) enum PublishDocSource {
    Cached(Arc<CommonPublishDoc>),
    Deferred {
        snapshot: DocumentSnapshot,
        doc_dir: Option<PathBuf>,
        fallback_title: String,
    },
}

pub(super) struct PreparedAtprotoSubJob {
    pub(super) http: reqwest::Client,
    pub(super) endpoint_policy: EndpointPolicy,
    pub(super) session: AtprotoAccountSession,
    pub(super) publications: Vec<ScannedPublication>,
    pub(super) existing_links: BTreeMap<String, PublishedPostLink>,
}

pub(super) struct PreparedPublishJob {
    pub(super) seq: u64,
    pub(super) doc_id: DocId,
    pub(super) doc_source: PublishDocSource,
    pub(super) title_edit: String,
    pub(super) desc_edit: String,
    pub(super) now_iso8601: String,
    pub(super) atproto: Option<PreparedAtprotoSubJob>,
    pub(super) substack: Option<PreparedSubstackSubJob>,
}

pub(super) struct PublishFinishedPayload {
    pub(super) seq: u64,
    pub(super) doc_id: DocId,
    pub(super) updated_credentials: Option<Box<AtprotoCredentials>>,
    pub(super) results: Vec<PublicationPublishResult>,
    pub(super) substack_results: Vec<SubstackPublishOutcome>,
}

fn apply_publish_overrides(
    mut common: CommonPublishDoc,
    title_edit: &str,
    desc_edit: &str,
) -> CommonPublishDoc {
    let trimmed_title = title_edit.trim();
    if !trimmed_title.is_empty() && trimmed_title != common.title {
        common.title = trimmed_title.to_owned();
        common.slug = slugify_ascii(trimmed_title);
    }
    let trimmed_desc = desc_edit.trim();
    common.description = (!trimmed_desc.is_empty()).then(|| trimmed_desc.to_owned());
    common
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
    let raw_common = match job.doc_source {
        PublishDocSource::Cached(doc) => (*doc).clone(),
        PublishDocSource::Deferred {
            snapshot,
            doc_dir,
            fallback_title,
        } => crate::platform::run_blocking(move || {
            extract_common_publish_doc(&snapshot, doc_dir.as_deref(), &fallback_title)
        })
        .await
        .unwrap_or_else(|| CommonPublishDoc {
            title: String::new(),
            slug: String::new(),
            description: None,
            tags: Vec::new(),
            blocks: Vec::new(),
            text_content: String::new(),
            markdown: String::new(),
            local_images: Vec::new(),
            doc_dir: None,
        }),
    };
    let common = apply_publish_overrides(raw_common, &job.title_edit, &job.desc_edit);
    let now_iso8601 = job.now_iso8601;

    #[cfg(not(target_arch = "wasm32"))]
    let substack_task = job.substack.map(|sub_job| {
        let doc = common.clone();
        let now = now_iso8601.clone();
        tokio::task::spawn_blocking(move || {
            run_substack_publish_subjob(&sub_job, &doc, &now, open_handoff)
        })
    });
    #[cfg(target_arch = "wasm32")]
    let substack_results_early = job
        .substack
        .map(|sub_job| run_substack_publish_subjob(&sub_job, &common, &now_iso8601, open_handoff))
        .unwrap_or_default();

    let (updated_credentials, atproto_results) = if let Some(mut at_job) = job.atproto {
        let request = PublishRequest {
            doc: common,
            publications: at_job.publications,
            existing_links: at_job.existing_links,
            now_iso8601,
        };
        let mut client = AtprotoClient::new(&at_job.http, &mut at_job.session)
            .with_endpoint_policy(at_job.endpoint_policy);
        let results = Box::pin(publish_to_publications(&mut client, &request)).await;
        let dirty = client.take_credentials_dirty();
        let updated = dirty.then(|| Box::new(at_job.session.credentials));
        (updated, results)
    } else {
        (None, Vec::new())
    };

    #[cfg(not(target_arch = "wasm32"))]
    let substack_results = match substack_task {
        Some(handle) => handle.await.unwrap_or_default(),
        None => Vec::new(),
    };
    #[cfg(target_arch = "wasm32")]
    let substack_results = substack_results_early;
    (updated_credentials, atproto_results, substack_results)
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
        if let Some((seq, _)) = self.atproto_ui.pending_deep_link_oauth.as_ref() {
            assert!(
                self.atproto_ui.is_auth_in_flight()
                    && *seq == self.atproto_ui.auth_seq
                    && self.atproto_ui.session.is_none(),
                "pending_deep_link_oauth must match an active in-flight unauthenticated ATProto sign-in"
            );
        }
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

    /// Deterministically completes an in-flight publish in headless tests through the real handler.
    pub fn complete_publish_for_tests(&mut self, results: Vec<PublicationPublishResult>) {
        self.complete_unified_publish_for_tests(results, Vec::new());
    }

    /// Submits the open `Publish` modal against a live or mock PDS.
    pub async fn drive_publish_submit_async(&mut self) {
        self.drive_publish_submit_with_browser_hook_async(|url| {
            open_url_in_browser(&url);
        })
        .await;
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

    pub(super) fn open_publish_dialog(&mut self) -> Task<Message> {
        if !self.is_publish_available() {
            return Task::none();
        }
        let Some(doc_id) = self.active_doc_id() else {
            return Task::none();
        };
        let Some(open) = self.documents.get(&doc_id) else {
            return Task::none();
        };
        let snapshot = open.doc.snapshot();
        let doc_version = snapshot.version;
        let doc_dir = open.path.as_deref().and_then(Path::parent).map(Path::to_path_buf);
        let fallback_title = open.title.clone();
        let (title, description, substack_notice, cached_common, prep_task) =
            if snapshot.block_count() <= SYNC_PUBLISH_EXTRACT_MAX_BLOCKS {
                let common =
                    extract_common_publish_doc(&snapshot, doc_dir.as_deref(), &fallback_title);
                let notice = analyze_substack_conversions(&common).summary_label();
                let t = common.title.clone();
                let desc = common.description.clone().unwrap_or_default();
                (t, desc, notice, Some((doc_version, Arc::new(common))), Task::none())
            } else {
                let (t, desc) = snapshot
                    .document_metadata()
                    .map(|m| {
                        let title = if m.title.trim().is_empty() {
                            fallback_title.clone()
                        } else {
                            m.title.trim().to_owned()
                        };
                        let desc = if !m.subtitle.trim().is_empty() {
                            m.subtitle.trim().to_owned()
                        } else {
                            m.abstract_text.trim().to_owned()
                        };
                        (title, desc)
                    })
                    .unwrap_or_else(|| (fallback_title.clone(), String::new()));
                let bg_snap = snapshot.clone();
                let task = Task::perform(
                    async move {
                        crate::platform::run_blocking(move || {
                            let common = extract_common_publish_doc(
                                &bg_snap,
                                doc_dir.as_deref(),
                                &fallback_title,
                            );
                            let notice = analyze_substack_conversions(&common).summary_label();
                            (Arc::new(common), notice)
                        })
                        .await
                    },
                    move |ready| match ready {
                        Some((common, substack_notice)) => {
                            Message::Integrations(IntegrationsAction::PublishDocPrepared {
                                doc_id,
                                doc_version,
                                common,
                                substack_notice,
                            })
                        }
                        None => Message::Integrations(IntegrationsAction::ClosePublishDialog),
                    },
                );
                (t, desc, None, None, task)
            };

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
            title,
            description,
            edited_fields: 0,
            cached_common,
            checked_uris,
            pre_existing_uris,
            in_flight: same_in_flight,
            status_message: same_in_flight.then(|| "Publishing…".into()),
            is_error: false,
            results: Vec::new(),
            substack_notice,
            substack_results: Vec::new(),
        })));
        prep_task
    }

    pub(super) fn handle_publish_doc_prepared(
        &mut self,
        doc_id: DocId,
        doc_version: u64,
        common: Arc<CommonPublishDoc>,
        substack_notice: Option<String>,
    ) {
        if let Some(d) = self.overlay.as_publish_mut()
            && d.doc_id == doc_id
        {
            if d.edited_fields & 1 == 0 {
                d.title = common.title.clone();
            }
            if d.edited_fields & 2 == 0 {
                d.description = common.description.clone().unwrap_or_default();
            }
            d.substack_notice = substack_notice;
            d.cached_common = Some((doc_version, common));
        }
    }

    pub(super) fn set_publication_format_override(&mut self, uri: &str, format: PublicationFormat) {
        if let Some(ref mut session) = self.atproto_ui.session
            && let Some(pub_rec) = session.publications.iter_mut().find(|p| p.at_uri == uri)
        {
            pub_rec.format_override = Some(format);
            self.save_atproto_session();
        }
    }

    pub(super) fn prepare_publish_job(&mut self) -> Option<PreparedPublishJob> {
        let (doc_id, title_edit, desc_edit, checked_uris, cached_common) = {
            let d = self.overlay.as_publish()?;
            if d.in_flight || d.checked_uris.is_empty() {
                return None;
            }
            (
                d.doc_id,
                d.title.clone(),
                d.description.clone(),
                d.checked_uris.clone(),
                d.cached_common.clone(),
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
        let snapshot = open.doc.snapshot();
        let doc_source = match cached_common {
            Some((ver, doc)) if ver == snapshot.version => PublishDocSource::Cached(doc),
            _ => PublishDocSource::Deferred {
                snapshot,
                doc_dir: open
                    .path
                    .as_deref()
                    .and_then(Path::parent)
                    .map(Path::to_path_buf),
                fallback_title: open.title.clone(),
            },
        };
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
            let endpoint_policy = super::integrations_ops::resolve_atproto_client_config(
                self.atproto_ui.client_config_override.as_ref(),
            )
            .endpoint_policy;
            Some(PreparedAtprotoSubJob {
                http: build_no_redirect_http_client(
                    std::time::Duration::from_secs(15),
                    endpoint_policy,
                ),
                endpoint_policy,
                session,
                publications: selected_atproto,
                existing_links,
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
            doc_source,
            title_edit,
            desc_edit,
            now_iso8601,
            atproto,
            substack,
        })
    }

    pub(super) fn submit_publish_task(&mut self) -> Task<Message> {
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
