//! Cohesive state sub-structs owned by `FolioApp`.

use super::close_confirm_ops::SaveAsPickerOverride;
use super::citations_ops::StoreWriter;
use super::transclusion_ops::TransclusionPickerOverride;
use super::{
    CachedImage, CloudSyncState, FileMenuSubmenu, LeftDrawer, RightDrawer, SettingsTab,
    focus_filter, link_ops, metadata_ops,
};
use crate::doc_map::{DocumentMapMatches, DocumentMapSource};
use crate::font_preview::FontPreviewKey;
use crate::render_list::{HoveredBlock, VisibleCitationRect};
use crate::settings::{AppSettings, PanelSettings};
use crate::video_player::{LoadedVideo, VideoPlaybackSession};
use crate::workspace::{DocId, DropZone, PaneId, PaneRect, TabId};
use arc_swap::ArcSwap;
use folio_cite::{
    BibliographyPlacement, CitationSearchIndex, CitationStore, CitationStyle, LibraryFilter,
    LocalBrowserWatcher, SearchHit,
};
use folio_core::{BlockType, KeyPrefix, TabSaveState};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use iced::widget::image;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

/// Dependency-injected boot configuration allowing `FolioApp` to launch cleanly in both
/// production desktop mode and isolated headless test / PBT harnesses.
pub struct FolioBootConfig {
    pub fonts: FontLibrary,
    pub spell_dict: Arc<SpellDictionary>,
    pub personal_dict: PersonalDictionary,
    pub cli_paths: Vec<PathBuf>,
    pub settings_path: Option<PathBuf>,
    pub citations_db_path: Option<PathBuf>,
    pub enable_firefox_watcher: bool,
    pub load_sync_creds: bool,
}

/// Snapshot of one visible leaf pane: its ID, normalized `[0.0, 1.0]^2` layout rect,
/// ordered tabs `(title, dirty)`, per-tab save states, and active tab index.
#[derive(Debug, Clone, PartialEq)]
pub struct PaneSnapshot {
    pub pane_id: PaneId,
    pub rect: PaneRect,
    pub tabs: Vec<(String, bool)>,
    pub tab_save_states: Vec<(TabId, TabSaveState)>,
    pub active_tab: usize,
}

/// Snapshot of transient chrome overlays and tab-drag state for headless model-checking oracles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OverlaySnapshot {
    pub settings_open: bool,
    pub file_menu_open: bool,
    pub is_dragging_tab: bool,
}

/// Observable single-level transclusion expansion snapshot for one `BlockData::Transclusion` block.
pub type TransclusionExpansionSnapshot =
    Result<Vec<(BlockType, String)>, folio_core::TransclusionStatus>;

/// Read-only snapshot of observable `FolioApp` UI state for headless model-checking oracles.
#[derive(Debug, Clone, PartialEq)]
pub struct FolioUiSnapshot {
    pub panes: Vec<PaneSnapshot>,
    pub focused_pane: PaneId,
    pub is_single_pane: bool,
    pub active_doc_id: Option<DocId>,
    pub active_doc_title: Option<String>,
    pub active_doc_path: Option<PathBuf>,
    pub active_doc_dirty: bool,
    pub active_doc_save_state: TabSaveState,
    pub active_doc_blocks: Vec<(BlockType, String)>,
    pub active_doc_block_ids: Vec<u64>,
    pub active_doc_block_annotations: Vec<folio_core::BlockAnnotations>,
    pub active_doc_transclusions: Vec<(usize, Option<TransclusionExpansionSnapshot>)>,
    pub active_doc_word_count: usize,
    pub active_doc_paragraph_count: usize,
    pub active_scroll_percent: u8,
    pub words_typed_today: u64,
    pub active_doc_citation_style: Option<CitationStyle>,
    pub active_doc_placement: Option<BibliographyPlacement>,
    pub active_doc_has_custom_citations: bool,
    pub active_doc_headings: Vec<(u8, String)>,
    pub default_citation_style: CitationStyle,
    pub default_placement: BibliographyPlacement,
    pub panels: PanelSettings,
    pub left_drawer_tab: LeftDrawer,
    pub right_drawer_tab: RightDrawer,
    pub overlays: OverlaySnapshot,
    pub settings_tab: SettingsTab,
    pub file_menu_sub: FileMenuSubmenu,
    pub recent_files: Vec<PathBuf>,
    pub spell_issue_count: usize,
    pub spell_issues: Vec<(usize, std::ops::Range<usize>, String)>,
    pub status_toast: String,
    pub persisted_settings: AppSettings,
}

