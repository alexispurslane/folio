//! Bounded 1-second crash-loss atomic autosave worker, virtual clock hooks, recovery on boot/open,
//! bold primary/gray tab status dots, and unified `Save?` confirmation dialog for `FolioApp`.

use super::widgets::{
    default_welcome_markdown, imported_screenplay_title, is_imported_screenplay_path,
    load_document_from_bytes_checked,
};
use super::{ActiveOverlay, FolioApp, Message, OpenDocument, WorkerEvent};
use crate::doc_map::VIRTUAL_WINDOW_BLOCK_THRESHOLD;
use crate::doc_widget::LiveTabModel;
use crate::kit;
use crate::settings::AppSettings;
use crate::workspace::{DocId, PaneId, TabId, WorkspaceLayout};
use crossbeam_channel::{Sender, unbounded};
use folio_core::{
    AutosaveOpenDecision, AutosaveState, DocumentBuffer, DocumentIndexHub, DocumentKey,
    DocumentSidecar, DocumentSnapshot, PublishedPostLink, SharedDocument, SubstackDraftLink,
    TabSaveState, atomic_write_autosave, autosave_filename_for_path, decide_autosave_on_open,
    delete_autosave_if_exists, delete_document_sidecar_if_exists, extract_headings,
    list_untitled_autosaves, load_document_sidecar, next_free_untitled_slot_across,
    normalize_path_for_document_key, save_document_sidecar, sha256_hex,
    untitled_autosave_filename,
};
use iced::futures::stream::{self, Stream};
use iced::widget::{Id, column, container, row, space, text};
use iced::{Alignment, Background, Border, Element, Length, Task};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::UnboundedSender;

/// Stable semantic widget IDs for the `Save?` dialog and bottom status bar autosave indicator.
pub const UNSAVED_CHANGES_DIALOG_ID: &str = "unsaved-changes-dialog";
pub const UNSAVED_DIALOG_SAVE_ID: &str = "unsaved-dialog-save";
pub const UNSAVED_DIALOG_DISCARD_ID: &str = "unsaved-dialog-discard";
pub const UNSAVED_DIALOG_CANCEL_ID: &str = "unsaved-dialog-cancel";
pub const STATUS_AUTOSAVE_INDICATOR_ID: &str = "status-autosave-indicator";

/// Returns the semantic widget ID for a tab's bold primary-color dirty dot.
#[must_use]
pub fn tab_dirty_dot_id(tab_id: TabId) -> String {
    format!("tab-dirty-dot-{}", tab_id.0)
}

/// Returns the semantic widget ID for a tab's muted gray autosaved dot.
#[must_use]
pub fn tab_autosaved_dot_id(tab_id: TabId) -> String {
    format!("tab-autosaved-dot-{}", tab_id.0)
}

/// Injectable Save As file picker for deterministic headless tests of `Save?` on untitled drafts.
pub type SaveAsPickerOverride = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// Pending close or quit operation gated by `ActiveOverlay::UnsavedChangesConfirm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingCloseAction {
    CloseTab(PaneId, usize),
    Quit,
}

/// One modified document summarized inside the `Save?` confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedDocSummary {
    pub doc_id: DocId,
    pub title: String,
    pub autosaved: bool,
}

/// Modal state for the unified `Save?` confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsavedChangesDialogState {
    pub action: PendingCloseAction,
    pub docs: Vec<UnsavedDocSummary>,
}

/// User action inside the unified `Save?` confirmation dialog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedDialogAction {
    Save,
    Discard,
    Cancel,
}

enum AutosaveCommand {
    WriteSnapshot {
        job_id: u64,
        doc_id: u64,
        doc_version: u64,
        target_path: PathBuf,
        snapshot: DocumentSnapshot,
        base_sha256: Option<String>,
        mtime: Option<SystemTime>,
        completed_at_ms: u64,
    },
    Delete {
        target_path: PathBuf,
    },
    Flush(Sender<()>),
}

/// Single-threaded persistent FIFO autosave writer.
///
/// Serializing every atomic write and delete onto one thread guarantees a late background write
/// can never race with and resurrect an explicitly deleted autosave after `Save` or `Don't Save`.
pub(crate) struct AutosaveWorker {
    tx: Sender<AutosaveCommand>,
    fail_writes: Arc<AtomicBool>,
}

