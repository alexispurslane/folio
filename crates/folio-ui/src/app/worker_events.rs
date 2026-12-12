//! Typed push notifications from background workers and off-thread render hooks into Iced.
//!
//! Replaces `ConvergenceTick` 30 ms / 75 ms timer polling with a single event-driven
//! `tokio::sync::mpsc::unbounded_channel` bridged into `FolioApp::subscription()` via
//! `Subscription::run_with` and burst coalescing.

use super::Message;
use crate::doc_widget::FrameGeometryUpdate;
use folio_cite::CitationSearchIndex;
use iced::futures::stream::{self, Stream};
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

static NEXT_WORKER_STREAM_ID: AtomicU64 = AtomicU64::new(1);

/// Typed patch applied by `FolioApp::update` to `citations_ui.search_index`.
#[derive(Debug, Clone)]
pub enum CitationIndexPatch {
    Replace(Arc<CitationSearchIndex>),
    DocUsages(Vec<(String, HashSet<String>)>),
}

impl PartialEq for CitationIndexPatch {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Replace(a), Self::Replace(b)) => Arc::ptr_eq(a, b),
            (Self::DocUsages(a), Self::DocUsages(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for CitationIndexPatch {}

/// Typed push notification emitted by background workers and render hooks to wake `FolioApp::update`.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerEvent {
    WritebackReady,
    CitationsUpdated { doc_id: u64, labels_changed: bool },
    CitationIndexUpdated(CitationIndexPatch),
    SpellUpdated { doc_id: u64, revision: u64 },
    ScriptIndexUpdated { doc_id: u64, revision: u64 },
    ScreenplayPageBreaksUpdated {
        doc_id: u64,
        doc_version: u64,
        paper_size: folio_typo::PaperSize,
        map: Arc<folio_typo::ScreenplayPageBreakMap>,
    },
    SearchUpdated { revision: u64 },
    FaviconReady { domain: String, bytes: Vec<u8> },
    FrameGeometryReady(Box<FrameGeometryUpdate>),
    PaneViewportSized { tab_id: u64, width: f32, height: f32 },
}

/// Cloneable, `Hash`-stable handle to one `FolioApp`'s `WorkerEvent` receiver.
///
/// `Hash` hashes only the instance-unique `id` so Iced's `Subscription::run_with` keeps one
/// stable stream alive for the lifetime of the `FolioApp` instance.
#[derive(Clone)]
pub struct WorkerEventStreamHandle {
    id: u64,
    rx: Arc<Mutex<Option<UnboundedReceiver<WorkerEvent>>>>,
}

impl Hash for WorkerEventStreamHandle {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl WorkerEventStreamHandle {
    /// Non-blocking drain of all queued `WorkerEvent`s, coalesced for deterministic headless tests.
    ///
    /// Releases the receiver mutex before returning so callers can safely dispatch `FolioApp::update`.
    pub fn try_drain_coalesced(&self) -> Vec<WorkerEvent> {
        let mut raw = Vec::new();
        if let Ok(mut guard) = self.rx.lock()
            && let Some(rx) = guard.as_mut()
        {
            while let Ok(ev) = rx.try_recv() {
                raw.push(ev);
            }
        }
        coalesce_worker_events(raw)
    }

    /// Returns `true` when at least one `WorkerEvent` is currently queued in the receiver.
    pub fn has_pending_events(&self) -> bool {
        self.rx
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|rx| !rx.is_empty()))
            .unwrap_or(false)
    }

    fn take_receiver(&self) -> Option<UnboundedReceiver<WorkerEvent>> {
        self.rx.lock().ok().and_then(|mut guard| guard.take())
    }
}

/// Creates a paired `(UnboundedSender<WorkerEvent>, WorkerEventStreamHandle)` with a unique stream ID.
pub fn channel() -> (UnboundedSender<WorkerEvent>, WorkerEventStreamHandle) {
    let (tx, rx) = mpsc::unbounded_channel();
    let id = NEXT_WORKER_STREAM_ID.fetch_add(1, Ordering::Relaxed);
    let handle = WorkerEventStreamHandle {
        id,
        rx: Arc::new(Mutex::new(Some(rx))),
    };
    (tx, handle)
}

