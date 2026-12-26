//! Typed push notifications from background workers and off-thread render hooks into Iced.
//!
//! Replaces `ConvergenceTick` 30 ms / 75 ms timer polling with a single event-driven
//! `tokio::sync::mpsc::unbounded_channel` bridged into `FolioApp::subscription()` via
//! `Subscription::run_with` and burst coalescing.

use super::Message;
use crate::doc_widget::FrameGeometryUpdate;
use crate::file_sync_worker::{ExternalDiskConflictEvent, FileSyncWorker};
use crate::transclusion_worker::TransclusionWorker;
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

/// Wrapper carrying a single-use off-thread loaded document payload across `WorkerEvent`.
#[derive(Clone)]
pub struct LoadedFilePayload(
    pub(super) Arc<Mutex<Option<Result<super::document_ops::AsyncLoadedDocument, String>>>>,
);

impl std::fmt::Debug for LoadedFilePayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedFilePayload").finish_non_exhaustive()
    }
}

impl PartialEq for LoadedFilePayload {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Typed push notification emitted by background workers and render hooks to wake `FolioApp::update`.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerEvent {
    WritebackReady,
    CitationsUpdated { doc_id: u64, labels_changed: bool },
    CitationIndexUpdated(CitationIndexPatch),
    SpellUpdated { doc_id: u64, revision: u64 },
    SpellFixAllProgress {
        job_id: u64,
        completed: usize,
        total: usize,
    },
    SpellFixAllReady {
        job_id: u64,
        doc_id: u64,
        doc_version: u64,
        replacements: Vec<folio_spell::SpellFixAllReplacement>,
    },
    EntityIndexUpdated { doc_id: u64, revision: u64 },
    ScreenplayPageBreaksUpdated {
        doc_id: u64,
        doc_version: u64,
        paper_size: folio_typo::PaperSize,
        map: Arc<folio_typo::ScreenplayPageBreakMap>,
    },
    SearchUpdated { revision: u64 },
    FaviconReady { domain: String, bytes: Vec<u8> },
    ImageLoaded {
        key: String,
        loaded: Option<(std::path::PathBuf, u32, u32)>,
    },
    VideoPosterReady {
        key: String,
        loaded: Option<Box<crate::video_player::LoadedVideo>>,
    },
    FocusFilterTurnsReady {
        seq: u64,
        doc_id: u64,
        doc_version: u64,
        mask_bits: u32,
        turns: Arc<[usize]>,
    },
    DocumentLoaded {
        pane_id: u64,
        path: std::path::PathBuf,
        payload: LoadedFilePayload,
    },
    FrameGeometryReady(Box<FrameGeometryUpdate>),
    PaneViewportSized { tab_id: u64, width: f32, height: f32 },
    AutosaveCompleted {
        job_id: u64,
        doc_id: u64,
        doc_version: u64,
        ok: bool,
        completed_at_ms: u64,
    },
    SystemFontsReady,
    ExternalDiskConflict(Box<ExternalDiskConflictEvent>),
    PlatformSurroundingEditsReady,
    PlatformBackPressed,
    PlatformUndo,
    PlatformRedo,
    PlatformSafeInsetsChanged(crate::platform::SafeInsets),
    PlatformSystemAppearanceChanged(crate::theme::SystemAppearance),
    PlatformClipboardMetaChanged {
        has_text: bool,
        external_changed: bool,
    },
    PlatformOAuthCallback(String),
    PlatformOAuthAuthSheetCancelled,
    PlatformLifecycleSuspended,
    PlatformHostSaveCompleted {
        doc_id: u64,
        doc_version: u64,
        outcome: crate::platform::HostSaveOutcome,
    },
    ExternalBytesOpened {
        name: String,
        bytes: Vec<u8>,
        host_uri: Option<crate::platform::HostDocumentUri>,
    },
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

#[derive(Default)]
struct CoalesceSlots {
    out: Vec<Option<WorkerEvent>>,
    writeback_idx: Option<usize>,
    search_idx: Option<usize>,
    frame_geom_idx: HashMap<u64, usize>,
    viewport_sized_idx: HashMap<u64, usize>,
    spell_idx: HashMap<u64, usize>,
    spell_fix_progress_idx: HashMap<u64, usize>,
    entity_idx: HashMap<u64, usize>,
    script_pages_idx: HashMap<u64, usize>,
    cite_idx: HashMap<u64, usize>,
    favicon_idx: HashMap<String, usize>,
    image_idx: HashMap<String, usize>,
    video_poster_idx: HashMap<String, usize>,
    focus_filter_idx: Option<usize>,
    cite_index_replace_idx: Option<usize>,
    cite_index_usages_idx: Option<usize>,
    system_fonts_idx: Option<usize>,
    disk_conflict_idx: HashMap<std::path::PathBuf, usize>,
    surrounding_edits_idx: Option<usize>,
    platform_back_idx: Option<usize>,
    platform_suspended_idx: Option<usize>,
    safe_insets_idx: Option<usize>,
    system_appearance_idx: Option<usize>,
    clipboard_meta_idx: Option<usize>,
}

impl CoalesceSlots {
    fn push_citation_patch(&mut self, patch: CitationIndexPatch) {
        match patch {
            CitationIndexPatch::Replace(fresh) => {
                if let Some(old_usages) = self.cite_index_usages_idx.take() {
                    self.out[old_usages] = None;
                }
                if let Some(old_replace) = self.cite_index_replace_idx {
                    self.out[old_replace] = Some(WorkerEvent::CitationIndexUpdated(
                        CitationIndexPatch::Replace(fresh),
                    ));
                } else {
                    self.cite_index_replace_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::CitationIndexUpdated(
                        CitationIndexPatch::Replace(fresh),
                    )));
                }
            }
            CitationIndexPatch::DocUsages(batches) => {
                if let Some(idx) = self.cite_index_usages_idx {
                    if let Some(WorkerEvent::CitationIndexUpdated(
                        CitationIndexPatch::DocUsages(existing),
                    )) = &mut self.out[idx]
                    {
                        merge_doc_usage_batches(existing, batches);
                    }
                } else {
                    let mut merged = Vec::with_capacity(batches.len());
                    merge_doc_usage_batches(&mut merged, batches);
                    self.cite_index_usages_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::CitationIndexUpdated(
                        CitationIndexPatch::DocUsages(merged),
                    )));
                }
            }
        }
    }

    fn push_clipboard_meta(&mut self, has_text: bool, external_changed: bool) {
        if let Some(idx) = self.clipboard_meta_idx {
            if let Some(WorkerEvent::PlatformClipboardMetaChanged {
                has_text: existing_has,
                external_changed: existing_ext,
            }) = &mut self.out[idx]
            {
                *existing_has = has_text;
                *existing_ext = external_changed || (has_text && *existing_ext);
            }
            return;
        }
        self.clipboard_meta_idx = Some(self.out.len());
        self.out.push(Some(WorkerEvent::PlatformClipboardMetaChanged {
            has_text,
            external_changed,
        }));
    }

    fn push_platform_event(&mut self, ev: WorkerEvent) {
        match ev {
            WorkerEvent::PlatformSurroundingEditsReady => {
                if self.surrounding_edits_idx.is_none() {
                    self.surrounding_edits_idx = Some(self.out.len());
                    self.out
                        .push(Some(WorkerEvent::PlatformSurroundingEditsReady));
                }
            }
            WorkerEvent::PlatformBackPressed => {
                if self.platform_back_idx.is_none() {
                    self.platform_back_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::PlatformBackPressed));
                }
            }
            WorkerEvent::PlatformLifecycleSuspended => {
                if self.platform_suspended_idx.is_none() {
                    self.platform_suspended_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::PlatformLifecycleSuspended));
                }
            }
            WorkerEvent::PlatformSafeInsetsChanged(insets) => {
                if let Some(idx) = self.safe_insets_idx {
                    self.out[idx] = Some(WorkerEvent::PlatformSafeInsetsChanged(insets));
                } else {
                    self.safe_insets_idx = Some(self.out.len());
                    self.out
                        .push(Some(WorkerEvent::PlatformSafeInsetsChanged(insets)));
                }
            }
            WorkerEvent::PlatformSystemAppearanceChanged(appearance) => {
                if let Some(idx) = self.system_appearance_idx {
                    self.out[idx] = Some(WorkerEvent::PlatformSystemAppearanceChanged(appearance));
                } else {
                    self.system_appearance_idx = Some(self.out.len());
                    self.out
                        .push(Some(WorkerEvent::PlatformSystemAppearanceChanged(appearance)));
                }
            }
            WorkerEvent::PlatformClipboardMetaChanged {
                has_text,
                external_changed,
            } => self.push_clipboard_meta(has_text, external_changed),
            other => self.out.push(Some(other)),
        }
    }

    fn push(&mut self, ev: WorkerEvent) {
        match ev {
            WorkerEvent::WritebackReady => {
                if self.writeback_idx.is_none() {
                    self.writeback_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::WritebackReady));
                }
            }
            WorkerEvent::SystemFontsReady => {
                if self.system_fonts_idx.is_none() {
                    self.system_fonts_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::SystemFontsReady));
                }
            }
            ev @ (WorkerEvent::PlatformSurroundingEditsReady
            | WorkerEvent::PlatformBackPressed
            | WorkerEvent::PlatformLifecycleSuspended
            | WorkerEvent::PlatformSafeInsetsChanged(_)
            | WorkerEvent::PlatformSystemAppearanceChanged(_)
            | WorkerEvent::PlatformClipboardMetaChanged { .. }) => self.push_platform_event(ev),
            WorkerEvent::PlatformUndo
            | WorkerEvent::PlatformRedo
            | WorkerEvent::PlatformOAuthCallback(_)
            | WorkerEvent::PlatformOAuthAuthSheetCancelled
            | WorkerEvent::PlatformHostSaveCompleted { .. } => self.out.push(Some(ev)),
            WorkerEvent::CitationsUpdated {
                doc_id,
                labels_changed,
            } => {
                if let Some(&idx) = self.cite_idx.get(&doc_id) {
                    if let Some(WorkerEvent::CitationsUpdated {
                        labels_changed: existing,
                        ..
                    }) = &mut self.out[idx]
                    {
                        *existing |= labels_changed;
                    }
                } else {
                    self.cite_idx.insert(doc_id, self.out.len());
                    self.out.push(Some(WorkerEvent::CitationsUpdated {
                        doc_id,
                        labels_changed,
                    }));
                }
            }
            WorkerEvent::CitationIndexUpdated(patch) => self.push_citation_patch(patch),
            WorkerEvent::SpellUpdated { doc_id, revision } => {
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.spell_idx,
                    doc_id,
                    WorkerEvent::SpellUpdated { doc_id, revision },
                );
            }
            WorkerEvent::SpellFixAllProgress {
                job_id,
                completed,
                total,
            } => {
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.spell_fix_progress_idx,
                    job_id,
                    WorkerEvent::SpellFixAllProgress {
                        job_id,
                        completed,
                        total,
                    },
                );
            }
            WorkerEvent::SpellFixAllReady {
                job_id,
                doc_id,
                doc_version,
                replacements,
            } => {
                if let Some(old_idx) = self.spell_fix_progress_idx.remove(&job_id) {
                    self.out[old_idx] = None;
                }
                self.out.push(Some(WorkerEvent::SpellFixAllReady {
                    job_id,
                    doc_id,
                    doc_version,
                    replacements,
                }));
            }
            WorkerEvent::EntityIndexUpdated { doc_id, revision } => {
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.entity_idx,
                    doc_id,
                    WorkerEvent::EntityIndexUpdated { doc_id, revision },
                );
            }
            WorkerEvent::ScreenplayPageBreaksUpdated {
                doc_id,
                doc_version,
                paper_size,
                map,
            } => {
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.script_pages_idx,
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
                if let Some(idx) = self.search_idx {
                    self.out[idx] = Some(WorkerEvent::SearchUpdated { revision });
                } else {
                    self.search_idx = Some(self.out.len());
                    self.out.push(Some(WorkerEvent::SearchUpdated { revision }));
                }
            }
            ev @ (WorkerEvent::FaviconReady { .. }
            | WorkerEvent::ImageLoaded { .. }
            | WorkerEvent::VideoPosterReady { .. }
            | WorkerEvent::FocusFilterTurnsReady { .. }
            | WorkerEvent::DocumentLoaded { .. }
            | WorkerEvent::FrameGeometryReady(_)
            | WorkerEvent::PaneViewportSized { .. }
            | WorkerEvent::AutosaveCompleted { .. }
            | WorkerEvent::ExternalDiskConflict(_)
            | WorkerEvent::ExternalBytesOpened { .. }) => self.push_media_or_frame(ev),
        }
    }

    fn push_media_or_frame(&mut self, ev: WorkerEvent) {
        match ev {
            WorkerEvent::FaviconReady { domain, bytes } => {
                let key = domain.clone();
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.favicon_idx,
                    key,
                    WorkerEvent::FaviconReady { domain, bytes },
                );
            }
            WorkerEvent::ImageLoaded { key, loaded } => {
                let map_key = key.clone();
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.image_idx,
                    map_key,
                    WorkerEvent::ImageLoaded { key, loaded },
                );
            }
            WorkerEvent::VideoPosterReady { key, loaded } => {
                let map_key = key.clone();
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.video_poster_idx,
                    map_key,
                    WorkerEvent::VideoPosterReady { key, loaded },
                );
            }
            WorkerEvent::FocusFilterTurnsReady {
                seq,
                doc_id,
                doc_version,
                mask_bits,
                turns,
            } => {
                let ev = WorkerEvent::FocusFilterTurnsReady {
                    seq,
                    doc_id,
                    doc_version,
                    mask_bits,
                    turns,
                };
                if let Some(idx) = self.focus_filter_idx {
                    self.out[idx] = Some(ev);
                } else {
                    self.focus_filter_idx = Some(self.out.len());
                    self.out.push(Some(ev));
                }
            }
            WorkerEvent::FrameGeometryReady(geom) => {
                let tab_id = geom.tab_id;
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.frame_geom_idx,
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
                    &mut self.out,
                    &mut self.viewport_sized_idx,
                    tab_id,
                    WorkerEvent::PaneViewportSized {
                        tab_id,
                        width,
                        height,
                    },
                );
            }
            WorkerEvent::ExternalDiskConflict(conflict) => {
                let key = conflict.canon_path.clone();
                coalesce_keyed_event(
                    &mut self.out,
                    &mut self.disk_conflict_idx,
                    key,
                    WorkerEvent::ExternalDiskConflict(conflict),
                );
            }
            ev => self.out.push(Some(ev)),
        }
    }
}