impl AutosaveWorker {
    pub(super) fn spawn(events_tx: UnboundedSender<WorkerEvent>) -> Self {
        let (tx, rx) = unbounded::<AutosaveCommand>();
        let fail_writes = Arc::new(AtomicBool::new(false));
        let fail_writes_bg = Arc::clone(&fail_writes);
        let _ = thread::Builder::new()
            .name("folio-autosave".into())
            .spawn(move || {
                while let Ok(cmd) = rx.recv() {
                    match cmd {
                        AutosaveCommand::WriteSnapshot {
                            job_id,
                            doc_id,
                            doc_version,
                            target_path,
                            snapshot,
                            base_sha256,
                            mtime,
                            completed_at_ms,
                        } => {
                            let md = snapshot.to_markdown();
                            let ok = !fail_writes_bg.load(Ordering::Relaxed)
                                && atomic_write_autosave(
                                    &target_path,
                                    md.as_bytes(),
                                    base_sha256.as_deref(),
                                    mtime,
                                )
                                .is_ok();
                            let _ = events_tx.send(WorkerEvent::AutosaveCompleted {
                                job_id,
                                doc_id,
                                doc_version,
                                ok,
                                completed_at_ms,
                            });
                        }
                        AutosaveCommand::Delete { target_path } => {
                            delete_autosave_if_exists(&target_path);
                        }
                        AutosaveCommand::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
            });
        Self { tx, fail_writes }
    }

    pub(super) fn set_fail_writes(&self, fail: bool) {
        self.fail_writes.store(fail, Ordering::Relaxed);
    }

    pub(super) fn delete(&self, target_path: PathBuf) {
        let _ = self.tx.send(AutosaveCommand::Delete { target_path });
    }

    pub(super) fn flush_sync(&self) {
        let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
        if self.tx.send(AutosaveCommand::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv();
        }
    }
}

/// Resolves the autosave cache directory for a `FolioBootConfig`.
///
/// Production (`default_settings_path()` or `None`) uses `$XDG_CACHE_HOME/folio/autosave/`
/// (or `FOLIO_AUTOSAVE_DIR` when set); headless tests using a temporary `settings.json`
/// automatically isolate into `<settings_dir>/autosave`.
pub(super) fn resolve_autosave_dir(settings_path: Option<&Path>) -> PathBuf {
    if let Some(override_dir) = std::env::var_os("FOLIO_AUTOSAVE_DIR")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    let default_settings = crate::settings::default_settings_path();
    if let Some(sp) = settings_path
        && default_settings.as_deref() != Some(sp)
        && let Some(parent) = sp.parent()
    {
        return parent.join("autosave");
    }
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("folio")
        .join("autosave")
}

/// Resolves the durable per-document metadata sidecar directory (`$XDG_DATA_HOME/folio/documents/`
/// in production, `<settings_dir>/documents` in isolated headless tests, or `FOLIO_DOCUMENTS_DIR`).
pub(super) fn resolve_sidecar_dir(settings_path: Option<&Path>) -> PathBuf {
    if let Some(override_dir) = std::env::var_os("FOLIO_DOCUMENTS_DIR")
        && !override_dir.is_empty()
    {
        return PathBuf::from(override_dir);
    }
    let default_settings = crate::settings::default_settings_path();
    if let Some(sp) = settings_path
        && default_settings.as_deref() != Some(sp)
        && let Some(parent) = sp.parent()
    {
        return parent.join("documents");
    }
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("folio")
        .join("documents")
}

/// Subscription key binding a one-shot autosave deadline to its `FolioApp` monotonic clock epoch.
///
/// Using `tokio::time::Instant` lets production runs share `CLOCK_MONOTONIC` directly while
/// paused Tokio runtimes in headless tests drive `FolioApp::subscription()` deterministically
/// without real wall-clock sleeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct AutosaveDeadlineKey {
    pub(super) epoch: tokio::time::Instant,
    pub(super) deadline_ms: u64,
}

fn elapsed_ms_since(epoch: tokio::time::Instant) -> u64 {
    tokio::time::Instant::now()
        .duration_since(epoch)
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

/// Computes the remaining wait duration in milliseconds until `target_ms`, or `None` once due.
#[must_use]
pub fn remaining_autosave_wait_ms(now_ms: u64, target_ms: u64) -> Option<u64> {
    target_ms.checked_sub(now_ms).filter(|&delta| delta > 0)
}

/// One-shot deadline stream parameterized by clock and sleeper for zero-sleep deterministic tests.
pub fn autosave_deadline_stream_with<N, S, F>(
    target_ms: u64,
    now_fn: N,
    sleep_fn: S,
) -> impl Stream<Item = Message> + use<N, S, F>
where
    N: FnMut() -> u64 + Send + 'static,
    S: FnMut(u64) -> F + Send + 'static,
    F: Future<Output = ()> + Send + 'static,
{
    stream::unfold(Some((target_ms, now_fn, sleep_fn)), |state| async move {
        let (target, mut now, mut sleep) = state?;
        while let Some(wait_ms) = remaining_autosave_wait_ms(now(), target) {
            sleep(wait_ms).await;
        }
        Some((Message::AutosaveTick, None))
    })
}

/// One-shot Iced subscription stream that sleeps once until `key.deadline_ms` relative to
/// `key.epoch`, emits a single `Message::AutosaveTick`, and terminates cleanly without polling.
pub(super) fn autosave_deadline_stream(
    key: &AutosaveDeadlineKey,
) -> impl Stream<Item = Message> + use<> {
    let epoch = key.epoch;
    autosave_deadline_stream_with(
        key.deadline_ms,
        move || elapsed_ms_since(epoch),
        |wait_ms| tokio::time::sleep(Duration::from_millis(wait_ms)),
    )
}

/// Loaded document plus autosave recovery metadata returned by `load_path_with_autosave_recovery`.
pub(super) struct LoadedPathDocument {
    pub(super) title: String,
    pub(super) path: Option<PathBuf>,
    pub(super) buf: DocumentBuffer,
    pub(super) base_sha256: Option<String>,
    pub(super) autosave_state: AutosaveState,
    pub(super) imported: bool,
    pub(super) recovered: bool,
}

/// Loads `path`, restoring a valid path-backed autosave (matching `base_sha256` or newer mtime)
/// or discarding a stale autosave before reading the target file.
pub(super) fn load_path_with_autosave_recovery(
    path: &Path,
    autosave_dir: &Path,
    now_ms: u64,
) -> Result<LoadedPathDocument, String> {
    let imported = is_imported_screenplay_path(path);
    if imported {
        let bytes = fs::read(path).map_err(|_| format!("Could not read {}", path.display()))?;
        let buf = load_document_from_bytes_checked(Some(path), &bytes)
            .map_err(|err| format!("Could not import {}: {err}", path.display()))?;
        let title = imported_screenplay_title(path, &buf);
        return Ok(LoadedPathDocument {
            title,
            path: None,
            buf,
            base_sha256: None,
            autosave_state: AutosaveState::Clean,
            imported: true,
            recovered: false,
        });
    }

    let title = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Document.md")
        .to_owned();
    let autosave_path = autosave_dir.join(autosave_filename_for_path(path));
    match decide_autosave_on_open(path, &autosave_path) {
        AutosaveOpenDecision::RestoreAutosave(ap) => {
            if let Ok(auto_bytes) = fs::read(&ap)
                && let Ok(buf) = load_document_from_bytes_checked(Some(path), &auto_bytes)
            {
                let base_sha256 = fs::read(path).ok().map(|b| sha256_hex(&b));
                let ver = buf.version();
                return Ok(LoadedPathDocument {
                    title,
                    path: Some(path.to_path_buf()),
                    buf,
                    base_sha256,
                    autosave_state: AutosaveState::Autosaved {
                        saved_version: ver,
                        saved_at_ms: now_ms,
                    },
                    imported: false,
                    recovered: true,
                });
            }
        }
        AutosaveOpenDecision::DiscardStaleAutosave(ap) => {
            delete_autosave_if_exists(&ap);
        }
        AutosaveOpenDecision::UseTarget => {}
    }

    let bytes = fs::read(path).map_err(|_| format!("Could not read {}", path.display()))?;
    let base_sha256 = Some(sha256_hex(&bytes));
    let buf = load_document_from_bytes_checked(Some(path), &bytes)
        .map_err(|err| format!("Could not import {}: {err}", path.display()))?;
    Ok(LoadedPathDocument {
        title,
        path: Some(path.to_path_buf()),
        buf,
        base_sha256,
        autosave_state: AutosaveState::Clean,
        imported: false,
        recovered: false,
    })
}

struct InitialDocEntry {
    title: String,
    path: Option<PathBuf>,
    untitled_slot: Option<String>,
    buf: DocumentBuffer,
    base_sha256: Option<String>,
    autosave_state: AutosaveState,
}

fn load_boot_primary_entry(
    cli_paths: &[PathBuf],
    autosave_dir: &Path,
    now_ms: u64,
) -> (Option<InitialDocEntry>, Option<PathBuf>, String) {
    let Some(path) = cli_paths.first() else {
        return (None, None, String::new());
    };
    let fallback_title = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("Untitled.md")
        .to_owned();
    match load_path_with_autosave_recovery(path, autosave_dir, now_ms) {
        Ok(loaded) => {
            let toast = if loaded.recovered {
                format!("Recovered unsaved changes for {}", loaded.title)
            } else {
                String::new()
            };
            (
                Some(InitialDocEntry {
                    title: loaded.title,
                    path: loaded.path,
                    untitled_slot: None,
                    buf: loaded.buf,
                    base_sha256: loaded.base_sha256,
                    autosave_state: loaded.autosave_state,
                }),
                Some(path.clone()),
                toast,
            )
        }
        Err(err) if path.exists() => (
            Some(InitialDocEntry {
                title: "Welcome.md".to_owned(),
                path: None,
                untitled_slot: None,
                buf: DocumentBuffer::from_markdown(&default_welcome_markdown()),
                base_sha256: None,
                autosave_state: AutosaveState::Clean,
            }),
            None,
            err,
        ),
        Err(_) => (
            Some(InitialDocEntry {
                title: fallback_title,
                path: Some(path.clone()),
                untitled_slot: None,
                buf: DocumentBuffer::from_markdown(&default_welcome_markdown()),
                base_sha256: None,
                autosave_state: AutosaveState::Clean,
            }),
            Some(path.clone()),
            String::new(),
        ),
    }
}

fn load_initial_entry_sidecar(sidecar_dir: &Path, entry: &InitialDocEntry) -> DocumentSidecar {
    if let Some(ref p) = entry.path {
        load_document_sidecar(sidecar_dir, &DocumentKey::for_path(p))
    } else if let Some(ref slot) = entry.untitled_slot {
        load_document_sidecar(sidecar_dir, &DocumentKey::untitled(slot.as_str()))
    } else {
        DocumentSidecar::default()
    }
}

/// Builds the initial workspace, open documents, and tab models on boot, recovering both
/// path-backed autosaves (for `cli_paths[0]`) and surviving `untitled-*.md` drafts.
pub(super) fn build_initial_documents_with_recovery(
    cli_paths: &[PathBuf],
    settings: &AppSettings,
    index_hub: &Arc<DocumentIndexHub>,
    autosave_dir: &Path,
    sidecar_dir: &Path,
) -> super::InitialDocumentBundle {
    let now_ms = 0u64;
    let (primary, first_recent_path, mut initial_toast) =
        load_boot_primary_entry(cli_paths, autosave_dir, now_ms);

    let mut entries = Vec::new();
    if let Some(p) = primary {
        entries.push(p);
    }

    for (slot, untitled_path) in list_untitled_autosaves(autosave_dir) {
        if let Ok(bytes) = fs::read(&untitled_path) {
            let text = String::from_utf8_lossy(&bytes);
            let buf = DocumentBuffer::from_markdown(&text);
            let ver = buf.version();
            entries.push(InitialDocEntry {
                title: format!("Untitled-{slot}.md"),
                path: None,
                untitled_slot: Some(slot),
                buf,
                base_sha256: None,
                autosave_state: AutosaveState::Autosaved {
                    saved_version: ver,
                    saved_at_ms: now_ms,
                },
            });
            if initial_toast.is_empty() {
                initial_toast = "Recovered unsaved draft".into();
            }
        }
    }

    if entries.is_empty() {
        entries.push(InitialDocEntry {
            title: "Welcome.md".to_owned(),
            path: None,
            untitled_slot: None,
            buf: DocumentBuffer::from_markdown(&default_welcome_markdown()),
            base_sha256: None,
            autosave_state: AutosaveState::Clean,
        });
    }

    let mut documents = HashMap::new();
    let mut tab_models = HashMap::new();
    let mut next_doc_id = 1u64;
    let first_doc_id = DocId(1);
    let mut workspace: Option<WorkspaceLayout> = None;
    let mut root_pane = PaneId(1);

    for entry in entries {
        let doc_id = DocId(next_doc_id);
        next_doc_id += 1;
        let words = entry.buf.total_words();
        let paragraphs = entry.buf.non_empty_block_count();
        let headings = if entry.buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
            extract_headings(&entry.buf)
        } else {
            Vec::new()
        };
        let version = entry.buf.version();
        let sidecar = load_initial_entry_sidecar(sidecar_dir, &entry);
        let shared_doc = SharedDocument::new(doc_id.0, entry.buf, Arc::clone(index_hub));
        let has_custom = entry
            .path
            .as_ref()
            .is_some_and(|p| settings.document_citations.contains_key(p));
        let cite_cfg = settings.citation_settings_for_path(entry.path.as_deref());
        let save_state = entry.autosave_state.tab_save_state();
        let title_for_tab = entry.title.clone();

        documents.insert(
            doc_id,
            OpenDocument {
                id: doc_id,
                path: entry.path,
                base_sha256: entry.base_sha256,
                untitled_slot: entry.untitled_slot,
                title: entry.title,
                doc: shared_doc.clone(),
                dirty: entry.autosave_state.is_dirty(),
                autosave_state: entry.autosave_state,
                autosave_job_id: 0,
                word_count: words,
                paragraph_count: paragraphs,
                headings,
                outline_version: version,
                collapsed_headings: Arc::new(std::collections::BTreeSet::new()),
                citation_style: cite_cfg.citation_style,
                placement: cite_cfg.placement,
                has_custom_citation_settings: has_custom,
                screenplay_page_breaks: None,
                sidecar,
            },
        );

        let tab_id = if let Some(ref mut ws) = workspace {
            ws.open_tab_in_pane(root_pane, doc_id, &title_for_tab)
                .expect("root pane exists")
        } else {
            let ws = WorkspaceLayout::new_with_tab(doc_id, &title_for_tab);
            root_pane = ws.focused_pane;
            let tid = ws
                .active_tab_of(root_pane)
                .expect("initial tab exists")
                .tab_id;
            workspace = Some(ws);
            tid
        };
        if let Some(ref mut ws) = workspace
            && save_state != TabSaveState::Clean
        {
            ws.update_doc_save_state(doc_id, None, save_state);
        }
        tab_models.insert(
            tab_id,
            LiveTabModel::new(doc_id.0, shared_doc, settings.keymap_mode),
        );
    }

    let mut ws = workspace.expect("at least one initial document");
    ws.select_tab(root_pane, 0);

    super::InitialDocumentBundle {
        workspace: ws,
        documents,
        tab_models,
        first_doc_id,
        first_recent_path,
        initial_toast,
        next_doc_id,
    }
}

/// Completion payload delivered from `AutosaveWorker` through `WorkerEvent::AutosaveCompleted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AutosaveCompletion {
    pub(super) job_id: u64,
    pub(super) doc_id: u64,
    pub(super) doc_version: u64,
    pub(super) ok: bool,
    pub(super) completed_at_ms: u64,
}

