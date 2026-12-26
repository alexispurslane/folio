//! Bounded 1-second crash-loss atomic autosave worker, virtual clock hooks, recovery on boot/open,
//! and bold primary/gray tab status dots for `FolioApp`.

use super::widgets::{
    default_welcome_markdown, imported_screenplay_title, is_imported_screenplay_path,
    load_document_from_bytes_checked,
};
use super::{FolioApp, Message, OpenDocument, SaveAsPickerOverride, WorkerEvent};
use crate::doc_widget::LiveTabModel;
use crate::platform::{
    AutosaveInstant, Duration, SystemTime, UNIX_EPOCH, autosave_elapsed_ms, sleep,
};
use crate::settings::AppSettings;
use crate::workspace::{DocId, PaneId, TabId, WorkspaceLayout};
#[cfg(not(target_arch = "wasm32"))]
use crossbeam_channel::{Sender, unbounded};
use folio_core::{
    AutosaveOpenDecision, AutosaveState, DocumentBuffer, DocumentIndexHub, DocumentKey,
    DocumentSidecar, DocumentSnapshot, PublishedPostLink, SharedDocument, SubstackDraftLink,
    TabSaveState, atomic_write_autosave, autosave_filename_for_path, decide_autosave_on_open,
    delete_autosave_if_exists, delete_document_sidecar_if_exists,
    list_untitled_autosaves, load_document_sidecar, next_free_untitled_slot_across,
    normalize_path_for_document_key, save_document_sidecar, sha256_hex,
    untitled_autosave_filename,
};
use iced::futures::stream::{self, Stream};
use iced::widget::{Id, container, space};
use iced::{Background, Border, Element, Task};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[cfg(not(target_arch = "wasm32"))]
use std::thread;
use tokio::sync::mpsc::UnboundedSender;

/// Stable semantic widget ID for the bottom status bar autosave indicator.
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
    Discard { target_path: PathBuf },
    #[cfg(not(target_arch = "wasm32"))]
    Flush(Sender<()>),
}

fn handle_autosave_command(
    cmd: AutosaveCommand,
    min_valid_bg: &Mutex<HashMap<u64, u64>>,
    fail_writes_bg: &AtomicBool,
    events_tx: &tokio::sync::mpsc::UnboundedSender<WorkerEvent>,
) {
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
            if is_autosave_job_cancelled(min_valid_bg, doc_id, job_id) {
                return;
            }
            let md = snapshot.to_markdown();
            if is_autosave_job_cancelled(min_valid_bg, doc_id, job_id) {
                return;
            }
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
        AutosaveCommand::Discard { target_path, .. } => {
            delete_autosave_if_exists(&target_path);
        }
        #[cfg(not(target_arch = "wasm32"))]
        AutosaveCommand::Flush(ack) => {
            let _ = ack.send(());
        }
    }
}

fn is_autosave_job_cancelled(
    min_valid_job: &Mutex<HashMap<u64, u64>>,
    doc_id: u64,
    job_id: u64,
) -> bool {
    min_valid_job
        .lock()
        .ok()
        .and_then(|map| map.get(&doc_id).copied())
        .is_some_and(|min_id| job_id < min_id)
}

/// Single-threaded persistent FIFO autosave writer.
///
/// Serializing every atomic write and discard onto one thread guarantees a late background write
/// can never race with and resurrect an explicitly deleted autosave after `Save` or `Don't Save`,
/// while per-`DocId` job cancellation avoids stalling the UI thread behind other documents' writes.
pub(crate) struct AutosaveWorker {
    #[cfg(not(target_arch = "wasm32"))]
    tx: Sender<AutosaveCommand>,
    #[cfg(target_arch = "wasm32")]
    events_tx: UnboundedSender<WorkerEvent>,
    fail_writes: Arc<AtomicBool>,
    min_valid_job: Arc<Mutex<HashMap<u64, u64>>>,
}

