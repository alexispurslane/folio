//! Folio Iced 0.14 application shell integrating draggable split-pane tabs,
//! direct wgpu `DocumentWidget` panes, WAL-safe Firefox bookmark sync,
//! `[@` fuzzy citation autocomplete, Hayagriva MLA/Chicago live formatting,
//! Document Citations & windowed All Bookmarks drawers, and Emacs kill-ring search.

mod app_state;
mod autosave_ops;
mod block_edit_ops;
mod block_export;
mod boot;
mod citation_editor_view;
mod citations_ops;
mod clipboard_state;
mod close_confirm_ops;
mod doc_export;
mod doc_signals;
mod document_ops;
mod file_menu_view;
mod file_sync_ops;
mod focus_filter;
mod inspector_view;
mod integrations_ops;
mod link_ops;
mod margin_comments;
mod messages;
mod metadata_ops;
mod motion_ops;
mod overlay_state;
mod overlays;
mod palette_view;
mod publish_ops;
mod publish_view;
mod responsive_ops;
pub mod entities_inspector;
pub mod script_autocomplete;
mod search_ops;
mod search_view;
mod selection_toolbar;
pub mod session_timer;
mod settings_integrations_view;
mod settings_view;
mod slash_autocomplete;
mod spell_ops;
mod substack_ops;
mod substack_wizard_view;
mod test_helpers;
mod test_oracles;
mod titlebar;
mod transclusion_edit;
mod transclusion_ops;
mod unicode_picker_ops;
mod update;
mod update_actions;
mod update_ops;
mod video_ops;
mod wasm_ops;
mod widgets;
mod wordstar_ops;
mod wordstar_view;
pub mod worker_events;
mod workspace_view;