impl FolioApp {
    /// Returns the active autosave cache directory used by this `FolioApp` instance.
    pub fn autosave_dir(&self) -> &Path {
        &self.autosave_dir
    }

    /// Returns the durable per-document metadata sidecar directory used by this `FolioApp` instance.
    pub fn sidecar_dir(&self) -> &Path {
        &self.sidecar_dir
    }

    fn mutate_document_sidecar(&mut self, doc_id: DocId, mutate: impl FnOnce(&mut DocumentSidecar)) {
        if !self.documents.contains_key(&doc_id) {
            return;
        }
        let needs_slot = self
            .documents
            .get(&doc_id)
            .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
        let allocated = needs_slot.then(|| self.alloc_untitled_slot());
        if let Some(open) = self.documents.get_mut(&doc_id) {
            if let Some(slot) = allocated {
                open.untitled_slot = Some(slot);
            }
            mutate(&mut open.sidecar);
        }
        if let Some(key) = self.document_key_for_doc(doc_id)
            && let Some(open) = self.documents.get(&doc_id)
        {
            let _ = save_document_sidecar(&self.sidecar_dir, &key, &open.sidecar);
        }
    }

    /// Records a published ATProto record link in the document's durable sidecar.
    pub fn record_published_post(&mut self, doc_id: DocId, link: PublishedPostLink) {
        self.mutate_document_sidecar(doc_id, |sidecar| {
            sidecar
                .published_posts
                .insert(link.publication_uri.clone(), link);
        });
    }

