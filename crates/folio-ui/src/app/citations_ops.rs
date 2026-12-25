//! Citation autocomplete, Hayagriva CSL formatting, bibliography reconciliation,
//! background SQLite store writer, Firefox Sync cloud helpers, favicons, and spellcheck jobs.

use super::script_autocomplete::{
    AutocompletePayload, AutocompleteTrigger, replace_autocomplete_trigger_text,
};
use super::worker_events::{CitationIndexPatch, WorkerEvent};
use super::{
    ActiveOverlay, AutocompleteState, BOOKMARKS_PAGE_SIZE, ContextSpellHit, FolioApp,
    ManualAutocompleteEntry, Message, RightDrawer,
};
use crate::kit::rgba;
use crate::workspace::{DocId, PaneId};
use arc_swap::ArcSwap;
#[cfg(not(target_arch = "wasm32"))]
use crossbeam_channel::{Sender, unbounded};
#[cfg(target_arch = "wasm32")]
use crossbeam_channel::Sender;
use folio_cite::{
    BookmarkCitation, CitationDocConfig, CitationSearchIndex, CitationStore, LocalBrowserProfile,
    LocalBrowserWatcher, MetadataUpdate, SearchHit, discover_chromium_profiles,
    discover_firefox_profiles, fetch_citation_metadata, fetch_domain_favicon, normalize_domain,
    parse_manual_citation_url,
};
use folio_integrations::firefox_sync::{FirefoxSyncCredentials, sync_cloud_collections};
use folio_core::{DocPos, EditOrigin};
use folio_spell::{CheckContext, SpellIssueKind};
use folio_typo::Rect;
use iced::widget::{container, image, text};
use iced::{Background, Border, Element, Length, Task};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
use tokio::sync::mpsc::UnboundedSender;

/// Cross-platform handle to the asynchronous `CitationStore` writer (OS thread on native,
/// direct synchronous write on `wasm32` where `CitationStore` is backed by in-memory `WasmVfs`).
#[derive(Clone)]
pub(super) struct StoreWriter {
    #[cfg(not(target_arch = "wasm32"))]
    tx: Sender<StoreWriteOp>,
    #[cfg(target_arch = "wasm32")]
    store: Arc<Mutex<CitationStore>>,
    #[cfg(target_arch = "wasm32")]
    worker_events_tx: UnboundedSender<WorkerEvent>,
}