impl AutosaveWorker {
    pub(super) fn spawn(events_tx: UnboundedSender<WorkerEvent>) -> Self {
        let fail_writes = Arc::new(AtomicBool::new(false));
        let min_valid_job = Arc::new(Mutex::new(HashMap::new()));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = unbounded::<AutosaveCommand>();
            let fail_writes_bg = Arc::clone(&fail_writes);
            let min_valid_bg = Arc::clone(&min_valid_job);
            let _ = thread::Builder::new()
                .name("folio-autosave".into())
                .spawn(move || {
                    while let Ok(cmd) = rx.recv() {
                        handle_autosave_command(cmd, &min_valid_bg, &fail_writes_bg, &events_tx);
                    }
                });
            Self {
                tx,
                fail_writes,
                min_valid_job,
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Self {
                events_tx,
                fail_writes,
                min_valid_job,
            }
        }
    }

    fn submit(&self, cmd: AutosaveCommand) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let _ = self.tx.send(cmd);
        }
        #[cfg(target_arch = "wasm32")]
        {
            handle_autosave_command(cmd, &self.min_valid_job, &self.fail_writes, &self.events_tx);
        }
    }

    pub(super) fn set_fail_writes(&self, fail: bool) {
        self.fail_writes.store(fail, Ordering::Relaxed);
    }

    /// Cancels queued writes for `doc_id` older than `min_job_id` and queues an asynchronous
    /// FIFO deletion of `target_path` without blocking the UI thread on other documents' writes.
    pub(super) fn discard_doc(&self, doc_id: u64, min_job_id: u64, target_path: PathBuf) {
        if let Ok(mut map) = self.min_valid_job.lock() {
            map.entry(doc_id)
                .and_modify(|cur| *cur = (*cur).max(min_job_id))
                .or_insert(min_job_id);
        }
        self.submit(AutosaveCommand::Discard { target_path });
    }

    pub(super) fn flush_sync(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (ack_tx, ack_rx) = crossbeam_channel::bounded(1);
            if self.tx.send(AutosaveCommand::Flush(ack_tx)).is_ok() {
                let _ = ack_rx.recv();
            }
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
    crate::platform::default_cache_dir().join("autosave")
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
    crate::platform::default_data_dir().join("documents")
}

/// Subscription key binding a one-shot autosave deadline to its `FolioApp` monotonic clock epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct AutosaveDeadlineKey {
    pub(super) epoch: AutosaveInstant,
    pub(super) deadline_ms: u64,
}