    /// Returns the active document's persisted published-post links keyed by publication AT-URI.
    pub fn active_doc_published_posts(
        &self,
    ) -> std::collections::BTreeMap<String, PublishedPostLink> {
        self.active_document()
            .map(|d| d.sidecar.published_posts.clone())
            .unwrap_or_default()
    }

    /// Records a Substack draft/post link in the document's durable sidecar.
    pub fn record_substack_draft(&mut self, doc_id: DocId, link: SubstackDraftLink) {
        self.mutate_document_sidecar(doc_id, |sidecar| {
            sidecar
                .substack_drafts
                .insert(link.publication_url.clone(), link);
        });
    }

    /// Returns the active document's persisted Substack draft links keyed by normalized origin URL.
    pub fn active_doc_substack_drafts(
        &self,
    ) -> std::collections::BTreeMap<String, SubstackDraftLink> {
        self.active_document()
            .map(|d| d.sidecar.substack_drafts.clone())
            .unwrap_or_default()
    }

    pub(super) fn now_ms(&self) -> u64 {
        self.test_hooks
            .autosave_clock_ms
            .unwrap_or_else(|| elapsed_ms_since(self.autosave_epoch))
    }

    /// Returns the live monotonic clock value (in milliseconds since this `FolioApp`'s boot epoch).
    pub fn monotonic_clock_ms(&self) -> u64 {
        self.now_ms()
    }

    /// Returns `true` when any live open document has a background autosave write in flight.
    pub fn has_autosave_in_flight(&self) -> bool {
        let open_docs = self.live_open_doc_ids();
        open_docs.iter().any(|id| {
            self.documents
                .get(id)
                .is_some_and(|d| matches!(d.autosave_state, AutosaveState::Autosaving { .. }))
        })
    }

    /// Blocks until `AutosaveWorker`'s OS thread finishes queued file writes and pushes their
    /// `WorkerEvent::AutosaveCompleted` notifications (without draining the Iced event stream).
    pub fn wait_for_autosave_worker_io(&self) {
        self.autosave_worker.flush_sync();
    }

    /// Forces subsequent `AutosaveWorker` snapshot writes to fail (`ok: false`) for fault tests.
    pub fn set_autosave_io_failure_for_tests(&self, fail: bool) {
        self.autosave_worker.set_fail_writes(fail);
    }

    pub(super) fn mtime_override(&self) -> Option<SystemTime> {
        self.test_hooks
            .autosave_clock_ms
            .map(|ms| UNIX_EPOCH + Duration::from_millis(ms))
    }

    /// Injects or clears a deterministic virtual clock (milliseconds since Unix epoch) for tests.
    pub fn set_autosave_clock_ms(&mut self, clock_ms: Option<u64>) {
        self.test_hooks.autosave_clock_ms = clock_ms;
    }

    /// Advances the virtual autosave clock by `delta_ms` and flushes any due autosaves.
    pub fn advance_autosave_clock_ms(&mut self, delta_ms: u64) {
        if let Some(ref mut ms) = self.test_hooks.autosave_clock_ms {
            *ms = ms.saturating_add(delta_ms);
        }
        self.flush_due_autosaves();
    }