pub use app_state::{
    CitationsUiState, FixAllProgressState, FolioBootConfig, FolioUiSnapshot, HoverState,
    OverlaySnapshot, PaneSnapshot, TransclusionExpansionSnapshot,
};
pub use autosave_ops::{
    STATUS_AUTOSAVE_INDICATOR_ID, autosave_deadline_stream_with, remaining_autosave_wait_ms,
    tab_autosaved_dot_id, tab_dirty_dot_id,
};
pub use block_export::{
    BLOCK_EXPORT_DROPDOWN_ID, BLOCK_EXPORT_HEADER_ID, BLOCK_EXPORT_TRIGGER_ID, BibExportFormat,
    BlockExportAction, BlockExportKind, TableExportFormat,
};
#[cfg(target_arch = "wasm32")]
pub use boot::run_web_app;
#[cfg(any(target_os = "android", target_os = "ios"))]
pub use boot::run_mobile_app;
pub use boot::{CliAction, cli_usage, parse_cli_args, run, run_with_paths};
pub use clipboard_state::{ClipboardKind, ClipboardTracker, block_type_accepts_inline_paste};
pub(crate) use clipboard_state::capture_blocks_from_doc;
pub use close_confirm_ops::{
    CONFIRM_DELETE_BLOCKS_CANCEL_ID, CONFIRM_DELETE_BLOCKS_CONFIRM_ID,
    CONFIRM_DELETE_BLOCKS_DONT_ASK_ID, CONFIRM_DELETE_BLOCKS_MODAL_ID, PendingCloseAction,
    SaveAsPickerOverride, UNSAVED_CHANGES_DIALOG_ID, UNSAVED_DIALOG_CANCEL_ID,
    UNSAVED_DIALOG_DISCARD_ID, UNSAVED_DIALOG_SAVE_ID, UnsavedChangesDialogState,
    UnsavedDialogAction, UnsavedDocSummary,
};
pub use file_menu_view::{
    FILE_MENU_BACK_ID, FILE_MENU_CLEAR_RECENT_ID, FILE_MENU_EXPORT_MD_ID,
    FILE_MENU_EXPORT_SUBMENU_ID, FILE_MENU_IMPORT_FOUNTAIN_ID, FILE_MENU_IMPORT_SUBMENU_ID,
    FILE_MENU_RECENT_FIRST_ID, FILE_MENU_RECENT_SUBMENU_ID,
};
pub use file_sync_ops::{
    EXTERNAL_DISK_CONFLICT_BANNER_ID, EXTERNAL_DISK_CONFLICT_KEEP_ID,
    EXTERNAL_DISK_CONFLICT_RELOAD_ID, ExternalDiskConflict, transclusion_conflict_banner_id,
    transclusion_conflict_keep_id, transclusion_conflict_reload_id,
};
pub use focus_filter::{
    FOCUS_FILTER_BAR_ID, FOCUS_FILTER_CLEAR_ID, FOCUS_FILTER_NEXT_ID, FOCUS_FILTER_PREV_ID,
};
pub use integrations_ops::{
    ATPROTO_2FA_INPUT_ID, ATPROTO_HANDLE_INPUT_ID, ATPROTO_LEGACY_SUBMIT_ID,
    ATPROTO_OAUTH_START_ID, ATPROTO_PASSWORD_INPUT_ID, ATPROTO_SIGNIN_CANCEL_ID,
    ATPROTO_TOGGLE_LEGACY_MODE_ID, AtprotoUiState, IntegrationsAction,
    PendingAtprotoDeepLinkPayload,
    SETTINGS_ATPROTO_CHECKBOX_ID, SETTINGS_ATPROTO_DISCONNECT_ID, SETTINGS_ATPROTO_SIGNIN_ID,
    SETTINGS_FIREFOX_DISCONNECT_ID, SETTINGS_FIREFOX_SIGNIN_ID, SETTINGS_FIREFOX_SYNC_CHECKBOX_ID,
    SETTINGS_LOCAL_CHROME_CHECKBOX_ID, SETTINGS_LOCAL_FIREFOX_CHECKBOX_ID,
    SETTINGS_NAV_INTEGRATIONS_ID, resolve_atproto_account_path, resolve_atproto_client_config,
    resolve_firefox_sync_path,
};
pub use messages::{ExportFormat, LibraryIndexUpdate, Message};
pub use publish_ops::{
    PUBLISH_CANCEL_ID, PUBLISH_CLOSE_ID, PUBLISH_DESCRIPTION_INPUT_ID, PUBLISH_DIALOG_ID,
    PUBLISH_REFRESH_PUBLICATIONS_ID, PUBLISH_SUBMIT_ID, PUBLISH_TITLE_INPUT_ID,
    PublicationFormatChoice, PublishDialogSnapshot, PublishRuntimeState, TITLEBAR_PUBLISH_ID,
    resolve_initial_checked_publications,
};
pub use responsive_ops::{
    ACTIVE_BLOCK_HANDLE_PILL_ID, CITATION_EDITOR_MODAL_ID, KILL_RING_MODAL_ID,
    LEFT_OVERLAY_DRAWER_CLOSE_ID, LEFT_OVERLAY_DRAWER_ID, OVERLAY_SIDEBAR_SCRIM_ID,
    RIGHT_OVERLAY_DRAWER_CLOSE_ID, RIGHT_OVERLAY_DRAWER_ID, SETTINGS_BACK_BUTTON_ID,
    SETTINGS_MODAL_CARD_ID, TITLEBAR_COMMAND_PALETTE_ID, TITLEBAR_FILE_MENU_ID,
    TITLEBAR_REDO_ID, TITLEBAR_UNDO_ID, compute_active_block_handle_pos,
};
pub use update_ops::{
    AppUpdateUiState, SETTINGS_AUTO_UPDATE_CHECKBOX_ID, SETTINGS_NAV_UPDATES_ID,
    SETTINGS_UPDATE_CHECK_NOW_ID, SETTINGS_UPDATE_INSTALL_ID, SETTINGS_UPDATE_RESTART_ID,
    STATUS_UPDATE_TRIGGER_ID, UPDATE_POPOVER_CANCEL_ID, UPDATE_POPOVER_ID,
    UPDATE_POPOVER_INSTALL_ID, UPDATE_POPOVER_LATER_ID, UPDATE_POPOVER_OPEN_RELEASE_ID,
    UPDATE_POPOVER_RESTART_ID, UPDATE_POPOVER_SKIP_ID, UpdateAction,
};
pub use substack_ops::{
    PUBLISH_SUBSTACK_NOTICE_ID, SETTINGS_SUBSTACK_ADD_ID, SETTINGS_SUBSTACK_CHECKBOX_ID,
    SETTINGS_SUBSTACK_CONNECT_ID, SETTINGS_SUBSTACK_DISCONNECT_ID, SETTINGS_SUBSTACK_EXTENSION_ID,
    SUBSTACK_ADD_SUBMIT_ID, SUBSTACK_CONNECT_CANCEL_ID, SUBSTACK_DETECT_BROWSER_ID,
    SUBSTACK_NAME_INPUT_ID, SUBSTACK_URL_INPUT_ID, SUBSTACK_WIZARD_BACK_ID,
    SUBSTACK_WIZARD_BROWSER_CHROME_ID, SUBSTACK_WIZARD_BROWSER_GECKO_ID, SUBSTACK_WIZARD_CLOSE_ID,
    SUBSTACK_WIZARD_COPY_PATH_ID, SUBSTACK_WIZARD_DIALOG_ID, SUBSTACK_WIZARD_NEXT_ID,
    SUBSTACK_WIZARD_OPEN_FOLDER_ID, SUBSTACK_WIZARD_SKIP_ID, SUBSTACK_WIZARD_STEP_CONNECT_ID,
    SUBSTACK_WIZARD_STEP_INSTALL_ID, SUBSTACK_WIZARD_STEP_OVERVIEW_ID, SubstackBrowserKind,
    SubstackUiState, SubstackWizardStep, resolve_substack_config_path,
};
pub use margin_comments::{
    BLOCK_MENU_EDIT_ALT_NOTE_ID, BLOCK_MENU_EDIT_CRITIQUE_NOTE_ID,
    BLOCK_MENU_EDIT_OMITTED_NOTE_ID, BLOCK_MENU_EDIT_SYNOPSIS_NOTE_ID,
    BLOCK_MENU_EDIT_TODO_NOTE_ID, BLOCK_MENU_FLAG_ALT_ID, BLOCK_MENU_FLAG_CRITIQUE_ID,
    BLOCK_MENU_FLAG_OMITTED_ID, BLOCK_MENU_FLAG_SYNOPSIS_ID, BLOCK_MENU_FLAG_TODO_ID,
    BLOCK_MENU_TOGGLE_ALT_ID, BLOCK_MENU_TOGGLE_CRITIQUE_ID, BLOCK_MENU_TOGGLE_OMITTED_ID,
    BLOCK_MENU_TOGGLE_SYNOPSIS_ID, BLOCK_MENU_TOGGLE_TODO_ID, BlockFlagAction, CommentEditorState,
    MARGIN_ALT_NEXT_ID, MARGIN_ALT_PREV_ID, MARGIN_ALT_SAVE_ID, MARGIN_COMMENT_AUTHOR_ID,
    MARGIN_COMMENT_EDITOR_ID, MARGIN_COMMENT_INPUT_ID, MARGIN_GUTTER_MIN_WIDE_PX,
    MarginCommentPlacement, MarginViewportSlice, VisibleCommentAnchor,
    collect_visible_comment_anchors, compute_margin_comment_placement,
    elevated_comment_card_style, margin_comment_key_binding, resting_comment_card_style,
};
pub use overlays::{
    BLOCK_MENU_COPY_ID, BLOCK_MENU_CUT_ID, BLOCK_MENU_DELETE_ID,
    BLOCK_MENU_DUAL_DIALOGUE_TOGGLE_ID, BLOCK_MENU_PASTE_BELOW_ID, BLOCK_MENU_SUBMENU_CARD_ID,
    CONTEXT_MENU_ADD_DICT_ID, CONTEXT_MENU_IGNORE_SESSION_ID, CONTEXT_MENU_SPELL_FIRST_FIX_ID,
    CONVERT_METADATA_CONFIRM_NO_ID, CONVERT_METADATA_CONFIRM_POPUP_ID,
    CONVERT_METADATA_CONFIRM_YES_ID, INSERT_PICKER_PASTE_BUTTON_ID,
};
pub use crate::render_list::{
    MetadataCardSections, document_metadata_card_height_px, resolve_metadata_card_sections,
};
pub use metadata_ops::{
    METADATA_CARD_ID, METADATA_FIELD_ABSTRACT_ID, METADATA_FIELD_AFFILIATION_ID,
    METADATA_FIELD_AUTHOR_ID, METADATA_FIELD_CONTACT_ID, METADATA_FIELD_CREDIT_ID,
    METADATA_FIELD_DATE_ID, METADATA_FIELD_DRAFT_ID, METADATA_FIELD_EMAIL_ID,
    METADATA_FIELD_KEYWORDS_ID, METADATA_FIELD_ORCID_ID, METADATA_FIELD_SUBTITLE_ID,
    METADATA_FIELD_TITLE_ID, METADATA_FIELD_WEBSITE_ID, METADATA_REFRESH_BUTTON_ID,
    METADATA_TOGGLE_SECONDARY_ID, MetadataAction, infer_document_metadata, local_today_ymd,
};
pub use motion_ops::{SETTINGS_REDUCE_MOTION_ID, TITLEBAR_WORKBENCH_ID};
pub use script_autocomplete::{
    AUTOCOMPLETE_POPUP_ID, AutocompleteTrigger, ScriptAutocompleteCandidate,
    build_script_candidates, detect_active_autocomplete_trigger,
};
pub use entities_inspector::{
    EDIT_ENTITY_ALIASES_INPUT_ID, EDIT_ENTITY_CANCEL_ID, EDIT_ENTITY_CASE_TOGGLE_ID,
    EDIT_ENTITY_CAT_CHAR_ID, EDIT_ENTITY_CAT_CONCEPT_ID, EDIT_ENTITY_CAT_LOC_ID,
    EDIT_ENTITY_CAT_TERM_ID, EDIT_ENTITY_CLEAR_ALL_ID, EDIT_ENTITY_MODAL_ID,
    EDIT_ENTITY_NAME_INPUT_ID, EDIT_ENTITY_SAVE_ID, EDIT_ENTITY_SELECT_ALL_ID,
    ENTITIES_ADD_BTN_ID, ENTITIES_FILTER_ALL_ID, ENTITIES_FILTER_CHARACTERS_ID,
    ENTITIES_FILTER_CONCEPTS_ID, ENTITIES_FILTER_LOCATIONS_ID, ENTITIES_FILTER_TERMS_ID,
    ENTITIES_SCRIPT_TIMING_ID, EditEntityModalState, EntitiesInspectorAction, EntityFilter,
    RIGHT_TAB_ENTITIES_ID,
};
pub use search_ops::{SearchPanelMode, SearchPanelState};
pub use search_view::{SEARCH_BLOCK_SCOPE_TRIGGER_ID, SearchScopeChoice};
pub use selection_toolbar::{
    MULTI_BLOCK_GRIPPER_ID, MULTI_BLOCK_SELECTION_PILL_ID, SELECTION_BOLD_BUTTON_ID,
    SELECTION_COPY_BUTTON_ID, SELECTION_CUT_BUTTON_ID, SELECTION_ITALIC_BUTTON_ID,
    SELECTION_LINK_BUTTON_ID, SELECTION_LINK_INPUT_ID, SELECTION_PASTE_BUTTON_ID,
    SELECTION_STRIKE_BUTTON_ID, SELECTION_TOOLBAR_ID, SELECTION_TOOLBAR_SCROLLER_ID,
    SELECTION_UNDERLINE_BUTTON_ID, SELECTION_UNLINK_BUTTON_ID, SelectionFormatAction,
};
pub use session_timer::{
    SESSION_TIMER_CUSTOM_APPLY_ID, SESSION_TIMER_CUSTOM_INPUT_ID, SESSION_TIMER_POPOVER_ID,
    SESSION_TIMER_PRESET_25_ID, SESSION_TIMER_PRESET_45_ID, SESSION_TIMER_RESET_ID,
    SESSION_TIMER_START_PAUSE_ID, SESSION_TIMER_TARGET_CLEAR_ID, SESSION_TIMER_TARGET_INPUT_ID,
    SESSION_TIMER_TARGET_PAGES_ID, SESSION_TIMER_TARGET_WORDS_ID, STATUS_SESSION_TIMER_TRIGGER_ID,
    SessionTarget, SessionTargetKind, SessionTimerAction, SessionTimerSnapshot, TimerMode,
    TimerRunState,
};
pub use settings_integrations_view::SETTINGS_FIREFOX_STATUS_ID;
pub use settings_view::{
    AlignmentChoice, FocusDimmingChoice, FontChoice, HeadingAlignmentChoice, KeymapChoice,
    PlacementChoice, RasterChoice, SETTINGS_CONFIRM_BLOCK_DELETE_ID, StyleChoice, ThemeChoice,
};
pub use transclusion_ops::{TransclusionPickerOverride, transclusion_change_button_id};
pub use video_ops::VideoPlayerAction;
pub use widgets::{ShortcutContext, ShortcutDispatch, ShortcutOverlayState, map_global_shortcut};
pub use worker_events::{
    CitationIndexPatch, WorkerEvent, WorkerEventStreamHandle, coalesce_worker_events,
    worker_event_stream,
};