fn merge_doc_usage_batches(
    existing: &mut Vec<(String, HashSet<String>)>,
    incoming: Vec<(String, HashSet<String>)>,
) {
    for (doc_tag, keys) in incoming {
        if let Some((_, existing_keys)) = existing.iter_mut().find(|(tag, _)| *tag == doc_tag) {
            *existing_keys = keys;
        } else {
            existing.push((doc_tag, keys));
        }
    }
}

fn coalesce_keyed_event<K: Eq + Hash>(
    out: &mut Vec<Option<WorkerEvent>>,
    map: &mut HashMap<K, usize>,
    key: K,
    event: WorkerEvent,
) {
    if let Some(&idx) = map.get(&key) {
        out[idx] = Some(event);
    } else {
        map.insert(key, out.len());
        out.push(Some(event));
    }
}

fn coalesce_citation_index_event(
    out: &mut Vec<Option<WorkerEvent>>,
    replace_idx: &mut Option<usize>,
    usages_idx: &mut Option<usize>,
    patch: CitationIndexPatch,
) {
    match patch {
        CitationIndexPatch::Replace(fresh) => {
            if let Some(old_usages) = usages_idx.take() {
                out[old_usages] = None;
            }
            if let Some(old_replace) = *replace_idx {
                out[old_replace] = Some(WorkerEvent::CitationIndexUpdated(
                    CitationIndexPatch::Replace(fresh),
                ));
            } else {
                *replace_idx = Some(out.len());
                out.push(Some(WorkerEvent::CitationIndexUpdated(
                    CitationIndexPatch::Replace(fresh),
                )));
            }
        }
        CitationIndexPatch::DocUsages(batches) => {
            if let Some(idx) = *usages_idx {
                if let Some(WorkerEvent::CitationIndexUpdated(CitationIndexPatch::DocUsages(
                    existing,
                ))) = &mut out[idx]
                {
                    merge_doc_usage_batches(existing, batches);
                }
            } else {
                let mut merged = Vec::with_capacity(batches.len());
                merge_doc_usage_batches(&mut merged, batches);
                *usages_idx = Some(out.len());
                out.push(Some(WorkerEvent::CitationIndexUpdated(
                    CitationIndexPatch::DocUsages(merged),
                )));
            }
        }
    }
}