    /// Installs or clears a deterministic Save As file picker override for headless tests.
    pub fn set_save_as_picker_override(&mut self, picker: Option<SaveAsPickerOverride>) {
        self.test_hooks.save_as_picker = picker;
    }

    /// Returns the earliest pending autosave flush deadline across all live open documents.
    pub fn earliest_autosave_deadline_ms(&self) -> Option<u64> {
        if !self.settings.writing.autosave_enabled {
            return None;
        }
        let open_docs = self.live_open_doc_ids();
        let min_deadline = open_docs
            .iter()
            .filter_map(|id| self.documents.get(id)?.autosave_state.deadline_ms())
            .min()?;
        Some(match self.chrome.autosave_retry_after_ms {
            Some(retry_ms) => min_deadline.max(retry_ms),
            None => min_deadline,
        })
    }

    /// Returns `true` when the one-shot Iced autosave deadline timer is armed (0% idle CPU
    /// whenever autosave is disabled or all open documents are Clean, Autosaving, or Autosaved).
    pub fn has_autosave_timer_armed(&self) -> bool {
        self.earliest_autosave_deadline_ms().is_some()
    }

    /// Returns `true` while the unified `Save?` confirmation dialog is open.
    pub fn is_unsaved_changes_dialog_open(&self) -> bool {
        self.overlay.is_unsaved_changes_confirm()
    }

    /// Returns the documents listed inside the open `Save?` dialog (empty when closed).
    pub fn unsaved_changes_dialog_docs(&self) -> Vec<UnsavedDocSummary> {
        self.overlay
            .as_unsaved_changes_confirm()
            .map(|d| d.docs.clone())
            .unwrap_or_default()
    }

    /// Returns `true` if a quit flow has committed exit cleanly.
    pub fn has_committed_quit(&self) -> bool {
        self.chrome.quit_committed
    }

    /// Returns the active document's 3-state tab save indicator.
    pub fn active_doc_save_state(&self) -> TabSaveState {
        self.active_document()
            .map_or(TabSaveState::Clean, |d| d.autosave_state.tab_save_state())
    }

    /// Returns the active document's full autosave state machine value.
    pub fn active_doc_autosave_state(&self) -> AutosaveState {
        self.active_document()
            .map_or(AutosaveState::Clean, |d| d.autosave_state)
    }

    /// Returns the active document's untitled autosave slot ID, if pathless and assigned.
    pub fn active_doc_untitled_slot(&self) -> Option<&str> {
        self.active_document()
            .and_then(|d| d.untitled_slot.as_deref())
    }

    /// Deterministically flushes any in-flight autosave worker operations and delivers their
    /// `WorkerEvent::AutosaveCompleted` events through `FolioApp::update`.
    pub fn flush_autosave_worker_sync(&mut self) {
        self.autosave_worker.flush_sync();
        let _ = self.drain_worker_events_sync();
    }

    pub(super) fn live_open_doc_ids(&self) -> BTreeSet<DocId> {
        self.tab_models
            .values()
            .map(|tab| DocId(tab.doc_id))
            .collect()
    }

    /// Preserves the one-open-document-per-path invariant when `saving_doc_id` saves over a
    /// target path that another live open document already claims, detaching the other document
    /// and migrating any existing autosave backup and durable sidecar to its own `untitled-{slot}`.
    pub(super) fn detach_other_open_docs_at_path(
        &mut self,
        saving_doc_id: DocId,
        target_path: &Path,
    ) {
        let target_norm = normalize_path_for_document_key(target_path);
        let conflicting: Vec<DocId> = self
            .live_open_doc_ids()
            .into_iter()
            .filter(|&id| {
                id != saving_doc_id
                    && self
                        .documents
                        .get(&id)
                        .and_then(|d| d.path.as_deref())
                        .is_some_and(|p| normalize_path_for_document_key(p) == target_norm)
            })
            .collect();
        if conflicting.is_empty() {
            return;
        }
        self.autosave_worker.flush_sync();
        let old_autosave = self.autosave_dir.join(autosave_filename_for_path(target_path));
        let existing_bytes = fs::read(&old_autosave).ok();
        let mtime = self.mtime_override();

        for other_id in conflicting {
            let (is_dirty, has_sidecar) =
                self.documents.get(&other_id).map_or((false, false), |d| {
                    (d.autosave_state.is_dirty(), !d.sidecar.is_empty())
                });
            let new_slot = (is_dirty || has_sidecar).then(|| self.alloc_untitled_slot());
            let mut migrated_sidecar = DocumentSidecar::default();
            if let Some(open) = self.documents.get_mut(&other_id) {
                open.path = None;
                open.base_sha256 = None;
                open.untitled_slot = new_slot.clone();
                migrated_sidecar = open.sidecar.clone();
            }
            if is_dirty
                && let (Some(slot), Some(bytes)) = (new_slot.as_deref(), existing_bytes.as_deref())
            {
                let dest = self.autosave_dir.join(untitled_autosave_filename(slot));
                let _ = atomic_write_autosave(&dest, bytes, None, mtime);
            }
            if !migrated_sidecar.is_empty()
                && let Some(slot) = new_slot.as_deref()
            {
                let _ = save_document_sidecar(
                    &self.sidecar_dir,
                    &DocumentKey::untitled(slot),
                    &migrated_sidecar,
                );
            }
        }
    }

    fn alloc_untitled_slot(&self) -> String {
        let in_use: HashSet<String> = self
            .documents
            .values()
            .filter_map(|d| d.untitled_slot.clone())
            .collect();
        next_free_untitled_slot_across(&self.autosave_dir, &self.sidecar_dir, &in_use)
    }

    pub(super) fn document_key_for_doc(&self, doc_id: DocId) -> Option<DocumentKey> {
        let open = self.documents.get(&doc_id)?;
        if let Some(ref p) = open.path {
            Some(DocumentKey::for_path(p))
        } else {
            open.untitled_slot.as_deref().map(DocumentKey::untitled)
        }
    }

    pub(super) fn autosave_path_for_doc(&self, doc_id: DocId) -> Option<PathBuf> {
        self.document_key_for_doc(doc_id)
            .map(|key| self.autosave_dir.join(key.autosave_filename()))
    }