use crate::doc_map::VIRTUAL_WINDOW_BLOCK_THRESHOLD;
use crate::doc_widget::{LiveTabModel, SharedRenderServices};
use crate::font_preview::{FontPreviewCache, FontPreviewKey, FontPreviewViewport};
use crate::kit;
use crate::settings::AppSettings;
use crate::workspace::{DocId, PaneId, TabId, WorkspaceLayout};
use app_state::{ChromeState, DocMapState, InputState, MediaState, SpellingUiState, TestHooks};
use boot::InitialDocumentBundle;
use folio_cite::{BibliographyPlacement, CitationKind, CitationStyle, ManualCitationLink};
use folio_core::{HeadingEntry, SharedDocument, extract_headings};
use folio_integrations::firefox_sync::{FirefoxSyncCredentials, PendingFxAuth};
use folio_typo::TypographyConfig;
use iced::widget::image;
use overlay_state::{ActiveDrag, ActiveOverlay};
use script_autocomplete::AutocompleteState;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedSender;

pub(super) const BOOKMARKS_PAGE_SIZE: usize = 25;

/// Which tab is active inside the left Document panel (`Outline`, `Search`, `Spelling`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum LeftDrawer {
    #[default]
    Outline,
    Search,
    Spelling,
}

/// Which tab is active inside the right Sources panel (`Citations`, `Library`, and `Entities`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum RightDrawer {
    #[default]
    DocumentCitations,
    AllBookmarks,
    #[serde(alias = "Script")]
    Entities,
}