/// Non-persisted window chrome state and remembered Settings navigation tab.
pub(crate) struct ChromeState {
    pub(super) window_maximized: bool,
    pub(super) window_size: iced::Size,
    pub(super) safe_insets: crate::platform::SafeInsets,
    pub(super) last_overlay_drawer_side: crate::responsive::OverlayDrawerSide,
    pub(super) settings_tab: SettingsTab,
    pub(super) quit_committed: bool,
    pub(super) autosave_retry_after_ms: Option<u64>,
    /// Last non-empty `(outline_open, right_panel_open)` pair remembered by `ToggleWorkbench`.
    pub(super) saved_workbench_panels: (bool, bool),
}

impl Default for ChromeState {
    fn default() -> Self {
        Self {
            window_maximized: false,
            window_size: crate::responsive::DEFAULT_WINDOW_SIZE,
            safe_insets: crate::platform::SafeInsets::default(),
            last_overlay_drawer_side: crate::responsive::OverlayDrawerSide::Left,
            settings_tab: SettingsTab::default(),
            quit_committed: false,
            autosave_retry_after_ms: None,
            saved_workbench_panels: (true, true),
        }
    }
}

/// Transient pointer hover targets across panes, blocks, citations, links, and margin comments.
#[derive(Default)]
pub struct HoverState {
    pub drop: Option<(PaneId, DropZone)>,
    pub block: Option<(PaneId, HoveredBlock)>,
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
    image_cache_order: VecDeque<String>,
    pub(super) image_loading: HashSet<String>,
    pub(super) image_failed: HashSet<String>,
    image_failed_order: VecDeque<String>,
    pub(super) file_loading: HashSet<PathBuf>,
    pub(super) image_aspects: Arc<HashMap<String, u16>>,
    pub(super) last_images_epoch: u64,
    pub(super) video_cache: HashMap<String, LoadedVideo>,
    video_cache_order: VecDeque<String>,
    pub(super) video_loading: HashSet<String>,
    pub(super) video_failed: HashSet<String>,
    video_failed_order: VecDeque<String>,
    pub(super) video_players: HashMap<(TabId, u64), VideoPlaybackSession>,
    pub(super) video_block_hints: HashMap<(TabId, u64), usize>,
    pub(super) font_preview_cache: Option<(FontPreviewKey, image::Handle, u32)>,
    pub(super) metadata_editors: HashMap<DocId, metadata_ops::MetadataEditorsCache>,
    pub(super) metadata_secondary_expanded: HashMap<DocId, bool>,
    pub(super) metadata_editor_rebuilds: u64,
    pub(super) focus_filter_cache: Option<focus_filter::FocusFilterCache>,
    pub(super) focus_filter_seq: u64,
    pub(super) focus_filter_in_flight: Option<u64>,
}

impl MediaState {
    pub(crate) const MAX_CACHED_IMAGES: usize = 256;
    pub(crate) const MAX_FAILED_IMAGES: usize = 256;
    pub(crate) const MAX_CACHED_VIDEOS: usize = 64;
    pub(crate) const MAX_FAILED_VIDEOS: usize = 256;

    /// Inserts a decoded image under the bounded session cap, returning any evicted key.
    pub(super) fn insert_cached_image(&mut self, key: String, img: CachedImage) -> Option<String> {
        self.image_failed.remove(&key);
        let (w, h) = (img.width, img.height);
        let evicted = insert_bounded_map(
            &mut self.image_cache,
            &mut self.image_cache_order,
            key.clone(),
            img,
            Self::MAX_CACHED_IMAGES,
        );
        self.update_image_aspect_entry(key, w, h, evicted.as_deref());
        evicted
    }

    /// Records a failed image probe under the bounded session cap.
    pub(super) fn record_failed_image(&mut self, key: String) {
        insert_bounded_set(
            &mut self.image_failed,
            &mut self.image_failed_order,
            key,
            Self::MAX_FAILED_IMAGES,
        );
    }