/// Coalesces a burst of `WorkerEvent`s so rapid worker publishes do not flood `FolioApp::update`.
///
/// - Collapses multiple `WritebackReady` into one.
/// - Keeps the latest `revision` per `doc_id` for `SpellUpdated` and `ScriptIndexUpdated`.
/// - Keeps the latest `revision` for `SearchUpdated`.
/// - Merges `CitationsUpdated` per `doc_id` by OR-ing `labels_changed`.
/// - Coalesces `CitationIndexUpdated`: `Replace` supersedes any earlier `Replace` or `DocUsages`,
///   consecutive `DocUsages` merge by keeping the latest keys per `doc_tag`, and `DocUsages`
///   arriving after `Replace` stays ordered after `Replace`.
/// - Keeps the latest `FrameGeometryReady` per `tab_id`.
/// - Keeps the latest `PaneViewportSized` per `tab_id`.
/// - Keeps every distinct `domain` for `FaviconReady` (retaining the latest `bytes` on collision).
pub fn coalesce_worker_events(events: Vec<WorkerEvent>) -> Vec<WorkerEvent> {
    let mut out: Vec<Option<WorkerEvent>> = Vec::with_capacity(events.len());
    let mut writeback_idx: Option<usize> = None;
    let mut search_idx: Option<usize> = None;
    let mut frame_geom_idx: HashMap<u64, usize> = HashMap::new();
    let mut viewport_sized_idx: HashMap<u64, usize> = HashMap::new();
    let mut spell_idx: HashMap<u64, usize> = HashMap::new();
    let mut script_idx: HashMap<u64, usize> = HashMap::new();
    let mut script_pages_idx: HashMap<u64, usize> = HashMap::new();
    let mut cite_idx: HashMap<u64, usize> = HashMap::new();
    let mut favicon_idx: HashMap<String, usize> = HashMap::new();
    let mut cite_index_replace_idx: Option<usize> = None;
    let mut cite_index_usages_idx: Option<usize> = None;

    for ev in events {
        match ev {
            WorkerEvent::WritebackReady => {
                if writeback_idx.is_none() {
                    writeback_idx = Some(out.len());
                    out.push(Some(WorkerEvent::WritebackReady));
                }
            }
            WorkerEvent::CitationsUpdated {
                doc_id,
                labels_changed,
            } => {
                if let Some(&idx) = cite_idx.get(&doc_id) {
                    if let Some(WorkerEvent::CitationsUpdated {
                        labels_changed: existing,
                        ..
                    }) = &mut out[idx]
                    {
                        *existing |= labels_changed;
                    }
                } else {
                    cite_idx.insert(doc_id, out.len());
                    out.push(Some(WorkerEvent::CitationsUpdated {
                        doc_id,
                        labels_changed,
                    }));
                }
            }
            WorkerEvent::CitationIndexUpdated(patch) => {
                coalesce_citation_index_event(
                    &mut out,
                    &mut cite_index_replace_idx,
                    &mut cite_index_usages_idx,
                    patch,
                );
            }
            WorkerEvent::SpellUpdated { doc_id, revision } => {
                coalesce_keyed_event(
                    &mut out,
                    &mut spell_idx,
                    doc_id,
                    WorkerEvent::SpellUpdated { doc_id, revision },
                );
            }
            WorkerEvent::ScriptIndexUpdated { doc_id, revision } => {
                coalesce_keyed_event(
                    &mut out,
                    &mut script_idx,
                    doc_id,
                    WorkerEvent::ScriptIndexUpdated { doc_id, revision },
                );
            }
            WorkerEvent::ScreenplayPageBreaksUpdated {
                doc_id,
                doc_version,
                paper_size,
                map,
            } => {
                coalesce_keyed_event(
                    &mut out,
                    &mut script_pages_idx,
                    doc_id,
                    WorkerEvent::ScreenplayPageBreaksUpdated {
                        doc_id,
                        doc_version,
                        paper_size,
                        map,
                    },
                );
            }
            WorkerEvent::SearchUpdated { revision } => {
                if let Some(idx) = search_idx {
                    out[idx] = Some(WorkerEvent::SearchUpdated { revision });
                } else {
                    search_idx = Some(out.len());
                    out.push(Some(WorkerEvent::SearchUpdated { revision }));
                }
            }
            WorkerEvent::FaviconReady { domain, bytes } => {
                let key = domain.clone();
                coalesce_keyed_event(
                    &mut out,
                    &mut favicon_idx,
                    key,
                    WorkerEvent::FaviconReady { domain, bytes },
                );
            }
            WorkerEvent::FrameGeometryReady(geom) => {
                let tab_id = geom.tab_id;
                coalesce_keyed_event(
                    &mut out,
                    &mut frame_geom_idx,
                    tab_id,
                    WorkerEvent::FrameGeometryReady(geom),
                );
            }
            WorkerEvent::PaneViewportSized {
                tab_id,
                width,
                height,
            } => {
                coalesce_keyed_event(
                    &mut out,
                    &mut viewport_sized_idx,
                    tab_id,
                    WorkerEvent::PaneViewportSized {
                        tab_id,
                        width,
                        height,
                    },
                );
            }
        }
    }

    out.into_iter().flatten().collect()
}

/// Builds the Iced `Subscription::run_with` stream that awaits `WorkerEvent`s, drains any
/// immediately ready burst, coalesces duplicates, and yields each event as `Message::Worker`.
pub fn worker_event_stream(
    handle: &WorkerEventStreamHandle,
) -> impl Stream<Item = Message> + use<> {
    let rx = handle.take_receiver();
    stream::unfold(
        (rx, VecDeque::<WorkerEvent>::new()),
        |(maybe_rx, mut pending)| async move {
            if let Some(ev) = pending.pop_front() {
                return Some((Message::Worker(ev), (maybe_rx, pending)));
            }
            let mut rx = maybe_rx?;
            let first = rx.recv().await?;
            let mut batch = vec![first];
            while let Ok(ev) = rx.try_recv() {
                batch.push(ev);
            }
            pending.extend(coalesce_worker_events(batch));
            let next = pending.pop_front()?;
            Some((Message::Worker(next), (Some(rx), pending)))
        },
    )
}