/// Submenu expanded alongside the titlebar File dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FileMenuSubmenu {
    #[default]
    None,
    Recent,
    Import,
    Export,
}

/// Active category page inside the GNOME-style Settings modal sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Typography,
    Writing,
    Author,
    Citations,
    Integrations,
    Updates,
}

/// Firefox Sync Cloud OAuth credentials, in-flight state, and pending sign-in flow.
pub(super) struct CloudSyncState {
    pub(super) creds_path: Option<PathBuf>,
    pub(super) creds: Option<FirefoxSyncCredentials>,
    pub(super) pending_fxa: Option<PendingFxAuth>,
    pub(super) fxa_redirect_input: String,
    pub(super) fxa_error: Option<String>,
    pub(super) in_flight: bool,
}

/// Active tab drag state while dragging a tab pill across panes or drop zones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DraggedTab {
    pub(super) from_pane: PaneId,
    pub(super) from_tab_idx: usize,
    pub(super) title: String,
    /// Whether `from_pane` was already the focused pane when the drag started.
    /// Keeping a previously unfocused pane's header stable until pointer release prevents
    /// clicking an unfocused tab from shifting the document canvas underneath the pointer.
    pub(super) from_was_focused: bool,
}

/// Homologous presentation data for one row in the `[@` autocomplete popup, shared by both
/// newly typed/pasted links and pre-existing library entries so layout, spacing, and copy stay
/// identical.
pub(super) struct AutocompleteRowSpec<'a> {
    pub(super) domain: &'a str,
    pub(super) title: &'a str,
    pub(super) cite_key: &'a str,
    pub(super) source_tag: &'static str,
    pub(super) note: Option<String>,
    pub(super) badge: Option<&'static str>,
}