    /// Inserts a probed video under the bounded session cap, returning any evicted key.
    pub(super) fn insert_cached_video(
        &mut self,
        key: String,
        loaded: LoadedVideo,
    ) -> Option<String> {
        self.video_failed.remove(&key);
        let (w, h) = (loaded.meta.width, loaded.meta.height);
        let evicted = insert_bounded_map(
            &mut self.video_cache,
            &mut self.video_cache_order,
            key.clone(),
            loaded,
            Self::MAX_CACHED_VIDEOS,
        );
        self.update_image_aspect_entry(key, w, h, evicted.as_deref());
        evicted
    }

    fn update_image_aspect_entry(&mut self, key: String, width: u32, height: u32, evicted: Option<&str>) {
        if height == 0 && evicted.is_none() {
            return;
        }
        let mut next = (*self.image_aspects).clone();
        if let Some(old_key) = evicted
            && !self.image_cache.contains_key(old_key)
            && !self.video_cache.contains_key(old_key)
        {
            next.remove(old_key);
        }
        if height > 0 {
            let ratio = ((u64::from(width) * 100) / u64::from(height)).clamp(50, 300) as u16;
            next.insert(key, ratio);
        }
        self.image_aspects = Arc::new(next);
    }

    /// Records a failed video probe under the bounded session cap.
    pub(super) fn record_failed_video(&mut self, key: String) {
        insert_bounded_set(
            &mut self.video_failed,
            &mut self.video_failed_order,
            key,
            Self::MAX_FAILED_VIDEOS,
        );
    }
}

/// Citation library store, search index, Firefox Sync state, favicons, and drawer browser state.
pub struct CitationsUiState {
    pub store: Arc<Mutex<CitationStore>>,
    pub(super) store_writer: StoreWriter,
    pub search_index: Arc<ArcSwap<CitationSearchIndex>>,
    pub(super) firefox_watcher: Option<LocalBrowserWatcher>,
    pub(super) allow_firefox_watcher: bool,
    pub(super) favicon_client: reqwest::Client,
    pub(super) cloud_sync: CloudSyncState,
    pub(super) favicon_handles: HashMap<String, image::Handle>,
    pub(super) favicon_handles_order: VecDeque<String>,
    pub(super) favicon_fetching: HashSet<String>,
    pub(super) favicon_missing: HashSet<String>,
    pub(super) favicon_missing_order: VecDeque<String>,
    pub(super) library_filter: LibraryFilter,
    pub(super) bookmarks_query: String,
    pub(super) bookmarks_page: usize,
    pub(super) bookmarks_page_hits: Vec<SearchHit>,
}

impl CitationsUiState {
    pub(crate) const MAX_FAVICON_HANDLES: usize = 512;
    pub(crate) const MAX_FAVICON_MISSING: usize = 1024;

    /// Caches a decoded favicon handle under the bounded session cap.
    pub(super) fn insert_favicon_handle(&mut self, domain: String, handle: image::Handle) {
        self.favicon_missing.remove(&domain);
        let _ = insert_bounded_map(
            &mut self.favicon_handles,
            &mut self.favicon_handles_order,
            domain,
            handle,
            Self::MAX_FAVICON_HANDLES,
        );
    }

    /// Removes one cached favicon handle (eviction queue skips absent entries lazily).
    pub(super) fn remove_favicon_handle(&mut self, domain: &str) {
        self.favicon_handles.remove(domain);
    }

    /// Records a domain with no available favicon under the bounded session cap.
    pub(super) fn record_favicon_missing(&mut self, domain: String) {
        insert_bounded_set(
            &mut self.favicon_missing,
            &mut self.favicon_missing_order,
            domain,
            Self::MAX_FAVICON_MISSING,
        );
    }
}

fn insert_bounded_map<V>(
    map: &mut HashMap<String, V>,
    order: &mut VecDeque<String>,
    key: String,
    val: V,
    cap: usize,
) -> Option<String> {
    if let Some(slot) = map.get_mut(&key) {
        *slot = val;
        return None;
    }
    let mut last_evicted = None;
    while map.len() >= cap {
        let Some(oldest) = order.pop_front() else {
            if let Some(any_key) = map.keys().next().cloned() {
                map.remove(&any_key);
                last_evicted = Some(any_key);
            }
            break;
        };
        if map.remove(&oldest).is_some() {
            last_evicted = Some(oldest);
        }
    }
    order.push_back(key.clone());
    map.insert(key, val);
    last_evicted
}