impl StoreWriter {
    pub(super) fn send(&self, op: StoreWriteOp) -> Result<(), ()> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.tx.send(op).map_err(|_| ())
        }
        #[cfg(target_arch = "wasm32")]
        {
            apply_single_store_write_op(&self.store, &self.worker_events_tx, op);
            Ok(())
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn apply_single_store_write_op(
    store: &Arc<Mutex<CitationStore>>,
    worker_events_tx: &UnboundedSender<WorkerEvent>,
    op: StoreWriteOp,
) {
    match op {
        StoreWriteOp::AddWords(d) => {
            if let Ok(mut guard) = store.lock() {
                let _ = guard.add_words_typed_today(d);
            }
        }
        StoreWriteOp::InsertManualCitation(rec) => {
            if let Ok(mut guard) = store.lock() {
                let _ = guard.upsert_manual_citation(&rec);
            }
        }
        StoreWriteOp::RecordDocUsages { doc_tag, keys } => {
            if let Ok(mut guard) = store.lock() {
                let _ = guard.record_document_citations(&doc_tag, &keys);
            }
            let set: HashSet<String> = keys.into_iter().collect();
            let _ = worker_events_tx.send(WorkerEvent::CitationIndexUpdated(
                CitationIndexPatch::DocUsages(vec![(doc_tag, set)]),
            ));
        }
        StoreWriteOp::UpdateMetadata { cite_key, patch } => {
            if let Ok(mut guard) = store.lock() {
                let _ = guard.update_metadata(&cite_key, &patch);
            }
        }
        StoreWriteOp::UpsertFavicon { domain, png_bytes } => {
            if let Ok(mut guard) = store.lock() {
                let _ = guard.upsert_domain_favicons(&[(domain, png_bytes)]);
            }
        }
        StoreWriteOp::Flush(done) => {
            let _ = done.send(());
        }
    }
}

pub(super) struct CitationBackendBundle {
    pub(super) citation_store: Arc<Mutex<CitationStore>>,
    pub(super) search_index: Arc<ArcSwap<CitationSearchIndex>>,
    pub(super) store_writer: StoreWriter,
    pub(super) favicon_handles: HashMap<String, image::Handle>,
    pub(super) firefox_watcher: Option<LocalBrowserWatcher>,
    pub(super) words_typed_today: u64,
}

type FirefoxWatcherBatch = (
    Vec<folio_cite::RawFirefoxBookmark>,
    Vec<folio_cite::RawHistoryEntry>,
    Vec<(String, Vec<u8>)>,
);

fn apply_firefox_watcher_batch(
    store_bg: &Arc<Mutex<CitationStore>>,
    worker_events_tx: &UnboundedSender<WorkerEvent>,
    batch: FirefoxWatcherBatch,
) {
    let (raw_bookmarks, raw_history, raw_favicons) = batch;
    let (all_entries, favicons_to_emit) = {
        let Ok(mut guard) = store_bg.lock() else {
            return;
        };
        let mut changed = false;
        if !raw_bookmarks.is_empty() && guard.upsert_firefox_bookmarks(&raw_bookmarks).is_ok() {
            changed = true;
        }
        if !raw_history.is_empty() && guard.upsert_history_entries(&raw_history).is_ok() {
            changed = true;
        }
        if !raw_favicons.is_empty() {
            let _ = guard.upsert_domain_favicons(&raw_favicons);
        }
        let entries = if changed {
            guard.list_all_with_usage().ok()
        } else {
            None
        };
        (entries, raw_favicons)
    };
    for (domain, bytes) in favicons_to_emit {
        let _ = worker_events_tx.send(WorkerEvent::FaviconReady { domain, bytes });
    }
    if let Some(all) = all_entries {
        let fresh = Arc::new(CitationSearchIndex::build(all));
        let _ = worker_events_tx.send(WorkerEvent::CitationIndexUpdated(
            CitationIndexPatch::Replace(fresh),
        ));
    }
}

pub(super) fn spawn_local_browser_watcher(
    watch_firefox: bool,
    watch_chrome: bool,
    citation_store: &Arc<Mutex<CitationStore>>,
    worker_events_tx: UnboundedSender<WorkerEvent>,
) -> Option<LocalBrowserWatcher> {
    let mut profiles = Vec::new();
    if watch_firefox {
        profiles.extend(
            discover_firefox_profiles()
                .into_iter()
                .map(LocalBrowserProfile::Firefox),
        );
    }
    if watch_chrome {
        profiles.extend(
            discover_chromium_profiles()
                .into_iter()
                .map(LocalBrowserProfile::Chromium),
        );
    }
    if profiles.is_empty() {
        return None;
    }
    let store_bg = Arc::clone(citation_store);
    Some(LocalBrowserWatcher::spawn_full(
        profiles,
        move |raw_bookmarks, raw_history, raw_favicons| {
            apply_firefox_watcher_batch(
                &store_bg,
                &worker_events_tx,
                (raw_bookmarks, raw_history, raw_favicons),
            );
        },
    ))
}

pub(super) struct BackgroundBootOptions<'a> {
    pub(super) citations_db_path: Option<&'a std::path::Path>,
    pub(super) spawn_local_firefox_watcher: bool,
    pub(super) spawn_local_chrome_watcher: bool,
    pub(super) load_firefox_sync_from_path: Option<&'a std::path::Path>,
    pub(super) load_atproto_from_path: Option<&'a std::path::Path>,
    pub(super) load_substack_from_path: Option<&'a std::path::Path>,
}

pub(super) struct BackgroundBootServices {
    pub(super) cite: CitationBackendBundle,
    pub(super) sync_creds: Option<FirefoxSyncCredentials>,
    pub(super) atproto_session: Option<folio_integrations::atproto::AtprotoAccountSession>,
    pub(super) substack_config: folio_integrations::substack::SubstackAccountConfig,
    pub(super) favicon_client: reqwest::Client,
}

pub(super) fn boot_background_services(
    opts: BackgroundBootOptions<'_>,
    worker_events_tx: UnboundedSender<WorkerEvent>,
) -> BackgroundBootServices {
    let cite = open_citation_backend(
        opts.citations_db_path,
        opts.spawn_local_firefox_watcher,
        opts.spawn_local_chrome_watcher,
        worker_events_tx,
    );
    let sync_creds = opts
        .load_firefox_sync_from_path
        .and_then(|p| FirefoxSyncCredentials::load(p).ok().flatten());
    let atproto_session = opts.load_atproto_from_path.and_then(|p| {
        folio_integrations::atproto::AtprotoAccountSession::load(p)
            .ok()
            .flatten()
    });
    let substack_config = opts
        .load_substack_from_path
        .and_then(|p| {
            folio_integrations::substack::SubstackAccountConfig::load(p)
                .ok()
                .flatten()
        })
        .unwrap_or_default();
    BackgroundBootServices {
        cite,
        sync_creds,
        atproto_session,
        substack_config,
        favicon_client: folio_cite::build_public_http_client(std::time::Duration::from_secs(10)),
    }
}