/// Coalesces a burst of `WorkerEvent`s so rapid worker publishes do not flood `FolioApp::update`.
pub fn coalesce_worker_events(events: Vec<WorkerEvent>) -> Vec<WorkerEvent> {
    let mut slots = CoalesceSlots {
        out: Vec::with_capacity(events.len()),
        ..CoalesceSlots::default()
    };
    for ev in events {
        slots.push(ev);
    }
    slots.out.into_iter().flatten().collect()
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

pub(super) fn spawn_screenplay_pagination_worker(
    worker_events_tx: &UnboundedSender<WorkerEvent>,
) -> Arc<folio_typo::ScreenplayPaginationWorker> {
    let worker = Arc::new(folio_typo::ScreenplayPaginationWorker::spawn());
    let tx = worker_events_tx.clone();
    worker.set_on_published(Arc::new(move |doc_id, doc_version, paper_size, map| {
        let _ = tx.send(WorkerEvent::ScreenplayPageBreaksUpdated {
            doc_id,
            doc_version,
            paper_size,
            map,
        });
    }));
    worker
}

pub(super) fn spawn_file_sync_worker(
    writeback_tx: folio_core::WritebackSender,
    worker_events_tx: &UnboundedSender<WorkerEvent>,
) -> Arc<FileSyncWorker> {
    let tx = worker_events_tx.clone();
    Arc::new(FileSyncWorker::spawn(
        writeback_tx,
        Arc::new(move |ev| {
            let _ = tx.send(WorkerEvent::ExternalDiskConflict(Box::new(ev)));
        }),
        false,
    ))
}

pub(super) fn spawn_transclusion_worker(
    writeback_tx: folio_core::WritebackSender,
) -> Arc<TransclusionWorker> {
    Arc::new(TransclusionWorker::spawn(writeback_tx))
}

pub(super) fn spawn_spell_worker(
    spell_dict: &Arc<folio_spell::SpellDictionary>,
    personal_dict: &folio_spell::PersonalDictionary,
    spellcheck_enabled: bool,
    worker_events_tx: &UnboundedSender<WorkerEvent>,
) -> (Arc<folio_spell::SharedSpellCache>, Arc<folio_spell::SpellWorker>) {
    let spell_cache = Arc::new(folio_spell::SharedSpellCache::new());
    let spell_worker = Arc::new(folio_spell::SpellWorker::spawn(
        Arc::clone(spell_dict),
        Arc::clone(&spell_cache),
    ));
    let spell_tx = worker_events_tx.clone();
    spell_worker.set_on_published(Arc::new(move |doc_id, revision| {
        let _ = spell_tx.send(WorkerEvent::SpellUpdated { doc_id, revision });
    }));
    let fix_all_tx = worker_events_tx.clone();
    spell_worker.set_on_fix_all_event(Arc::new(move |ev| {
        let worker_ev = match ev {
            folio_spell::SpellFixAllEvent::Progress {
                job_id,
                completed,
                total,
            } => WorkerEvent::SpellFixAllProgress {
                job_id,
                completed,
                total,
            },
            folio_spell::SpellFixAllEvent::Ready {
                job_id,
                doc_id,
                doc_version,
                replacements,
            } => WorkerEvent::SpellFixAllReady {
                job_id,
                doc_id,
                doc_version,
                replacements,
            },
        };
        let _ = fix_all_tx.send(worker_ev);
    }));
    spell_worker.set_personal(Arc::new(personal_dict.words().clone()));
    spell_worker.set_enabled(spellcheck_enabled);
    (spell_cache, spell_worker)
}
