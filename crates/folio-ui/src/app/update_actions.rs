//! Domain update handlers for Firefox Sync, citation editor, and kill-ring picker.

use super::citations_ops::StoreWriteOp;
use super::widgets::{open_url_in_browser, truncate};
use super::{
    ActiveOverlay, CitationEditorState, FolioApp, LibraryIndexUpdate, Message, RightDrawer,
};
use folio_cite::{CitationSearchIndex, CitationStore, MetadataUpdate, normalize_domain};
use folio_core::EditOrigin;
use folio_integrations::firefox_sync::{
    CloudSyncBatch, FirefoxSyncCredentials, PendingFxAuth, SyncEndpoints,
    exchange_code_for_credentials, revoke_refresh_token,
};
use iced::Task;
use iced::clipboard;
use iced::widget::image;
use std::sync::{Arc, Mutex};

pub(super) fn forget_url_blocking(store: &Arc<Mutex<CitationStore>>, url: &str) {
    let Ok(mut guard) = store.lock() else {
        return;
    };
    let _ = guard.forget_url(url);
}

pub(super) fn forget_domain_blocking(store: &Arc<Mutex<CitationStore>>, dom: &str) -> usize {
    let Ok(mut guard) = store.lock() else {
        return 0;
    };
    guard.forget_domain(dom).unwrap_or(0)
}

fn persist_cloud_sync_batch(
    store: &Arc<Mutex<CitationStore>>,
    batch: &CloudSyncBatch,
) -> (String, Vec<String>, Option<Arc<CitationSearchIndex>>) {
    let mut domains_to_warm: Vec<String> = Vec::new();
    let mut bm_added = 0usize;
    let mut hist_added = 0usize;
    let all_entries = if let Ok(mut guard) = store.lock() {
        if !batch.bookmarks.is_empty()
            && let Ok(st) = guard.upsert_firefox_bookmarks(&batch.bookmarks)
        {
            bm_added = st.inserted;
        }
        if !batch.history.is_empty()
            && let Ok(st) = guard.upsert_history_entries(&batch.history)
        {
            hist_added = st.inserted;
        }
        guard.list_all_with_usage().ok()
    } else {
        None
    };
    let fresh_index = all_entries.map(|all| {
        for e in all.iter().take(24) {
            domains_to_warm.push(e.domain());
        }
        Arc::new(CitationSearchIndex::build(all))
    });
    (
        format!("Firefox Sync archived +{bm_added} bookmarks, +{hist_added} history"),
        domains_to_warm,
        fresh_index,
    )
}

fn apply_patch_to_citation_editor(ed: &mut CitationEditorState, patch: &MetadataUpdate) {
    if let Some(ref t) = patch.title
        && !t.trim().is_empty()
    {
        ed.title = t.trim().to_owned();
    }
    if let Some(ref authors) = patch.authors
        && !authors.is_empty()
    {
        ed.authors = authors.join("; ");
    }
    if let Some(ref d) = patch.date
        && !d.trim().is_empty()
    {
        ed.date = d.trim().to_owned();
    }
    if let Some(et) = patch.entry_type {
        ed.entry_type = et;
    }
    if let Some(ref ct) = patch.container_title
        && !ct.trim().is_empty()
    {
        ed.container_title = ct.trim().to_owned();
    }
    if let Some(ref pub_name) = patch.publisher
        && !pub_name.trim().is_empty()
    {
        ed.publisher = pub_name.trim().to_owned();
    }
    if let Some(ref vol) = patch.volume
        && !vol.trim().is_empty()
    {
        ed.volume = vol.trim().to_owned();
    }
    if let Some(ref iss) = patch.issue
        && !iss.trim().is_empty()
    {
        ed.issue = iss.trim().to_owned();
    }
    if let Some(ref pages) = patch.pages
        && !pages.trim().is_empty()
    {
        ed.pages = pages.trim().to_owned();
    }
    if let Some(ref doi) = patch.doi
        && !doi.trim().is_empty()
    {
        ed.doi = doi.trim().to_owned();
    }
}

impl FolioApp {
    pub(super) fn forget_url_async(&self, url: String) -> Task<Message> {
        let store = Arc::clone(&self.citations_ui.store);
        let label = truncate(&url, 48);
        Task::perform(
            async move {
                let url_for_db = url.clone();
                let _ = crate::platform::run_blocking(move || {
                    forget_url_blocking(&store, &url_for_db)
                })
                .await;
                (url, format!("Forgot {label}"))
            },
            |(url, toast)| Message::LibraryReloaded {
                toast,
                domains_to_warm: Vec::new(),
                index_update: Some(LibraryIndexUpdate::RemoveUrl(url)),
            },
        )
    }