fn elapsed_ms_since(epoch: AutosaveInstant) -> u64 {
    autosave_elapsed_ms(epoch)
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
        |wait_ms| sleep(Duration::from_millis(wait_ms)),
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
        let bytes = folio_core::vfs::read(path)
            .map_err(|_| format!("Could not read {}", path.display()))?;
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
            if let Ok(auto_bytes) = folio_core::vfs::read(&ap)
                && let Ok(buf) = load_document_from_bytes_checked(Some(path), &auto_bytes)
            {
                let base_sha256 = folio_core::vfs::read(path).ok().map(|b| sha256_hex(&b));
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

    let bytes =
        folio_core::vfs::read(path).map_err(|_| format!("Could not read {}", path.display()))?;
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
        Err(err) if folio_core::vfs::exists(path) => (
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
        if let Ok(bytes) = folio_core::vfs::read(&untitled_path) {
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
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            let docs_dir = crate::platform::default_documents_dir();
            let _ = std::fs::create_dir_all(&docs_dir);
            let welcome_path = docs_dir.join("Welcome.md");
            if !welcome_path.exists() {
                let _ = std::fs::write(&welcome_path, default_welcome_markdown());
            }
            if let Ok(loaded) = load_path_with_autosave_recovery(&welcome_path, autosave_dir, now_ms)
            {
                if loaded.recovered && initial_toast.is_empty() {
                    initial_toast = format!("Recovered unsaved changes for {}", loaded.title);
                }
                entries.push(InitialDocEntry {
                    title: loaded.title,
                    path: loaded.path,
                    untitled_slot: None,
                    buf: loaded.buf,
                    base_sha256: loaded.base_sha256,
                    autosave_state: loaded.autosave_state,
                });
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
        let headings = super::document_ops::initial_headings_for_buf(&entry.buf);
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
                host_uri: None,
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
        self.documents
            .values()
            .any(|d| matches!(d.autosave_state, AutosaveState::Autosaving { .. }))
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
        let min_deadline = self
            .documents
            .values()
            .filter_map(|d| d.autosave_state.deadline_ms())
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

    /// Preserves the one-open-document-per-path invariant when `saving_doc_id` saves over a
    /// target path that another live open document already claims, detaching the other document
    /// and migrating any existing autosave backup and durable sidecar to its own `untitled-{slot}`.
    pub(super) fn detach_other_open_docs_at_path(
        &mut self,
        saving_doc_id: DocId,
        target_path: &Path,
    ) {
        let target_norm = normalize_path_for_document_key(target_path);
        let mut conflicting: Vec<DocId> = self
            .documents
            .iter()
            .filter_map(|(&id, doc)| {
                (id != saving_doc_id
                    && doc
                        .path
                        .as_deref()
                        .is_some_and(|p| normalize_path_for_document_key(p) == target_norm))
                .then_some(id)
            })
            .collect();
        conflicting.sort_unstable();
        if conflicting.is_empty() {
            return;
        }
        self.autosave_worker.flush_sync();
        let old_autosave = self.autosave_dir.join(autosave_filename_for_path(target_path));
        let existing_bytes = folio_core::vfs::read(&old_autosave).ok();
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
            self.force_sync_doc_subscriptions(other_id);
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
        let mut open_ids: Vec<DocId> = self.documents.keys().copied().collect();
        open_ids.sort_unstable();

        for doc_id in open_ids {
            let due = self
                .documents
                .get(&doc_id)
                .is_some_and(|d| d.autosave_state.is_flush_due(now_ms, true));
            if due {
                self.enqueue_autosave_write_for_doc(doc_id, now_ms, mtime);
            }
        }
    }

    /// Immediately enqueues and synchronously completes atomic autosave writes for every live
    /// document with un-autosaved edits, bypassing the 1 s debounce delay (used before AppImage
    /// restart). Returns any `DocId`s that remain un-autosaved (for example due to an I/O error).
    pub(super) fn force_flush_all_dirty_autosaves_sync(&mut self) -> Vec<DocId> {
        let now_ms = self.now_ms();
        let mtime = self.mtime_override();
        let mut pending: Vec<DocId> = self
            .documents
            .iter()
            .filter_map(|(&id, doc)| {
                matches!(
                    doc.autosave_state,
                    AutosaveState::DirtyPending { .. } | AutosaveState::Autosaving { .. }
                )
                .then_some(id)
            })
            .collect();
        pending.sort_unstable();
        for &doc_id in &pending {
            self.enqueue_autosave_write_for_doc(doc_id, now_ms, mtime);
        }
        self.flush_autosave_worker_sync();
        pending
            .into_iter()
            .filter(|id| {
                self.documents.get(id).is_some_and(|doc| {
                    matches!(
                        doc.autosave_state,
                        AutosaveState::DirtyPending { .. } | AutosaveState::Autosaving { .. }
                    )
                })
            })
            .collect()
    }

    fn enqueue_autosave_write_for_doc(
        &mut self,
        doc_id: DocId,
        now_ms: u64,
        mtime: Option<SystemTime>,
    ) {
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
            return;
        };
        let Some(open) = self.documents.get_mut(&doc_id) else {
            return;
        };
        let snapshot = open.doc.snapshot();
        let doc_version = snapshot.version();
        open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
        let job_id = open.autosave_job_id;
        open.autosave_state = open.autosave_state.begin_flush(doc_version);
        open.dirty = open.autosave_state.is_dirty();
        let base_sha256 = open
            .path
            .is_some()
            .then(|| open.base_sha256.clone().unwrap_or_default());
        self.autosave_worker.submit(AutosaveCommand::WriteSnapshot {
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

    pub(super) fn handle_autosave_tick(&mut self) -> Task<Message> {
        self.flush_due_autosaves();
        Task::none()
    }

    fn clear_retry_backoff_if_no_overdue_doc(&mut self) {
        let now_ms = self.now_ms();
        let any_overdue = self
            .documents
            .values()
            .any(|d| d.autosave_state.is_flush_due(now_ms, true));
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
        if let super::ActiveOverlay::UnsavedChangesConfirm(dialog) = &mut self.overlay {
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
        let (sidecar_to_save, next_job_id) = self
            .documents
            .get_mut(&doc_id)
            .map(|open| {
                open.base_sha256 = Some(new_hash);
                open.untitled_slot = None;
                open.autosave_state = AutosaveState::Clean;
                open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
                open.dirty = false;
                (Some(open.sidecar.clone()), open.autosave_job_id)
            })
            .unwrap_or((None, 1));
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
            delete_autosave_if_exists(&old_path);
            self.autosave_worker
                .discard_doc(doc_id.0, next_job_id, old_path);
        }
        delete_autosave_if_exists(&new_autosave_path);
        self.autosave_worker
            .discard_doc(doc_id.0, next_job_id, new_autosave_path);
    }

    /// Resets `open.base_sha256` and autosave state to `Clean` and removes any path-backed
    /// autosave file after `FileSyncWorker` reloads `doc_id` cleanly from disk.
    pub(super) fn clear_autosave_on_external_reload(
        &mut self,
        doc_id: DocId,
        path: &Path,
        disk_sha256: &str,
    ) {
        let next_job_id = self
            .documents
            .get_mut(&doc_id)
            .map(|open| {
                open.base_sha256 = Some(disk_sha256.to_owned());
                open.autosave_state = AutosaveState::Clean;
                open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
                open.dirty = false;
                open.autosave_job_id
            })
            .unwrap_or(1);
        self.clear_retry_backoff_if_no_overdue_doc();
        let auto_path = self.autosave_dir.join(autosave_filename_for_path(path));
        delete_autosave_if_exists(&auto_path);
        self.autosave_worker
            .discard_doc(doc_id.0, next_job_id, auto_path);
    }

    /// Unconditionally deletes `doc_id`'s autosave file (`.md` + `.meta`, whether newer or older
    /// than the target file, path-backed or untitled), clears and deletes any untitled sidecar
    /// while preserving path-backed sidecars, and resets its autosave state without blocking on
    /// other documents' queued autosave writes.
    pub(super) fn discard_document_autosave_sync(&mut self, doc_id: DocId) {
        let autosave_path = self.autosave_path_for_doc(doc_id);
        let (untitled_sidecar_to_delete, next_job_id) = self
            .documents
            .get_mut(&doc_id)
            .map(|open| {
                open.autosave_state = AutosaveState::Clean;
                open.autosave_job_id = open.autosave_job_id.wrapping_add(1);
                open.dirty = false;
                let key = if open.path.is_none() {
                    open.sidecar = DocumentSidecar::default();
                    open.untitled_slot.as_deref().map(DocumentKey::untitled)
                } else {
                    None
                };
                (key, open.autosave_job_id)
            })
            .unwrap_or((None, 1));
        if let Some(path) = autosave_path {
            delete_autosave_if_exists(&path);
            self.autosave_worker
                .discard_doc(doc_id.0, next_job_id, path);
        }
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

    /// Renders a crisp 7×7 px circular tab status dot (`Dirty` = bold accent, `Autosaved` = muted
    /// gray, `Clean` = omitted), scaling its alpha by `veil` for Focus Veil dimming.
    pub(super) fn view_tab_save_dot(
        &self,
        tab_id: TabId,
        save_state: TabSaveState,
        veil: f32,
    ) -> Option<Element<'_, Message>> {
        let p = self.active_theme().palette();
        let (dot_id, dot_color) = match save_state {
            TabSaveState::Clean => return None,
            TabSaveState::Dirty => (tab_dirty_dot_id(tab_id), p.accent),
            TabSaveState::Autosaved => (tab_autosaved_dot_id(tab_id), p.muted_ink),
        };
        let fill = crate::kit::rgba_alpha(dot_color, veil);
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
}