/// One-step manual URL/DOI option surfaced at index 0 inside `[@` autocomplete when the user
/// pastes or types a link not yet in the citation database.
#[derive(Debug, Clone)]
pub(super) struct ManualAutocompleteEntry {
    pub(super) link: ManualCitationLink,
    pub(super) preview_cite_key: String,
}

/// Active floating Emacs kill-ring fuzzy picker (`C-c y` or `M-y` outside yank chain).
#[derive(Debug, Clone)]
pub(super) struct KillRingPickerState {
    pub(super) pane_id: PaneId,
    pub(super) query: String,
}

/// Active Notion-style left-gripper drag state for block reordering.
#[derive(Debug, Clone)]
pub(super) struct BlockDragState {
    pub(super) pane_id: PaneId,
    pub(super) from_block: usize,
    pub(super) anchor_x: f32,
    pub(super) anchor_y: f32,
    /// Initial pointer window Y used to distinguish a tap (`BlockMenu`) from a drag reorder.
    /// `None` on touch until the first `FingerMoved` sample anchors the finger position.
    pub(super) start_window_y: Option<f32>,
    /// Signed offset `start_local_y - clamped_block_y` compensating when a drag begins from a
    /// handle sitting outside the dragged block's vertical bounds (such as the mobile pill above
    /// the active block). `0.0` for handles aligned beside the block.
    pub(super) grab_offset_y: Option<f32>,
    pub(super) moved: bool,
    pub(super) drop_idx: usize,
    pub(super) drop_indicator: Option<crate::render_list::DropIndicator>,
}

/// Target action mode for the unified non-fullscreen block-type popover (`+` Insert or `Ctrl+/` Convert).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockPickerMode {
    Insert { insert_at: usize },
    Convert { block_idx: usize },
}

/// Floating block-type popover opened from a hover `+` bar (`Insert`) or `Ctrl+/` (`Convert`).
#[derive(Debug, Clone)]
pub(super) struct InsertPickerState {
    pub(super) pane_id: PaneId,
    pub(super) mode: BlockPickerMode,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) query: String,
    pub(super) selected: usize,
    pub(super) clipboard_text: Option<String>,
}

impl InsertPickerState {
    pub(super) const fn is_insert(&self) -> bool {
        matches!(self.mode, BlockPickerMode::Insert { .. })
    }
}