pub(super) fn open_citation_backend(
    citations_db_path: Option<&std::path::Path>,
    enable_firefox_watcher: bool,
    enable_chrome_watcher: bool,
    worker_events_tx: UnboundedSender<WorkerEvent>,
) -> CitationBackendBundle {
    let store = citations_db_path
        .and_then(|p| CitationStore::open(p).ok())
        .unwrap_or_else(|| {
            CitationStore::open_in_memory().expect("in-memory SQLite store must initialize")
        });
    let initial_entries = store.list_all_with_usage().unwrap_or_default();
    let words_typed_today = store.words_typed_today().unwrap_or(0);
    let citation_store = Arc::new(Mutex::new(store));
    let search_index = Arc::new(ArcSwap::from_pointee(CitationSearchIndex::build(
        initial_entries,
    )));
    let store_writer = spawn_store_writer(Arc::clone(&citation_store), worker_events_tx.clone());
    // Favicons are loaded lazily from SQLite in `queue_missing_favicons` strictly for domains
    // surfaced in the Library drawer, autocomplete popup, or citation hover card.
    let favicon_handles: HashMap<String, image::Handle> = HashMap::new();
    let firefox_watcher = spawn_local_browser_watcher(
        enable_firefox_watcher,
        enable_chrome_watcher,
        &citation_store,
        worker_events_tx,
    );
    CitationBackendBundle {
        citation_store,
        search_index,
        store_writer,
        favicon_handles,
        firefox_watcher,
        words_typed_today,
    }
}

/// Asynchronous fire-and-forget SQLite persistence operations executed off the UI thread so
/// typing, block creation, citation editing, and scrolling never lock SQLite on the UI thread.
pub(super) enum StoreWriteOp {
    AddWords(u64),
    InsertManualCitation(Box<BookmarkCitation>),
    RecordDocUsages {
        doc_tag: String,
        keys: Vec<String>,
    },
    UpdateMetadata {
        cite_key: String,
        patch: Box<MetadataUpdate>,
    },
    UpsertFavicon {
        domain: String,
        png_bytes: Vec<u8>,
    },
    Flush(Sender<()>),
}

#[cfg(not(target_arch = "wasm32"))]
fn run_store_writer_loop(
    rx: crossbeam_channel::Receiver<StoreWriteOp>,
    store: Arc<Mutex<CitationStore>>,
    worker_events_tx: UnboundedSender<WorkerEvent>,
) {
    while let Ok(first) = rx.recv() {
        let mut words_batch = 0u64;
        let mut manual_citations: Vec<Box<BookmarkCitation>> = Vec::new();
        let mut usage_batches: HashMap<String, Vec<String>> = HashMap::new();
        let mut meta_updates: Vec<(String, Box<MetadataUpdate>)> = Vec::new();
        let mut favicons: Vec<(String, Vec<u8>)> = Vec::new();
        let mut flush_waiters: Vec<Sender<()>> = Vec::new();

        let mut enqueue = |op: StoreWriteOp| match op {
            StoreWriteOp::AddWords(d) => words_batch = words_batch.saturating_add(d),
            StoreWriteOp::InsertManualCitation(rec) => manual_citations.push(rec),
            StoreWriteOp::RecordDocUsages { doc_tag, keys } => {
                usage_batches.insert(doc_tag, keys);
            }
            StoreWriteOp::UpdateMetadata { cite_key, patch } => {
                meta_updates.push((cite_key, patch));
            }
            StoreWriteOp::UpsertFavicon { domain, png_bytes } => {
                favicons.push((domain, png_bytes));
            }
            StoreWriteOp::Flush(done) => flush_waiters.push(done),
        };
        enqueue(first);
        while let Ok(more) = rx.try_recv() {
            enqueue(more);
        }

        if let Ok(mut guard) = store.lock() {
            if words_batch > 0 {
                let _ = guard.add_words_typed_today(words_batch);
            }
            for rec in manual_citations {
                let _ = guard.upsert_manual_citation(&rec);
            }
            if !favicons.is_empty() {
                let _ = guard.upsert_domain_favicons(&favicons);
            }
            for (cite_key, patch) in meta_updates {
                let _ = guard.update_metadata(&cite_key, &patch);
            }
            for (doc_tag, keys) in &usage_batches {
                let _ = guard.record_document_citations(doc_tag, keys);
            }
        }

        if !usage_batches.is_empty() {
            let batches: Vec<(String, HashSet<String>)> = usage_batches
                .into_iter()
                .map(|(doc_tag, keys)| (doc_tag, keys.into_iter().collect()))
                .collect();
            let _ = worker_events_tx.send(WorkerEvent::CitationIndexUpdated(
                CitationIndexPatch::DocUsages(batches),
            ));
        }

        for waiter in flush_waiters {
            let _ = waiter.send(());
        }
    }
}