    pub(super) fn forget_domain_async(&mut self, url_or_domain: String) -> Task<Message> {
        let dom = normalize_domain(&url_or_domain);
        self.citations_ui.remove_favicon_handle(&dom);
        let store = Arc::clone(&self.citations_ui.store);
        Task::perform(
            async move {
                let dom_for_db = dom.clone();
                let removed = crate::platform::run_blocking(move || {
                    forget_domain_blocking(&store, &dom_for_db)
                })
                .await
                .unwrap_or(0);
                let toast = format!("Forgot {removed} entries from {dom}");
                (dom, toast)
            },
            |(dom, toast)| Message::LibraryReloaded {
                toast,
                domains_to_warm: Vec::new(),
                index_update: Some(LibraryIndexUpdate::RemoveDomain(dom)),
            },
        )
    }

    pub(super) fn update_firefox_sync(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::StartFirefoxSyncSignIn => {
                self.citations_ui.cloud_sync.fxa_error = None;
                match PendingFxAuth::begin(SyncEndpoints::default()) {
                    Ok(pending) => {
                        let url = pending.auth_url.clone();
                        let redirect_prefix = pending.endpoints.redirect_uri.clone();
                        self.citations_ui.cloud_sync.pending_fxa = Some(pending);
                        self.citations_ui.cloud_sync.fxa_redirect_input.clear();
                        if crate::platform::open_platform_oauth_auth_sheet(&url, &redirect_prefix) {
                            self.status_toast =
                                "Sign in to Mozilla Accounts to connect Firefox Sync.".into();
                            return Task::none();
                        }
                        open_url_in_browser(&url);
                        self.status_toast =
                            "Browser opened for Mozilla Accounts. Paste redirect URL in Settings."
                                .into();
                        return self.focus_chrome_input_for_pointer("fxa-redirect-input");
                    }
                    Err(e) => {
                        let msg = format!("Could not start Firefox Sync sign-in: {e}");
                        self.citations_ui.cloud_sync.fxa_error = Some(msg.clone());
                        self.status_toast = msg;
                    }
                }
                Task::none()
            }
            Message::FxaRedirectInputChanged(v) => {
                self.citations_ui.cloud_sync.fxa_redirect_input = v;
                self.citations_ui.cloud_sync.fxa_error = None;
                Task::none()
            }
            Message::CopyFirefoxAuthUrl => {
                if let Some(auth_url) = self
                    .citations_ui
                    .cloud_sync
                    .pending_fxa
                    .as_ref()
                    .map(|p| p.auth_url.clone())
                {
                    self.status_toast = "Copied Mozilla Accounts sign-in URL".into();
                    self.clipboard.record_text_copy(&auth_url);
                    return clipboard::write(auth_url);
                }
                Task::none()
            }
            Message::CancelFirefoxSyncSignIn => {
                self.clear_pending_firefox_sync_auth();
                Task::none()
            }
            Message::CompleteFirefoxSyncSignIn => self.complete_firefox_sync_signin(),
            Message::FirefoxSignInFinished(res) => self.handle_firefox_signin_finished(res),
            Message::TriggerCloudSync => {
                self.citations_ui.cloud_sync.fxa_error = None;
                self.spawn_cloud_sync()
            }
            Message::CloudSyncFinished(res) => self.handle_cloud_sync_finished(res),
            Message::DisconnectFirefoxSync => self.disconnect_firefox_sync(),
            Message::FaviconFetched(domain, png_opt) => {
                self.citations_ui.favicon_fetching.remove(&domain);
                if let Some(png) = png_opt {
                    let _ = self.citations_ui.store_writer.send(StoreWriteOp::UpsertFavicon {
                        domain: domain.clone(),
                        png_bytes: png.clone(),
                    });
                    self.citations_ui
                        .insert_favicon_handle(domain, image::Handle::from_bytes(png));
                } else {
                    self.citations_ui.record_favicon_missing(domain);
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn clear_pending_firefox_sync_auth(&mut self) {
        self.citations_ui.cloud_sync.pending_fxa = None;
        self.citations_ui.cloud_sync.fxa_redirect_input.clear();
        self.citations_ui.cloud_sync.fxa_error = None;
        self.status_toast.clear();
    }

    pub(super) fn handle_platform_oauth_auth_sheet_cancelled(&mut self) -> Task<Message> {
        if self.citations_ui.cloud_sync.pending_fxa.is_some()
            && !self.citations_ui.cloud_sync.in_flight
        {
            self.clear_pending_firefox_sync_auth();
        }
        Task::none()
    }

    pub(super) fn complete_firefox_sync_signin(&mut self) -> Task<Message> {
        if self.citations_ui.cloud_sync.in_flight {
            return Task::none();
        }
        let Some(pending) = self.citations_ui.cloud_sync.pending_fxa.clone() else {
            return Task::none();
        };
        let input = self.citations_ui.cloud_sync.fxa_redirect_input.trim().to_owned();
        if input.is_empty() {
            let msg = "Paste the redirect URL or code from your browser";
            self.citations_ui.cloud_sync.fxa_error = Some(msg.into());
            self.status_toast = msg.into();
            return Task::none();
        }
        self.citations_ui.cloud_sync.fxa_error = None;
        self.citations_ui.cloud_sync.in_flight = true;
        self.status_toast = "Connecting Mozilla Accounts…".into();
        let client = folio_integrations::build_no_redirect_http_client(
            std::time::Duration::from_secs(15),
            pending.endpoints.endpoint_policy,
        );
        Task::perform(
            async move {
                exchange_code_for_credentials(&client, &pending, &input)
                    .await
                    .map_err(|e| e.to_string())
            },
            Message::FirefoxSignInFinished,
        )
    }

    fn handle_firefox_signin_finished(
        &mut self,
        res: Result<FirefoxSyncCredentials, String>,
    ) -> Task<Message> {
        self.citations_ui.cloud_sync.in_flight = false;
        match res {
            Ok(creds) => {
                if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
                    let _ = creds.save(path);
                }
                let label = creds
                    .email
                    .clone()
                    .unwrap_or_else(|| "Mozilla Account".to_owned());
                self.citations_ui.cloud_sync.creds = Some(creds);
                self.clear_pending_firefox_sync_auth();
                self.status_toast = format!("Connected {label}; syncing history…");
                self.spawn_cloud_sync()
            }
            Err(err) => {
                eprintln!("[folio] Firefox Sync error: {err}");
                self.citations_ui.cloud_sync.fxa_error = Some(err.clone());
                self.status_toast = format!("Firefox Sync sign-in failed: {err}");
                Task::none()
            }
        }
    }

    fn handle_cloud_sync_finished(
        &mut self,
        res: Result<(FirefoxSyncCredentials, CloudSyncBatch), String>,
    ) -> Task<Message> {
        self.citations_ui.cloud_sync.in_flight = false;
        match res {
            Ok((updated_creds, batch)) => {
                if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
                    let _ = updated_creds.save(path);
                }
                self.citations_ui.cloud_sync.creds = Some(updated_creds);
                self.citations_ui.cloud_sync.fxa_error = None;
                let store = Arc::clone(&self.citations_ui.store);
                Task::perform(
                    async move {
                        crate::platform::run_blocking(move || {
                            persist_cloud_sync_batch(&store, &batch)
                        })
                        .await
                        .unwrap_or_else(|| ("Firefox Sync finished".into(), Vec::new(), None))
                    },
                    |(toast, domains_to_warm, fresh_index)| Message::LibraryReloaded {
                        toast,
                        domains_to_warm,
                        index_update: fresh_index.map(LibraryIndexUpdate::Replace),
                    },
                )
            }
            Err(err) => {
                eprintln!("[folio] Firefox Sync error: {err}");
                self.citations_ui.cloud_sync.fxa_error = Some(err.clone());
                self.status_toast = format!("Firefox Sync error: {err}");
                Task::none()
            }
        }
    }

    fn disconnect_firefox_sync(&mut self) -> Task<Message> {
        self.clear_pending_firefox_sync_auth();
        let Some(creds) = self.citations_ui.cloud_sync.creds.take() else {
            return Task::none();
        };
        if let Some(ref path) = self.citations_ui.cloud_sync.creds_path {
            let _ = FirefoxSyncCredentials::delete(path);
        }
        let client = folio_integrations::build_no_redirect_http_client(
            std::time::Duration::from_secs(15),
            creds.endpoints.endpoint_policy,
        );
        self.status_toast = "Disconnected Firefox Sync (local history archive kept)".into();
        Task::future(async move {
            let _ = revoke_refresh_token(&client, &creds).await;
        })
        .discard()
    }

    pub(super) fn update_citations(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::AcceptAutocompleteIndex(idx) => self.accept_autocomplete(idx),
            Message::AcceptSlashBlockType(bt) => self.accept_slash_block_type(bt),
            Message::CloseAutocomplete => {
                self.dismiss_autocomplete();
                Task::none()
            }
            Message::TriggerEnrich(cite_key) => self.spawn_enrichment(&cite_key, None),
            Message::EnrichmentFinished { cite_key, result } => {
                self.handle_enrichment_finished(cite_key, result)
            }
            Message::OpenCitationEditor(cite_key) => self.open_citation_editor(cite_key),
            Message::CloseCitationEditor => {
                if matches!(self.overlay, ActiveOverlay::CitationEditor(_)) {
                    self.overlay = ActiveOverlay::None;
                }
                self.focus_editor()
            }
            Message::EnrichFromEditor => {
                if let Some(ed) = self.overlay.as_citation_editor_mut() {
                    ed.enriching = true;
                    let key = ed.cite_key.clone();
                    let doi_override =
                        (!ed.doi.trim().is_empty()).then(|| ed.doi.trim().to_owned());
                    return self.spawn_enrichment(&key, doi_override);
                }
                Task::none()
            }
            Message::SaveCitationEditor => self.save_citation_editor(),
            Message::LibraryReloaded {
                toast,
                domains_to_warm,
                index_update,
            } => {
                if let Some(update) = index_update {
                    match update {
                        LibraryIndexUpdate::Replace(fresh) => {
                            self.citations_ui.search_index.store(fresh);
                        }
                        LibraryIndexUpdate::RemoveUrl(url) => {
                            self.citations_ui
                                .search_index
                                .rcu(|current| current.with_removed_url(&url));
                        }
                        LibraryIndexUpdate::RemoveDomain(dom) => {
                            self.citations_ui
                                .search_index
                                .rcu(|current| current.with_removed_domain(&dom));
                        }
                    }
                }
                self.status_toast = toast;
                self.services.citation_worker.notify_library_updated();
                let mut tasks = Vec::new();
                if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                    tasks.push(self.refresh_bookmarks_drawer_cache());
                }
                if !domains_to_warm.is_empty() {
                    tasks.push(self.queue_missing_favicons(domains_to_warm));
                }
                Task::batch(tasks)
            }
            other => {
                self.update_citation_editor_field(other);
                Task::none()
            }
        }
    }

    fn update_citation_editor_field(&mut self, message: Message) {
        let Some(ed) = self.overlay.as_citation_editor_mut() else {
            return;
        };
        match message {
            Message::EditorTitleChanged(v) => ed.title = v,
            Message::EditorAuthorsChanged(v) => ed.authors = v,
            Message::EditorDateChanged(v) => ed.date = v,
            Message::EditorAccessedChanged(v) => ed.accessed_at = v,
            Message::EditorEntryTypeSelected(kind) => ed.entry_type = kind,
            Message::EditorContainerChanged(v) => ed.container_title = v,
            Message::EditorPublisherChanged(v) => ed.publisher = v,
            Message::EditorVolumeChanged(v) => ed.volume = v,
            Message::EditorIssueChanged(v) => ed.issue = v,
            Message::EditorPagesChanged(v) => ed.pages = v,
            Message::EditorDoiChanged(v) => ed.doi = v,
            _ => {}
        }
    }

    fn handle_enrichment_finished(
        &mut self,
        cite_key: String,
        result: Result<MetadataUpdate, String>,
    ) -> Task<Message> {
        if let Some(ed) = self.overlay.as_citation_editor_mut()
            && ed.cite_key == cite_key
        {
            ed.enriching = false;
        }
        match result {
            Ok(patch) => {
                if let Some(ed) = self.overlay.as_citation_editor_mut()
                    && ed.cite_key == cite_key
                {
                    apply_patch_to_citation_editor(ed, &patch);
                }
                self.citations_ui.search_index.rcu(|current| {
                    current
                        .with_patched_key(&cite_key, &patch)
                        .map_or_else(|| Arc::clone(current), Arc::new)
                });
                let _ = self.citations_ui.store_writer.send(StoreWriteOp::UpdateMetadata {
                    cite_key: cite_key.clone(),
                    patch: Box::new(patch),
                });
                let fav_task = if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                    self.refresh_bookmarks_drawer_cache()
                } else {
                    Task::none()
                };
                self.status_toast = format!("Enriched scholarly metadata for @{cite_key}");
                self.services.citation_worker.notify_library_updated();
                fav_task
            }
            Err(err) => {
                self.status_toast = format!("Offline fallback for @{cite_key}: {err}");
                Task::none()
            }
        }
    }

    fn open_citation_editor(&mut self, cite_key: String) -> Task<Message> {
        if let Some(cite) = self.citations_ui.search_index.load().get_by_key(&cite_key).cloned() {
            self.open_overlay(ActiveOverlay::CitationEditor(Box::new(
                CitationEditorState {
                    cite_key: cite.cite_key,
                    url: cite.url,
                    title: cite.title,
                    authors: cite.authors.join("; "),
                    date: cite.date.unwrap_or_default(),
                    accessed_at: cite.accessed_at,
                    entry_type: cite.entry_type,
                    container_title: cite.container_title.unwrap_or_default(),
                    publisher: cite.publisher.unwrap_or_default(),
                    volume: cite.volume.unwrap_or_default(),
                    issue: cite.issue.unwrap_or_default(),
                    pages: cite.pages.unwrap_or_default(),
                    doi: cite.doi.unwrap_or_default(),
                    enriching: false,
                },
            )));
            return self.focus_chrome_input_for_pointer("citation-editor-title");
        }
        self.status_toast = format!("Could not find citation @{cite_key} in library");
        Task::none()
    }

    fn save_citation_editor(&mut self) -> Task<Message> {
        let ed = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::CitationEditor(ed) => *ed,
            other => {
                self.overlay = other;
                return Task::none();
            }
        };
        let authors: Vec<String> = ed
            .authors
            .split(';')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let patch = MetadataUpdate {
            title: Some(ed.title),
            authors: Some(authors),
            date: Some(ed.date),
            publisher: Some(ed.publisher),
            doi: Some(ed.doi),
            entry_type: Some(ed.entry_type),
            container_title: Some(ed.container_title),
            volume: Some(ed.volume),
            issue: Some(ed.issue),
            pages: Some(ed.pages),
            accessed_at: (!ed.accessed_at.trim().is_empty()).then_some(ed.accessed_at),
            enriched: Some(true),
        };
        self.citations_ui.search_index.rcu(|current| {
            current
                .with_patched_key(&ed.cite_key, &patch)
                .map_or_else(|| Arc::clone(current), Arc::new)
        });
        let _ = self.citations_ui.store_writer.send(StoreWriteOp::UpdateMetadata {
            cite_key: ed.cite_key.clone(),
            patch: Box::new(patch),
        });
        let fav_task = if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
            self.refresh_bookmarks_drawer_cache()
        } else {
            Task::none()
        };
        let focus_task = self.focus_editor();
        self.status_toast = format!("Saved citation metadata for @{}", ed.cite_key);
        self.services.citation_worker.notify_library_updated();
        Task::batch([focus_task, fav_task])
    }

    pub(super) fn update_kill_ring(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::KillRingQueryChanged(q) => {
                if let ActiveOverlay::KillRingPicker(picker) = &mut self.overlay {
                    picker.query = q;
                }
                Task::none()
            }
            Message::KillRingPick(ring_index) => self.pick_kill_ring_entry(ring_index),
            Message::CloseKillRingPicker => {
                if matches!(self.overlay, ActiveOverlay::KillRingPicker(_)) {
                    self.overlay = ActiveOverlay::None;
                }
                self.focus_editor()
            }
            _ => Task::none(),
        }
    }

    fn pick_kill_ring_entry(&mut self, ring_index: usize) -> Task<Message> {
        let focus_task = self.focus_editor();
        let picker = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::KillRingPicker(picker) => picker,
            other => {
                self.overlay = other;
                return focus_task;
            }
        };
        if let Some(task) =
            self.try_route_kill_ring_pick_to_transclusion(picker.pane_id, ring_index)
        {
            return Task::batch([focus_task, task]);
        }
        let Some(tab_entry) = self.workspace.active_tab_of(picker.pane_id).cloned() else {
            return focus_task;
        };
        let doc_id = tab_entry.doc_id;
        let mutated = if let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) {
            let doc_handle = tab.doc.clone();
            doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                tab.session.yank_from_kill_ring(doc, ring_index);
                doc.version() != prev_ver
            })
        } else {
            false
        };
        if mutated {
            self.mark_document_dirty(doc_id);
        }
        focus_task
    }
}