/// How `BlockMenu` was opened, which decides both whether a floating bubble already exposes
/// Copy/Cut/Delete/Paste-below and whether dismissing the menu (or cancelling a child
/// confirmation) should preserve a real user block selection or clear a temporary single-block
/// menu highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockMenuOrigin {
    /// Opened from a wide desktop gutter gripper on an unselected block (no floating bubble,
    /// temporary single-block highlight created strictly while the menu is open).
    DesktopGutter,
    /// Opened from a wide desktop gutter gripper on an already-selected block (no floating bubble
    /// on desktop, so the menu shows Copy/Cut/Paste-below/Delete while Escape/Cancel preserves
    /// the user's pre-existing block selection).
    DesktopSelectedGutter,
    /// Opened from the focused single-block Bubble A gripper (Bubble A exposes Copy/Cut/Delete/
    /// Paste-below, temporary single-block highlight created strictly while the menu is open).
    ActiveBlockBubble,
    /// Opened while a real user block selection (Bubble B) already included the target block
    /// (Bubble B exposes Copy/Cut/Delete/Paste-below, and dismissing preserves the selection).
    SelectedBlockBubble,
}

impl BlockMenuOrigin {
    pub(super) const fn opened_from_bubble(self) -> bool {
        matches!(self, Self::ActiveBlockBubble | Self::SelectedBlockBubble)
    }

    pub(super) const fn preserves_selection_on_dismiss(self) -> bool {
        matches!(self, Self::DesktopSelectedGutter | Self::SelectedBlockBubble)
    }
}

/// Floating block action menu opened by clicking (without dragging) a block's left gripper.
#[derive(Debug, Clone)]
pub(super) struct BlockMenuState {
    pub(super) pane_id: PaneId,
    pub(super) block_idx: usize,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) query: String,
    pub(super) selected: usize,
    pub(super) open_submenu: Option<folio_core::BlockFlagKind>,
    pub(super) origin: BlockMenuOrigin,
}

/// Cursor-anchored destructive confirmation popup before erasing targeted block(s) into a
/// singleton `DocumentMetadata` block.
#[derive(Debug, Clone)]
pub(super) struct ConvertToMetadataConfirmState {
    pub(super) pane_id: PaneId,
    pub(super) targets: Vec<usize>,
    pub(super) anchor_x: f32,
    pub(super) anchor_y: f32,
    pub(super) selected_yes: bool,
}

/// Decoded handle and natural dimensions cached for a document Image block path.
pub(super) struct CachedImage {
    pub(super) handle: image::Handle,
    pub(super) width: u32,
    pub(super) height: u32,
}

/// Spelling context captured when the user right-clicks a red-underlined word.
#[derive(Debug, Clone)]
pub(super) struct ContextSpellHit {
    pub(super) block: usize,
    pub(super) raw_range: std::ops::Range<usize>,
    pub(super) word: String,
    pub(super) kind: folio_spell::SpellIssueKind,
    pub(super) suggestions: Vec<String>,
}

/// Floating right-click editor context menu.
#[derive(Debug, Clone)]
pub(super) struct ContextMenuState {
    pub(super) pane_id: PaneId,
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) has_selection: bool,
    pub(super) spell_hit: Option<ContextSpellHit>,
    pub(super) link_target: Option<String>,
}

/// Centered modal editor state for editing a stored citation's full scholarly metadata.
#[derive(Debug, Clone)]
pub(super) struct CitationEditorState {
    pub(super) cite_key: String,
    pub(super) url: String,
    pub(super) title: String,
    pub(super) authors: String,
    pub(super) date: String,
    pub(super) accessed_at: String,
    pub(super) entry_type: CitationKind,
    pub(super) container_title: String,
    pub(super) publisher: String,
    pub(super) volume: String,
    pub(super) issue: String,
    pub(super) pages: String,
    pub(super) doi: String,
    pub(super) enriching: bool,
}

/// One open Markdown document shared across any tabs/panes viewing it.
pub struct OpenDocument {
    pub id: DocId,
    pub path: Option<PathBuf>,
    pub host_uri: Option<crate::platform::HostDocumentUri>,
    pub base_sha256: Option<String>,
    pub untitled_slot: Option<String>,
    pub title: String,
    pub doc: SharedDocument,
    pub dirty: bool,
    pub autosave_state: folio_core::AutosaveState,
    pub autosave_job_id: u64,
    pub word_count: usize,
    pub paragraph_count: usize,
    pub headings: Vec<HeadingEntry>,
    pub outline_version: u64,
    pub collapsed_headings: Arc<std::collections::BTreeSet<u64>>,
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
    pub has_custom_citation_settings: bool,
    pub screenplay_page_breaks: Option<(u64, Arc<folio_typo::ScreenplayPageBreakMap>)>,
    pub sidecar: folio_core::DocumentSidecar,
}

