//! Cohesive state sub-structs owned by `FolioApp`.

use super::citations_ops::StoreWriteOp;
use super::{CachedImage, CloudSyncState, SettingsTab, link_ops, metadata_ops};
use crate::doc_map::DocumentMapSource;
use crate::font_preview::FontPreviewKey;
use crate::render_list::{VisibleBlockRect, VisibleCitationRect};
use crate::video_player::{LoadedVideo, VideoPlaybackSession};
use crate::workspace::{DocId, DropZone, PaneId};
use arc_swap::ArcSwap;
use crossbeam_channel::Sender;
use folio_cite::{
    CitationSearchIndex, CitationStore, FirefoxSyncWatcher, LibraryFilter, SearchHit,
};
use folio_core::KeyPrefix;
use folio_spell::PersonalDictionary;
use iced::widget::image;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

/// Non-persisted window chrome state and remembered Settings navigation tab.
#[derive(Default)]
pub(crate) struct ChromeState {
    pub(super) window_maximized: bool,
    pub(super) settings_tab: SettingsTab,
}

/// Transient pointer hover targets across panes, blocks, citations, links, and margin comments.
#[derive(Default)]
pub struct HoverState {
    pub drop: Option<(PaneId, DropZone)>,
    pub block: Option<(PaneId, VisibleBlockRect)>,
    pub block_top_edge: bool,
    pub citation: Option<(PaneId, VisibleCitationRect)>,
    pub link: Option<(PaneId, String)>,
    pub margin_comment: Option<(PaneId, usize)>,
}

impl HoverState {
    /// Clears transient hover overlays (`citation`, `link`, `margin_comment`).
    ///
    /// Preserves `block` so `BlockMenu` can keep the left drag gripper visible for
    /// Shift-click multi-block selection.
    pub fn clear_transient(&mut self) {
        self.citation = None;
        self.link = None;
        self.margin_comment = None;
    }
}

/// Decoded media handles, video playback sessions, font preview cache, and metadata abstracts.
#[derive(Default)]
pub(crate) struct MediaState {
    pub(super) image_cache: HashMap<String, CachedImage>,
    pub(super) last_images_epoch: u64,
    pub(super) video_cache: HashMap<String, LoadedVideo>,
    pub(super) video_players: HashMap<(PaneId, usize), VideoPlaybackSession>,
    pub(super) font_preview_cache: Option<(FontPreviewKey, image::Handle, u32)>,
    pub(super) metadata_editors: HashMap<DocId, metadata_ops::MetadataEditorsCache>,
    pub(super) metadata_secondary_expanded: HashMap<DocId, bool>,
}

/// Citation library store, search index, Firefox Sync state, favicons, and drawer browser state.
pub struct CitationsUiState {
    pub store: Arc<Mutex<CitationStore>>,
    pub(super) store_writer: Sender<StoreWriteOp>,
    pub search_index: Arc<ArcSwap<CitationSearchIndex>>,
    pub(super) _firefox_watcher: Option<FirefoxSyncWatcher>,
    pub(super) http_client: reqwest::Client,
    pub(super) favicon_client: reqwest::Client,
    pub(super) cloud_sync: CloudSyncState,
    pub(super) favicon_handles: HashMap<String, image::Handle>,
    pub(super) favicon_fetching: HashSet<String>,
    pub(super) favicon_missing: HashSet<String>,
    pub(super) library_filter: LibraryFilter,
    pub(super) bookmarks_query: String,
    pub(super) bookmarks_page: usize,
    pub(super) bookmarks_page_hits: Vec<SearchHit>,
}

/// Cached document-map backing source and cache invalidation keys for the left Document panel.
pub(crate) struct DocMapState {
    pub(super) source: Arc<DocumentMapSource>,
    pub(super) key: Option<(DocId, u64, super::LeftDrawer)>,
    pub(super) match_revision: u64,
}

impl Default for DocMapState {
    fn default() -> Self {
        Self {
            source: Arc::new(DocumentMapSource::empty()),
            key: None,
            match_revision: 0,
        }
    }
}

/// Active progress snapshot for a background spell `Fix All` batch job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixAllProgressState {
    pub job_id: u64,
    pub completed: usize,
    pub total: usize,
}

/// Personal dictionary, session-ignored words, and Spelling drawer focus cursor.
pub(crate) struct SpellingUiState {
    pub(super) personal_dict: PersonalDictionary,
    pub(super) session_ignore_words: HashSet<String>,
    pub(super) focused_issue_idx: Option<usize>,
    pub(super) focused_issue: Option<(usize, std::ops::Range<usize>)>,
    pub(super) fix_all_in_flight: Option<FixAllProgressState>,
}

/// Global keyboard focus, modifier state, and Emacs prefix/isearch prompts.
pub(crate) struct InputState {
    /// Active editor `PaneId` holding Iced keyboard focus (`0` when blurred or a chrome input is focused).
    pub(super) focused_editor_pane: Arc<AtomicU64>,
    pub(super) shift_held: bool,
    pub(super) active_prefix: Option<KeyPrefix>,
    pub(super) active_isearch: Option<String>,
}

/// Deterministic clock, date, and external-link overrides for headless tests and PBT.
#[derive(Default)]
pub(crate) struct TestHooks {
    pub(super) palette_clock_override: Option<u64>,
    pub(super) today_ymd_override: Option<String>,
    pub(super) external_opener: Option<link_ops::ExternalOpener>,
}