    /// Single-owner transition called by EVERY document edit path (`handle_document_mutated`,
    /// `mark_document_dirty`, and Search/Replace mutations).
    pub(super) fn on_document_edited_for_autosave(&mut self, doc_id: DocId) {
        let now_ms = self.now_ms();
        let needs_slot = self
            .documents
            .get(&doc_id)
            .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
        let allocated_slot = needs_slot.then(|| self.alloc_untitled_slot());
        let save_state = if let Some(open) = self.documents.get_mut(&doc_id) {
            if let Some(slot) = allocated_slot {
                open.untitled_slot = Some(slot);
            }
            let version = open.doc.read(DocumentBuffer::version);
            open.autosave_state = open.autosave_state.on_edit(now_ms, version);
            open.dirty = open.autosave_state.is_dirty();
            open.autosave_state.tab_save_state()
        } else {
            return;
        };
        self.workspace
            .update_doc_save_state(doc_id, None, save_state);
    }

    /// Dispatches off-thread atomic autosave writes for every open document whose bounded flush
    /// deadline (`oldest_unautosaved_ms + AUTOSAVE_FLUSH_DELAY_MS`) has arrived.
    pub(super) fn flush_due_autosaves(&mut self) {
        if !self.settings.writing.autosave_enabled {
            return;
        }
        let now_ms = self.now_ms();
        self.chrome.autosave_retry_after_ms = None;
        let mtime = self.mtime_override();
        let open_ids: Vec<DocId> = self.live_open_doc_ids().into_iter().collect();

        for doc_id in open_ids {
            let due = self
                .documents
                .get(&doc_id)
                .is_some_and(|d| d.autosave_state.is_flush_due(now_ms, true));
            if !due {
                continue;
            }
            let needs_slot = self
                .documents
                .get(&doc_id)
                .is_some_and(|d| d.path.is_none() && d.untitled_slot.is_none());
            let allocated = needs_slot.then(|| self.alloc_untitled_slot());
            if let Some(slot) = allocated
                && let Some(open) = self.documents.get_mut(&doc_id)
            {
                open.untitled_slot = Some(slot);
            }
            let Some(target_path) = self.autosave_path_for_doc(doc_id) else {
                continue;
            };
            let Some(open) = self.documents.get_mut(&doc_id) else {
                continue;
            };
            let snapshot = open.doc.snapshot();
            let doc_version = snapshot.version();
            open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
            let job_id = open.autosave_job_id;
            open.autosave_state = open.autosave_state.begin_flush(doc_version);
            open.dirty = open.autosave_state.is_dirty();
            let base_sha256 = open.path.is_some().then(|| {
                open.base_sha256.clone().unwrap_or_default()
            });
            let _ = self.autosave_worker.tx.send(AutosaveCommand::WriteSnapshot {
                job_id,
                doc_id: doc_id.0,
                doc_version,
                target_path,
                snapshot,
                base_sha256,
                mtime,
                completed_at_ms: now_ms,
            });
        }
    }

    pub(super) fn handle_autosave_tick(&mut self) -> Task<Message> {
        self.flush_due_autosaves();
        Task::none()
    }

    fn clear_retry_backoff_if_no_overdue_doc(&mut self) {
        let now_ms = self.now_ms();
        let any_overdue = self.live_open_doc_ids().into_iter().any(|id| {
            self.documents
                .get(&id)
                .is_some_and(|d| d.autosave_state.is_flush_due(now_ms, true))
        });
        if !any_overdue {
            self.chrome.autosave_retry_after_ms = None;
        }
    }

    pub(super) fn handle_autosave_completed(&mut self, done: AutosaveCompletion) -> Task<Message> {
        let id = DocId(done.doc_id);
        let save_state = {
            let Some(open) = self.documents.get_mut(&id) else {
                return Task::none();
            };
            if open.autosave_job_id != done.job_id {
                return Task::none();
            }
            let current_version = open.doc.read(DocumentBuffer::version);
            open.autosave_state = open.autosave_state.complete_flush(
                done.doc_version,
                current_version,
                done.completed_at_ms,
                done.ok,
            );
            open.dirty = open.autosave_state.is_dirty();
            open.autosave_state.tab_save_state()
        };
        if done.ok {
            self.clear_retry_backoff_if_no_overdue_doc();
        } else {
            self.chrome.autosave_retry_after_ms = Some(
                self.now_ms()
                    .saturating_add(folio_core::AUTOSAVE_IO_BUDGET_MS),
            );
        }
        self.workspace.update_doc_save_state(id, None, save_state);
        if let Some(dialog) = self.overlay.as_unsaved_changes_confirm_mut() {
            for item in &mut dialog.docs {
                if item.doc_id == id {
                    item.autosaved = save_state == TabSaveState::Autosaved;
                }
            }
        }
        Task::none()
    }

    /// Updates `base_sha256`, clears autosave state to `Clean`, persists `open.sidecar` under
    /// `DocumentKey::for_path(new_path)` (cleaning up a superseded untitled sidecar without ever
    /// deleting path-backed sidecars), and synchronously deletes old and new autosave files.
    pub(super) fn on_document_saved_for_autosave(
        &mut self,
        doc_id: DocId,
        old_key: Option<DocumentKey>,
        new_path: &Path,
        saved_bytes: &[u8],
    ) {
        let new_hash = sha256_hex(saved_bytes);
        let sidecar_to_save = self.documents.get_mut(&doc_id).map(|open| {
            open.base_sha256 = Some(new_hash);
            open.untitled_slot = None;
            open.autosave_state = AutosaveState::Clean;
            open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
            open.dirty = false;
            open.sidecar.clone()
        });
        self.clear_retry_backoff_if_no_overdue_doc();
        let new_key = DocumentKey::for_path(new_path);
        if let Some(ref sidecar) = sidecar_to_save {
            let _ = save_document_sidecar(&self.sidecar_dir, &new_key, sidecar);
        }
        if let Some(ref prev_key) = old_key
            && matches!(prev_key, DocumentKey::Untitled(_))
            && prev_key != &new_key
        {
            delete_document_sidecar_if_exists(&self.sidecar_dir, prev_key);
        }
        let new_autosave_path = self.autosave_dir.join(new_key.autosave_filename());
        if let Some(old_path) = old_key
            .as_ref()
            .map(|k| self.autosave_dir.join(k.autosave_filename()))
            && old_path != new_autosave_path
        {
            self.autosave_worker.delete(old_path);
        }
        self.autosave_worker.delete(new_autosave_path);
        self.autosave_worker.flush_sync();
    }