impl OpenDocument {
    /// Stable identifier recorded in `CitationStore` for document-usage tags.
    pub fn usage_tag(&self) -> String {
        if let Some(ref p) = self.path {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(str::to_owned)
                .unwrap_or_else(|| p.display().to_string())
        } else {
            self.title.clone()
        }
    }
}

/// Root Iced application state for Folio.
pub struct FolioApp {
    pub workspace: WorkspaceLayout,
    pub documents: HashMap<DocId, OpenDocument>,
    pub tab_models: HashMap<TabId, LiveTabModel>,
    pub(super) next_doc_id: u64,
    pub services: Arc<SharedRenderServices>,

    pub settings: AppSettings,
    pub(super) system_appearance: crate::theme::SystemAppearance,
    pub typo: TypographyConfig,
    pub(super) settings_path: Option<PathBuf>,
    pub(super) autosave_dir: PathBuf,
    pub(super) sidecar_dir: PathBuf,
    pub(super) autosave_epoch: crate::platform::AutosaveInstant,
    pub(super) autosave_worker: autosave_ops::AutosaveWorker,

    pub(super) chrome: ChromeState,
    pub(super) overlay: ActiveOverlay,
    pub(super) drag: ActiveDrag,
    pub(super) hover: HoverState,
    pub search: SearchPanelState,
    pub(super) spelling: SpellingUiState,
    pub(super) doc_map: DocMapState,
    pub(super) media: MediaState,
    pub(super) font_preview_lru: FontPreviewCache,
    pub(super) block_picker_ranked_cache: Vec<folio_core::BlockType>,
    pub(super) clipboard: ClipboardTracker,
    pub(super) transclusion_targets: HashMap<PathBuf, app_state::BackgroundTransclusionTarget>,
    pub(super) external_disk_conflicts: HashMap<PathBuf, file_sync_ops::ExternalDiskConflict>,
    pub(super) dismissed_disk_conflicts: HashMap<PathBuf, String>,
    pub(super) doc_sync_sigs: HashMap<DocId, file_sync_ops::DocSyncSignature>,
    pub citations_ui: CitationsUiState,
    pub(super) atproto_ui: AtprotoUiState,
    pub(super) substack_ui: SubstackUiState,
    pub(super) publish_runtime: PublishRuntimeState,
    pub(super) app_update: AppUpdateUiState,
    pub(super) entities_inspector: entities_inspector::EntitiesInspectorState,
    pub(super) session_timer: session_timer::SessionTimerState,
    pub(super) input: InputState,
    pub(super) motion: crate::motion::MotionClock,
    pub(super) test_hooks: TestHooks,

    pub(super) words_typed_today: u64,
    pub(super) status_toast: String,

    pub(super) worker_events_tx: UnboundedSender<WorkerEvent>,
    pub(super) worker_events_stream: WorkerEventStreamHandle,
}

impl FolioApp {
    /// Recomputes `self.typo` from the single-authority `self.settings`.
    pub(super) fn sync_typography_from_settings(&mut self) {
        self.typo = self.settings.to_typography_config();
        debug_assert_eq!(self.typo, self.settings.to_typography_config());
    }

    /// Resolves the active concrete [`PaperTheme`] from the persisted preference and OS appearance.
    #[must_use]
    pub fn active_theme(&self) -> crate::theme::PaperTheme {
        self.settings.theme.resolve(self.system_appearance)
    }

    /// Returns the latest OS or browser color-scheme appearance observed by `FolioApp`.
    #[must_use]
    pub fn system_appearance(&self) -> crate::theme::SystemAppearance {
        self.system_appearance
    }

    /// Verifies core state invariants on `FolioApp` (invoked on boot, typography sync, and tests).
    pub fn check_state_invariants(&self) {
        debug_assert_eq!(self.typo, self.settings.to_typography_config());
        debug_assert!(self.chrome.safe_insets.is_valid());
        self.clipboard.check_invariants();
    }

    /// Returns the authoritative semantic kind of Folio's clipboard.
    #[must_use]
    pub fn clipboard_kind(&self) -> ClipboardKind {
        self.clipboard.kind()
    }

    /// Returns the active background spell `Fix All` progress state, if any.
    pub fn spell_fix_all_in_flight(&self) -> Option<FixAllProgressState> {
        self.spelling.fix_all_in_flight
    }

    /// Returns the currently focused spelling issue index, if any.
    pub fn focused_spelling_issue_idx(&self) -> Option<usize> {
        self.spelling.focused_issue_idx
    }

    /// Returns `true` while the cursor-anchored `ConfirmConvertToMetadata` popup is open.
    pub fn is_confirm_convert_to_metadata_open(&self) -> bool {
        self.overlay.is_confirm_convert_to_metadata()
    }