pub(super) fn spawn_store_writer(
    store: Arc<Mutex<CitationStore>>,
    worker_events_tx: UnboundedSender<WorkerEvent>,
) -> StoreWriter {
    #[cfg(target_arch = "wasm32")]
    {
        StoreWriter {
            store,
            worker_events_tx,
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let (tx, rx) = unbounded::<StoreWriteOp>();
        let _ = thread::Builder::new()
            .name("folio-store-writer".into())
            .spawn(move || run_store_writer_loop(rx, store, worker_events_tx));
        StoreWriter { tx }
    }
}

async fn load_or_fetch_favicon(
    client: reqwest::Client,
    store: Option<Arc<Mutex<CitationStore>>>,
    dom: String,
) -> (String, Option<Vec<u8>>) {
    if let Some(store) = store {
        let dom_for_db = dom.clone();
        let cached = crate::platform::run_blocking(move || {
            store
                .lock()
                .ok()
                .and_then(|g| g.load_favicons_for_domains(&[dom_for_db]).ok())
                .and_then(|map| map.into_values().next())
        })
        .await
        .flatten();
        if let Some(png) = cached {
            return (dom, Some(png));
        }
    }
    let png = fetch_domain_favicon(&client, &dom).await.ok().flatten();
    (dom, png)
}

pub(super) fn apply_doc_usage_batches(
    current: &CitationSearchIndex,
    batches: &[(String, HashSet<String>)],
) -> CitationSearchIndex {
    current.with_updated_doc_usages_batch(batches)
}

fn collect_autocomplete_hits(
    snap: &CitationSearchIndex,
    query: &str,
) -> (
    Option<ManualAutocompleteEntry>,
    Vec<SearchHit>,
    bool,
    Vec<String>,
) {
    let mut domains = Vec::new();
    let Some(parsed) = parse_manual_citation_url(query) else {
        let hits = snap.search(query, 6);
        domains.extend(hits.iter().map(|h| h.domain.clone()));
        return (None, hits, false, domains);
    };
    domains.push(parsed.domain.clone());
    if let Some(exact_hit) = snap.hit_by_url(&parsed.url) {
        let mut combined = Vec::with_capacity(6);
        let exact_key = exact_hit.cite_key.clone();
        combined.push(exact_hit);
        for h in snap.search(&parsed.domain, 5) {
            if h.cite_key != exact_key && combined.len() < 5 {
                combined.push(h);
            }
        }
        domains.extend(combined.iter().map(|h| h.domain.clone()));
        return (None, combined, true, domains);
    }
    let preview = snap.build_manual_record(&parsed);
    let related = snap.search(&parsed.domain, 4);
    domains.extend(related.iter().map(|h| h.domain.clone()));
    let manual = ManualAutocompleteEntry {
        link: parsed,
        preview_cite_key: preview.cite_key,
    };
    (Some(manual), related, false, domains)
}

impl FolioApp {
    pub(super) fn open_or_update_citation_autocomplete(
        &mut self,
        pane_id: PaneId,
        trigger: AutocompleteTrigger,
        caret_rect: Rect,
    ) -> Task<Message> {
        let AutocompleteTrigger::Citation { ref query, .. } = trigger else {
            return Task::none();
        };
        if self.overlay.is_window_modal()
            || self.input.focused_editor_pane.load(Ordering::Acquire) == 0
        {
            self.overlay.close_autocomplete();
            return Task::none();
        }
        let snap = self.citations_ui.search_index.load();
        let (manual_link, hits, exact_url_match, domains) = collect_autocomplete_hits(&snap, query);
        self.open_overlay(ActiveOverlay::Autocomplete(Box::new(AutocompleteState {
            pane_id,
            trigger,
            caret_rect,
            payload: AutocompletePayload::Citation {
                manual_link,
                hits,
                exact_url_match,
            },
            selected: 0,
        })));
        self.queue_missing_favicons(domains)
    }

    pub(super) fn accept_autocomplete(&mut self, item_idx: usize) -> Task<Message> {
        let ac = match std::mem::take(&mut self.overlay) {
            ActiveOverlay::Autocomplete(ac) => *ac,
            other => {
                self.overlay = other;
                return Task::none();
            }
        };
        if matches!(ac.payload, AutocompletePayload::Script { .. }) {
            return self.accept_script_autocomplete(ac, item_idx);
        }
        if matches!(ac.payload, AutocompletePayload::BlockTypes { .. }) {
            return self.accept_slash_autocomplete(ac, item_idx);
        }
        let AutocompletePayload::Citation {
            manual_link,
            hits,
            ..
        } = ac.payload
        else {
            return Task::none();
        };

        let mut added_domain: Option<String> = None;
        let mut enrich_doi: Option<String> = None;
        let mut force_enrich = false;

        let manual_offset = usize::from(manual_link.is_some());
        let cite_key = if let Some(ref manual) = manual_link
            && item_idx == 0
        {
            let snap = self.citations_ui.search_index.load();
            if let Some(existing) = snap.get_by_url(&manual.link.url) {
                existing.cite_key.clone()
            } else {
                let record = snap.build_manual_record(&manual.link);
                let key = record.cite_key.clone();
                enrich_doi = record.doi.clone();
                added_domain = Some(manual.link.domain.clone());
                force_enrich = true;

                self.citations_ui.search_index
                    .rcu(|current| current.with_added_entry(record.clone()));
                let _ = self
                    .citations_ui
                    .store_writer
                    .send(StoreWriteOp::InsertManualCitation(Box::new(record)));
                self.status_toast = format!("Added & cited @{key} (fetching metadata...)");
                key
            }
        } else {
            let hit_idx = item_idx.saturating_sub(manual_offset);
            let Some(hit) = hits.get(hit_idx) else {
                return Task::none();
            };
            hit.cite_key.clone()
        };

        let Some(tab_entry) = self.workspace.active_tab_of(ac.pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
            return Task::none();
        };

        let replacement = format!("[@{cite_key}]");
        let doc_handle = tab.doc.clone();
        doc_handle.edit(EditOrigin::User, |doc| {
            replace_autocomplete_trigger_text(doc, tab, &ac.trigger, &replacement);
        });

        self.mark_document_dirty(tab_entry.doc_id);
        let mut tasks = Vec::new();
        if force_enrich {
            tasks.push(self.spawn_enrichment(&cite_key, enrich_doi));
        } else {
            tasks.push(self.maybe_enrich_on_first_cite(&cite_key));
        }
        if let Some(domain) = added_domain {
            tasks.push(self.queue_missing_favicons(vec![domain]));
            if self.is_right_drawer_open(RightDrawer::AllBookmarks) {
                tasks.push(self.refresh_bookmarks_drawer_cache());
            }
        }
        Task::batch(tasks)
    }

    pub(super) fn insert_citation_at_active_cursor(&mut self, cite_key: &str) -> Task<Message> {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_entry) = self.workspace.active_tab_of(pane_id).cloned() else {
            return Task::none();
        };
        let Some(tab) = self.tab_models.get_mut(&tab_entry.tab_id) else {
            return Task::none();
        };

        let insertion = format!("[@{cite_key}]");
        let doc_handle = tab.doc.clone();
        doc_handle.edit(EditOrigin::User, |doc| {
            tab.session.insert_text(doc, &insertion);
        });
        self.mark_document_dirty(tab_entry.doc_id);
        self.maybe_enrich_on_first_cite(cite_key)
    }

    fn maybe_enrich_on_first_cite(&mut self, cite_key: &str) -> Task<Message> {
        let needs_enrich = self
            .citations_ui
            .search_index
            .load()
            .get_by_key(cite_key)
            .is_some_and(|c| !c.enriched);
        if needs_enrich {
            self.spawn_enrichment(cite_key, None)
        } else {
            Task::none()
        }
    }

    pub(super) fn spawn_cloud_sync(&mut self) -> Task<Message> {
        if !self.settings.integrations.firefox_sync_enabled
            || self.citations_ui.cloud_sync.in_flight
        {
            return Task::none();
        }
        let Some(mut creds) = self.citations_ui.cloud_sync.creds.clone() else {
            return Task::none();
        };
        self.citations_ui.cloud_sync.in_flight = true;
        let client = folio_integrations::build_no_redirect_http_client(
            std::time::Duration::from_secs(15),
            creds.endpoints.endpoint_policy,
        );
        Task::perform(
            async move {
                match sync_cloud_collections(&client, &mut creds).await {
                    Ok(batch) => Ok((creds, batch)),
                    Err(e) => Err(e.to_string()),
                }
            },
            Message::CloudSyncFinished,
        )
    }

    pub(super) fn queue_missing_favicons(&mut self, domains: Vec<String>) -> Task<Message> {
        let mut candidates = Vec::new();
        let mut seen = HashSet::new();
        for raw_dom in domains {
            let dom = normalize_domain(&raw_dom);
            if dom.is_empty()
                || self.citations_ui.favicon_handles.contains_key(&dom)
                || self.citations_ui.favicon_fetching.contains(&dom)
                || self.citations_ui.favicon_missing.contains(&dom)
                || !seen.insert(dom.clone())
            {
                continue;
            }
            candidates.push(dom);
        }
        if candidates.is_empty() {
            return Task::none();
        }

        // Fast non-blocking SQLite lookup for surfaced domains: if SQLite is uncontended, warm
        // cached handles immediately with zero network traffic; if busy, fall back off-thread.
        let cached_from_db = self
            .citations_ui
            .store
            .try_lock()
            .ok()
            .map(|guard| guard.load_favicons_for_domains(&candidates).unwrap_or_default());
        let checked_sqlite = cached_from_db.is_some();
        if let Some(cached) = cached_from_db {
            for (dom, bytes) in cached {
                self.citations_ui
                    .insert_favicon_handle(dom, image::Handle::from_bytes(bytes));
            }
        }

        let mut tasks = Vec::new();
        for dom in candidates {
            if tasks.len() >= 12 {
                break;
            }
            if self.citations_ui.favicon_handles.contains_key(&dom) {
                continue;
            }
            self.citations_ui.favicon_fetching.insert(dom.clone());
            let client = self.citations_ui.favicon_client.clone();
            let store = (!checked_sqlite).then(|| Arc::clone(&self.citations_ui.store));
            tasks.push(Task::perform(
                load_or_fetch_favicon(client, store, dom),
                |(dom, png)| Message::FaviconFetched(dom, png),
            ));
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    pub(super) fn refresh_bookmarks_drawer_cache(&mut self) -> Task<Message> {
        let snap = self.citations_ui.search_index.load();
        let hits = snap.search_filtered(
            &self.citations_ui.bookmarks_query,
            self.citations_ui.library_filter,
            (self.citations_ui.bookmarks_page + 1) * BOOKMARKS_PAGE_SIZE,
        );
        let start = self.citations_ui.bookmarks_page * BOOKMARKS_PAGE_SIZE;
        let page_hits: Vec<SearchHit> = hits
            .into_iter()
            .skip(start)
            .take(BOOKMARKS_PAGE_SIZE)
            .collect();
        let domains: Vec<String> = page_hits.iter().map(|h| h.domain.clone()).collect();
        self.citations_ui.bookmarks_page_hits = page_hits;
        self.queue_missing_favicons(domains)
    }

    pub(super) fn view_domain_icon(&self, domain: &str) -> Element<'_, Message> {
        let p = self.settings.theme.palette();
        if let Some(handle) = self.citations_ui.favicon_handles.get(domain) {
            return container(
                image(handle.clone())
                    .width(Length::Fixed(16.0))
                    .height(Length::Fixed(16.0)),
            )
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .center_x(Length::Fixed(18.0))
            .center_y(Length::Fixed(18.0))
            .into();
        }
        let initial = domain
            .chars()
            .find(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase().to_string())
            .unwrap_or_else(|| "·".into());
        let hash: u32 = domain.bytes().fold(2166136261u32, |acc, b| {
            acc.wrapping_mul(16777619) ^ u32::from(b)
        });
        let palette_tints = [
            [0.24, 0.45, 0.78, 0.16],
            [0.18, 0.56, 0.44, 0.16],
            [0.68, 0.42, 0.18, 0.16],
            [0.54, 0.34, 0.72, 0.16],
            [0.64, 0.28, 0.36, 0.16],
        ];
        let tint = palette_tints[(hash as usize) % palette_tints.len()];
        container(text(initial).size(10.0).color(rgba(p.ink)))
            .width(Length::Fixed(18.0))
            .height(Length::Fixed(18.0))
            .center_x(Length::Fixed(18.0))
            .center_y(Length::Fixed(18.0))
            .style(move |_| container::Style {
                background: Some(Background::Color(rgba(tint))),
                border: Border {
                    color: rgba(p.border),
                    width: 0.75,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            })
            .into()
    }

    pub(super) fn spawn_enrichment(
        &mut self,
        cite_key: &str,
        doi_override: Option<String>,
    ) -> Task<Message> {
        let info = self
            .citations_ui
            .search_index
            .load()
            .get_by_key(cite_key)
            .map(|c| (c.url.clone(), c.doi.clone()));
        let Some((url, stored_doi)) = info else {
            return Task::none();
        };
        let effective_doi = doi_override.or(stored_doi);
        let client = self.citations_ui.favicon_client.clone();
        let key_owned = cite_key.to_owned();
        self.status_toast = format!("Enriching metadata for @{cite_key}...");
        Task::perform(
            async move {
                let res = fetch_citation_metadata(&client, &url, effective_doi.as_deref())
                    .await
                    .map_err(|e| e.to_string());
                (key_owned, res)
            },
            |(cite_key, result)| Message::EnrichmentFinished { cite_key, result },
        )
    }

    /// Registers `doc_id`'s usage tag and per-document citation config with `CitationWorker`.
    pub(super) fn register_doc_citation_meta(&self, doc_id: DocId) {
        let Some(open) = self.documents.get(&doc_id) else {
            return;
        };
        if let Ok(mut tags) = self.services.doc_usage_tags.write() {
            tags.insert(doc_id.0, open.usage_tag());
        }
        self.services.citation_worker.set_doc_config(
            doc_id.0,
            CitationDocConfig {
                style: open.citation_style,
                placement: open.placement,
            },
        );
    }

    /// Synchronous lock-free citation flush used ONLY right before explicit Save/Export writes
    /// so the written file always reflects the latest edits and managed bibliography blocks.
    pub(super) fn ensure_citations_formatted_sync(&mut self, doc_id: DocId) {
        let Some((doc_handle, cfg)) = self.documents.get(&doc_id).map(|open| {
            (
                open.doc.clone(),
                CitationDocConfig {
                    style: open.citation_style,
                    placement: open.placement,
                },
            )
        }) else {
            return;
        };
        let _ = self
            .services
            .citation_worker
            .flush_sync(doc_id.0, &doc_handle, cfg);
        let (words, paragraphs, block_count) = doc_handle.read(|buf| {
            (
                buf.total_words(),
                buf.non_empty_block_count(),
                buf.block_count(),
            )
        });
        if let Some(open) = self.documents.get_mut(&doc_id) {
            open.word_count = words;
            open.paragraph_count = paragraphs;
        }
        self.clamp_tab_models_for_doc(doc_id, block_count);
    }

    pub(super) fn clamp_tab_models_for_doc(&mut self, doc_id: DocId, block_count_after: usize) {
        for tab in self.tab_models.values_mut() {
            if tab.doc_id != doc_id.0 {
                continue;
            }
            let doc_handle = tab.doc.clone();
            doc_handle.read(|buf| {
                tab.session.cursor = buf.clamp_pos(tab.session.cursor);
                if let Some(mark) = tab.session.mark {
                    tab.session.mark = Some(buf.clamp_pos(mark));
                }
                if let Some(ref mut isearch) = tab.session.isearch {
                    isearch.origin_cursor = buf.clamp_pos(isearch.origin_cursor);
                }
                tab.selected_blocks.retain(|&idx| idx < buf.block_count());
                if tab.hovered_block.is_some_and(|(i, _)| i >= buf.block_count()) {
                    tab.hovered_block = None;
                }
            });
        }
        if let Some((_, hb)) = self.hover.block
            && hb.rect.block_idx >= block_count_after
        {
            self.hover.block = None;
        }
        if self.overlay.is_autocomplete()
            && self.active_doc_id() == Some(doc_id)
            && let Some(tab) = self.active_tab_model()
        {
            let doc_handle = tab.doc.clone();
            let cur = tab.session.cursor;
            if doc_handle.read(|buf| crate::doc_widget::check_trigger(buf, cur).is_none()) {
                self.overlay.close_autocomplete();
            }
        }
    }

    pub(super) fn suggest_for_word(&self, word: &str, max_results: usize) -> Vec<String> {
        let personal = self.services.spell_worker.personal();
        let ignore = self.services.spell_worker.session_ignore();
        let authors = self.services.spell_worker.cited_authors();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        self.services.spell_dict.suggest(word, max_results, &ctx)
    }

    pub(super) fn lookup_context_spell_hit(
        &self,
        pane_id: PaneId,
        click_pos: DocPos,
    ) -> Option<ContextSpellHit> {
        if !self.settings.spellcheck_enabled {
            return None;
        }
        let tab_entry = self.workspace.active_tab_of(pane_id)?;
        let tab = self.tab_models.get(&tab_entry.tab_id)?;
        let block_gen = tab.doc.read(|doc| {
            (click_pos.block < doc.block_count()).then(|| doc.block(click_pos.block).generation)
        })?;
        let epoch = self.services.spell_worker.dict_epoch();
        let spans = self.services.spell_cache.block_spans(block_gen, epoch)?;
        let hit = spans.iter().find(|s| {
            s.raw_range.start <= click_pos.offset && click_pos.offset <= s.raw_range.end
        })?;
        let suggestions = match hit.kind {
            SpellIssueKind::Spelling => self.suggest_for_word(&hit.word, 5),
            SpellIssueKind::ScriptLint(_) => hit.quick_fix.clone().into_iter().collect(),
        };
        Some(ContextSpellHit {
            block: click_pos.block,
            raw_range: hit.raw_range.clone(),
            word: hit.word.clone(),
            kind: hit.kind,
            suggestions,
        })
    }

    /// Precomputes and caches up to 3 FST suggestions for the currently focused spelling issue
    /// keyed by `(word, dict_epoch)` so `view_focused_spelling_section` never runs FST search.
    pub(super) fn refresh_focused_spell_suggestions(&mut self) {
        if !self.settings.spellcheck_enabled {
            self.spelling.cached_suggestions = None;
            return;
        }
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.spelling.cached_suggestions = None;
            return;
        }
        let idx = self
            .spelling
            .focused_issue_idx
            .filter(|&i| i < issues.len())
            .unwrap_or(0);
        let focused = &issues[idx];
        if focused.kind != SpellIssueKind::Spelling {
            self.spelling.cached_suggestions = None;
            return;
        }
        let epoch = self.services.spell_worker.dict_epoch();
        if self
            .spelling
            .cached_suggestions
            .as_ref()
            .is_some_and(|(w, e, _)| w == &focused.word && *e == epoch)
        {
            return;
        }
        let suggestions = self.suggest_for_word(&focused.word, 3);
        self.spelling.cached_suggestions = Some((focused.word.clone(), epoch, suggestions));
    }

    pub(super) fn reconcile_focused_spell_issue(&mut self) {
        let issues = self.services.spell_cache.doc_issues();
        if issues.is_empty() {
            self.spelling.focused_issue_idx = None;
            self.spelling.focused_issue = None;
            self.spelling.cached_suggestions = None;
            return;
        }
        if let Some(idx) = self.spelling.focused_issue_idx {
            let clamped = idx.min(issues.len() - 1);
            self.spelling.focused_issue_idx = Some(clamped);
            if self.spelling.focused_issue.is_some() {
                let it = &issues[clamped];
                self.spelling.focused_issue = Some((it.block, it.raw_range.clone()));
            }
        }
        if self.is_left_drawer_open(super::LeftDrawer::Spelling) {
            self.refresh_focused_spell_suggestions();
        }
    }

    pub(super) fn focus_spelling_issue(&mut self, idx: usize) -> Task<Message> {
        let issues = self.services.spell_cache.doc_issues();
        if idx >= issues.len() {
            return Task::none();
        }
        let issue = issues[idx].clone();
        self.dismiss_pane_popups();
        self.spelling.focused_issue_idx = Some(idx);
        self.spelling.focused_issue = Some((issue.block, issue.raw_range.clone()));
        self.refresh_focused_spell_suggestions();

        self.navigate_active_tab_to_block(issue.block, issue.raw_range.end, true, |doc, blk, vh| {
            (blk < doc.block_count()).then(|| doc.block_y_offset(blk) - vh * 0.28)
        });

        Task::none()
    }
}