    /// Unconditionally deletes `doc_id`'s autosave file (`.md` + `.meta`, whether newer or older
    /// than the target file, path-backed or untitled), clears and deletes any untitled sidecar
    /// while preserving path-backed sidecars, and resets its autosave state.
    pub(super) fn discard_document_autosave_sync(&mut self, doc_id: DocId) {
        if let Some(autosave_path) = self.autosave_path_for_doc(doc_id) {
            self.autosave_worker.delete(autosave_path);
            self.autosave_worker.flush_sync();
        }
        let untitled_sidecar_to_delete = self.documents.get_mut(&doc_id).and_then(|open| {
            open.autosave_state = AutosaveState::Clean;
            open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
            open.dirty = false;
            if open.path.is_none() {
                open.sidecar = DocumentSidecar::default();
                open.untitled_slot.as_deref().map(DocumentKey::untitled)
            } else {
                None
            }
        });
        if let Some(key) = untitled_sidecar_to_delete {
            delete_document_sidecar_if_exists(&self.sidecar_dir, &key);
        }
        self.clear_retry_backoff_if_no_overdue_doc();
        self.workspace
            .update_doc_save_state(doc_id, None, TabSaveState::Clean);
    }

    pub(super) fn set_autosave_enabled(&mut self, enabled: bool) -> Task<Message> {
        if self.settings.writing.autosave_enabled != enabled {
            self.settings.writing.autosave_enabled = enabled;
            self.persist_settings();
            if enabled {
                self.flush_due_autosaves();
            }
        }
        Task::none()
    }