    /// Returns whether `Yes` (`true`) or `No` (`false`) is highlighted in the open
    /// `ConfirmConvertToMetadata` popup, or `None` when the popup is closed.
    pub fn confirm_convert_to_metadata_selected_yes(&self) -> Option<bool> {
        self.overlay
            .as_confirm_convert_to_metadata()
            .map(|s| s.selected_yes)
    }

    pub(super) fn is_left_drawer_open(&self, drawer: LeftDrawer) -> bool {
        self.settings.panels.outline_open && self.settings.left_drawer_tab == drawer
    }

    pub(super) fn is_right_drawer_open(&self, drawer: RightDrawer) -> bool {
        self.settings.panels.right_panel_open && self.settings.right_drawer_tab == drawer
    }

    /// Returns `(can_undo, can_redo)` for the focused pane's active document.
    pub(super) fn active_undo_redo_availability(&self) -> (bool, bool) {
        self.active_tab_model().map_or((false, false), |tab| {
            tab.doc
                .read(|doc| (doc.undo_depth() > 0, doc.redo_depth() > 0))
        })
    }

    pub(super) fn refresh_active_outline(&mut self) {
        let mut expected_key = None;
        if let Some(doc_id) = self.active_doc_id()
            && let Some(open) = self.documents.get_mut(&doc_id)
        {
            let ver = open.doc.read(|buf| {
                let ver = buf.version();
                if ver == open.outline_version {
                    return ver;
                }
                open.headings = if buf.block_count() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
                    extract_headings(buf)
                } else {
                    Vec::new()
                };
                open.outline_version = ver;
                ver
            });
            expected_key = Some((doc_id, ver, self.settings.left_drawer_tab));
        }
        if self.doc_map.key != expected_key {
            self.refresh_active_doc_map();
        }
    }

    pub(super) fn record_recent_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        self.settings.record_recent_file(path);
        self.persist_settings();
    }

    pub(super) fn ensure_font_preview_fresh(&mut self) {
        let scale = f32::from_bits(
            self.services
                .observed_scale
                .load(std::sync::atomic::Ordering::Relaxed),
        )
        .clamp(1.0, 3.0);
        let viewport = FontPreviewViewport {
            width_logical: self.responsive_metrics().font_preview_width_px(),
            height_logical: kit::FONT_PREVIEW_HEIGHT_PX,
            scale_factor: scale,
        };
        let key = FontPreviewKey::from_state(
            &self.typo,
            self.active_theme(),
            viewport.width_logical,
            viewport.height_logical,
            viewport.scale_factor,
        );
        if self
            .media
            .font_preview_cache
            .as_ref()
            .is_some_and(|(k, _, _)| *k == key)
        {
            return;
        }
        if let Some((handle, logical_h)) = self.font_preview_lru.get(&key) {
            self.media.font_preview_cache = Some((key, handle, logical_h));
            return;
        }
        if let Ok(mut layout) = self.services.layout.lock() {
            let (cached_key, handle, logical_h, _) = self.font_preview_lru.get_or_render(
                &mut layout,
                &self.typo,
                self.active_theme(),
                viewport,
            );
            self.media.font_preview_cache = Some((cached_key, handle, logical_h));
        }
    }

    pub(super) fn snapshot_settings(&self) -> AppSettings {
        self.settings.clone()
    }

    pub(super) fn window_outer_radius(&self) -> f32 {
        if self.chrome.window_maximized || crate::platform::uses_host_chrome() {
            0.0
        } else {
            10.0
        }
    }

    pub(super) fn window_inner_radius(&self) -> f32 {
        if self.chrome.window_maximized || crate::platform::uses_host_chrome() {
            0.0
        } else {
            9.0
        }
    }

    pub(super) fn persist_settings(&self) {
        if let Some(ref path) = self.settings_path {
            let _ = self.settings.save_to_path(path);
        }
    }

    /// Read-only shortcut context passed to `GlobalShortcutLayer` in `FolioApp::view()`.
    pub fn shortcut_context(&self) -> ShortcutContext {
        ShortcutContext {
            keymap_mode: self.settings.keymap_mode,
            overlay: self.overlay.shortcut_state(),
        }
    }

    /// Returns `true` when worker-polling timers are active (always `false`; workers push typed
    /// `WorkerEvent`s through `Subscription::run_with`).
    pub fn has_worker_polling_timers(&self) -> bool {
        false
    }

    /// Returns a clone of the `WorkerEvent` sender for tests and background push producers.
    pub fn worker_event_sender(&self) -> UnboundedSender<WorkerEvent> {
        self.worker_events_tx.clone()
    }
}