fn insert_bounded_set(
    set: &mut HashSet<String>,
    order: &mut VecDeque<String>,
    key: String,
    cap: usize,
) {
    if set.contains(&key) {
        return;
    }
    while set.len() >= cap {
        let Some(oldest) = order.pop_front() else {
            if let Some(any_key) = set.iter().next().cloned() {
                set.remove(&any_key);
            }
            break;
        };
        set.remove(&oldest);
    }
    order.push_back(key.clone());
    set.insert(key);
}

/// Cached document-map backing source and cache invalidation keys for the left Document panel.
pub(crate) struct DocMapState {
    pub(super) source: Arc<DocumentMapSource>,
    pub(super) key: Option<(DocId, u64, super::LeftDrawer)>,
    pub(super) match_revision: u64,
    pub(super) cached_spell_matches: Option<(DocId, u64, Arc<DocumentMapMatches>)>,
}

impl Default for DocMapState {
    fn default() -> Self {
        Self {
            source: Arc::new(DocumentMapSource::empty()),
            key: None,
            match_revision: 0,
            cached_spell_matches: None,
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
    /// Cached FST suggestions `(word, dict_epoch, suggestions)` so `view()` never runs FST search.
    pub(super) cached_suggestions: Option<(String, u64, Vec<String>)>,
}

/// Armed 500 ms one-shot touch long-press state tracked on `FolioApp`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PendingTouchHold {
    pub(super) pane_id: PaneId,
    pub(super) seq: u64,
    pub(super) local_x: f32,
    pub(super) local_y: f32,
    pub(super) window_x: f32,
    pub(super) window_y: f32,
    pub(super) viewport_width: f32,
    pub(super) fired: bool,
}

/// Global keyboard focus, modifier state, and Emacs prefix/isearch prompts.
pub(crate) struct InputState {
    /// Active editor `PaneId` holding Iced keyboard focus (`0` when blurred or a chrome input is focused).
    pub(super) focused_editor_pane: Arc<AtomicU64>,
    pub(super) shift_held: bool,
    /// `true` once the user interacts via touch on the canvas, enabling hover-free active-block
    /// handles even on tablet-sized screens (`>= 680 px`). Cleared on desktop mouse hover/click.
    pub(super) last_input_was_touch: bool,
    pub(super) active_prefix: Option<KeyPrefix>,
    pub(super) active_isearch: Option<String>,
    /// Slash popup the user closed with Escape, kept closed while the same `/query` run continues.
    pub(super) slash_dismissal: Option<super::slash_autocomplete::SlashDismissal>,
    /// Ephemeral WordStar perimeter-rail HUD microstate (Ctrl hold + 180 ms dwell).
    pub(super) wordstar_hud: crate::wordstar_grammar::WordStarHudState,
    /// Ephemeral one-shot touch long-press hold timer state.
    pub(super) pending_touch_hold: Option<PendingTouchHold>,
}

/// Background live buffer for a disk-only transclusion target edited through a parent document.
///
/// Owns the target's undo/redo history and dirty flag while the target is not open in any tab.
/// Promoted directly into a tab if the user later opens the file, and saved when the parent saves.
pub(crate) struct BackgroundTransclusionTarget {
    pub(super) path: PathBuf,
    pub(super) doc: folio_core::SharedDocument,
    pub(super) dirty: bool,
}

/// Deterministic clock, date, and external-link overrides for headless tests and PBT.
#[derive(Default)]
pub(crate) struct TestHooks {
    pub(super) palette_clock_override: Option<u64>,
    pub(super) autosave_clock_ms: Option<u64>,
    pub(super) save_as_picker: Option<SaveAsPickerOverride>,
    pub(super) transclusion_picker: Option<TransclusionPickerOverride>,
    pub(super) today_ymd_override: Option<String>,
    pub(super) external_opener: Option<link_ops::ExternalOpener>,
    pub(super) local_browser_archive_override: Option<bool>,
    pub(super) mobile_oauth_deep_link_override: Option<bool>,
}