    /// Requests closing one tab: closes immediately when clean, duplicated in another pane, or
    /// the unclosable sole root tab; opens `UnsavedChangesConfirm` when closing the last tab of
    /// a dirty or autosaved document.
    pub(super) fn request_close_tab(&mut self, pane_id: PaneId, idx: usize) -> Task<Message> {
        let total_panes = self.workspace.pane_ids().len();
        let Some(tabs) = self.workspace.tabs_of(pane_id) else {
            return Task::none();
        };
        if idx >= tabs.len() || (total_panes == 1 && tabs.len() == 1) {
            return Task::none();
        }
        let doc_id = tabs[idx].doc_id;
        let ref_count = self
            .tab_models
            .values()
            .filter(|tab| tab.doc_id == doc_id.0)
            .count();
        if ref_count == 1
            && let Some(open) = self.documents.get(&doc_id)
            && open.autosave_state.is_dirty()
        {
            let summary = UnsavedDocSummary {
                doc_id,
                title: open.title.clone(),
                autosaved: matches!(open.autosave_state, AutosaveState::Autosaved { .. }),
            };
            self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
                UnsavedChangesDialogState {
                    action: PendingCloseAction::CloseTab(pane_id, idx),
                    docs: vec![summary],
                },
            ));
            return Task::none();
        }
        self.finish_close_tab(pane_id, idx)
    }

    fn finish_close_tab(&mut self, pane_id: PaneId, idx: usize) -> Task<Message> {
        if let Some(removed) = self.workspace.close_tab(pane_id, idx) {
            self.tab_models.remove(&removed.tab_id);
            let still_open = self
                .tab_models
                .values()
                .any(|tab| tab.doc_id == removed.doc_id.0);
            if !still_open {
                self.services.citation_worker.close_doc(removed.doc_id.0);
                self.services
                    .search_worker
                    .remove_doc_ignores(removed.doc_id.0);
                self.session_timer.remove_doc_baseline(removed.doc_id);
                self.media.metadata_secondary_expanded.remove(&removed.doc_id);
            }
        }
        self.status_toast.clear();
        self.on_active_document_changed();
        self.focus_editor()
    }

    fn collect_open_dirty_summaries(&self) -> Vec<UnsavedDocSummary> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for pid in self.workspace.pane_ids() {
            for tab in self.workspace.tabs_of(pid).unwrap_or(&[]) {
                if !seen.insert(tab.doc_id) {
                    continue;
                }
                if let Some(open) = self.documents.get(&tab.doc_id)
                    && open.autosave_state.is_dirty()
                {
                    out.push(UnsavedDocSummary {
                        doc_id: tab.doc_id,
                        title: open.title.clone(),
                        autosaved: matches!(open.autosave_state, AutosaveState::Autosaved { .. }),
                    });
                }
            }
        }
        out
    }

    pub(super) fn handle_request_quit(&mut self) -> Task<Message> {
        let docs = self.collect_open_dirty_summaries();
        if docs.is_empty() {
            self.chrome.quit_committed = true;
            return iced::exit();
        }
        self.open_overlay(ActiveOverlay::UnsavedChangesConfirm(
            UnsavedChangesDialogState {
                action: PendingCloseAction::Quit,
                docs,
            },
        ));
        Task::none()
    }

    fn pick_save_as_path_for_doc(&self, doc_id: DocId) -> Option<PathBuf> {
        let open = self.documents.get(&doc_id)?;
        if let Some(ref picker) = self.test_hooks.save_as_picker {
            return picker(&open.title);
        }
        let mut dialog = rfd::FileDialog::new()
            .set_file_name(&open.title)
            .add_filter("Markdown", &["md", "markdown"]);
        if let Some(parent) = open.path.as_ref().and_then(|p| p.parent()) {
            dialog = dialog.set_directory(parent);
        }
        dialog.save_file()
    }

    fn save_all_listed_docs(&mut self, docs: &[UnsavedDocSummary]) -> bool {
        for item in docs {
            self.ensure_citations_formatted_sync(item.doc_id);
            let existing_path = self
                .documents
                .get(&item.doc_id)
                .and_then(|d| d.path.clone());
            let Some(target) = existing_path.or_else(|| self.pick_save_as_path_for_doc(item.doc_id))
            else {
                return false;
            };
            if self.write_document_to_path(item.doc_id, target).is_err() {
                return false;
            }
        }
        true
    }

    pub(super) fn handle_unsaved_dialog_action(
        &mut self,
        action: UnsavedDialogAction,
    ) -> Task<Message> {
        let Some(state) = self.overlay.take_unsaved_changes_confirm() else {
            return Task::none();
        };
        match action {
            UnsavedDialogAction::Cancel => self.focus_editor(),
            UnsavedDialogAction::Discard => {
                for doc in &state.docs {
                    self.discard_document_autosave_sync(doc.doc_id);
                }
                match state.action {
                    PendingCloseAction::CloseTab(pane_id, idx) => {
                        self.finish_close_tab(pane_id, idx)
                    }
                    PendingCloseAction::Quit => {
                        self.chrome.quit_committed = true;
                        iced::exit()
                    }
                }
            }
            UnsavedDialogAction::Save => {
                if !self.save_all_listed_docs(&state.docs) {
                    return self.focus_editor();
                }
                match state.action {
                    PendingCloseAction::CloseTab(pane_id, idx) => {
                        self.finish_close_tab(pane_id, idx)
                    }
                    PendingCloseAction::Quit => {
                        self.chrome.quit_committed = true;
                        iced::exit()
                    }
                }
            }
        }
    }

    /// Renders a crisp 7×7 px circular tab status dot (`Dirty` = bold accent, `Autosaved` = muted
    /// gray, `Clean` = omitted), scaling its alpha by `veil` for Focus Veil dimming.
    pub(super) fn view_tab_save_dot(
        &self,
        tab_id: TabId,
        save_state: TabSaveState,
        veil: f32,
    ) -> Option<Element<'_, Message>> {
        let p = self.settings.theme.palette();
        let (dot_id, dot_color) = match save_state {
            TabSaveState::Clean => return None,
            TabSaveState::Dirty => (tab_dirty_dot_id(tab_id), p.accent),
            TabSaveState::Autosaved => (tab_autosaved_dot_id(tab_id), p.muted_ink),
        };
        let fill = crate::motion_widgets::rgba_scaled(dot_color, veil);
        Some(
            container(space::horizontal().width(7.0).height(7.0))
                .id(Id::from(dot_id))
                .style(move |_| container::Style {
                    background: Some(Background::Color(fill)),
                    border: Border {
                        radius: 3.5.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                })
                .into(),
        )
    }

    /// Renders the unified `Save?` confirmation modal listing one or multiple modified documents.
    pub(super) fn view_unsaved_changes_dialog<'a>(
        &'a self,
        state: &'a UnsavedChangesDialogState,
    ) -> Element<'a, Message> {
        let p = self.settings.theme.palette();
        let multi = state.docs.len() > 1;
        let heading = match (&state.action, multi) {
            (PendingCloseAction::CloseTab(_, _), _) => {
                let name = state
                    .docs
                    .first()
                    .map_or("this document", |d| d.title.as_str());
                format!("Save changes to \"{name}\" before closing?")
            }
            (PendingCloseAction::Quit, false) => {
                let name = state
                    .docs
                    .first()
                    .map_or("this document", |d| d.title.as_str());
                format!("Save changes to \"{name}\" before quitting?")
            }
            (PendingCloseAction::Quit, true) => {
                format!(
                    "Save changes to {} modified documents before quitting?",
                    state.docs.len()
                )
            }
        };
        let subtitle = if multi {
            "Choosing Don't Save discards your unsaved edits and deletes any autosave backup for these documents."
        } else {
            "Choosing Don't Save discards your unsaved edits and deletes any autosave backup for this document."
        };

        let mut list_col = column![].spacing(4);
        for doc in &state.docs {
            let dot_col = if doc.autosaved { p.muted_ink } else { p.accent };
            let status_txt = if doc.autosaved { "Autosaved" } else { "Unsaved" };
            let row_item = row![
                container(space::horizontal().width(7.0).height(7.0)).style(move |_| {
                    container::Style {
                        background: Some(Background::Color(kit::rgba(dot_col))),
                        border: Border {
                            radius: 3.5.into(),
                            ..Border::default()
                        },
                        ..container::Style::default()
                    }
                }),
                text(&doc.title).size(12.5).color(kit::rgba(p.ink)),
                space::horizontal(),
                text(status_txt).size(11.0).color(kit::rgba(p.muted_ink)),
            ]
            .spacing(8)
            .align_y(Alignment::Center);
            list_col = list_col.push(container(row_item).padding([4, 8]));
        }

        let save_label = if multi { "Save All" } else { "Save" };
        let actions = row![
            kit::with_id(
                UNSAVED_DIALOG_DISCARD_ID,
                kit::subtle_button(
                    "Don't Save",
                    Message::UnsavedDialog(UnsavedDialogAction::Discard),
                    p,
                ),
            ),
            space::horizontal(),
            kit::with_id(
                UNSAVED_DIALOG_CANCEL_ID,
                kit::secondary_button(
                    "Cancel",
                    Message::UnsavedDialog(UnsavedDialogAction::Cancel),
                    p,
                ),
            ),
            kit::with_id(
                UNSAVED_DIALOG_SAVE_ID,
                kit::primary_button(
                    save_label,
                    Message::UnsavedDialog(UnsavedDialogAction::Save),
                    p,
                ),
            ),
        ]
        .spacing(8)
        .align_y(Alignment::Center);

        let body = column![
            text(heading)
                .size(15.0)
                .font(kit::ui_font_semibold())
                .color(kit::rgba(p.ink)),
            text(subtitle).size(12.0).color(kit::rgba(p.muted_ink)),
            container(list_col)
                .width(Length::Fill)
                .padding([6, 4])
                .style(move |_| kit::bordered_card_surface(p)),
            actions,
        ]
        .spacing(12);

        let card = container(body)
            .id(Id::new(UNSAVED_CHANGES_DIALOG_ID))
            .width(Length::Fixed(440.0))
            .padding(20)
            .style(move |_| kit::elevated_popover_surface(p));

        crate::motion_widgets::modal_dialog_animated(
            card,
            self.window_outer_radius(),
            0.28,
            self.motion.modal_appear.value(),
            Message::UnsavedDialog(UnsavedDialogAction::Cancel),
        )
    }
}
