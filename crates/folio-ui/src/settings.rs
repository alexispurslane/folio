//! Persistent user settings stored in `$XDG_CONFIG_HOME/folio/settings.json`.

use crate::app::{LeftDrawer, RightDrawer};
use crate::command_palette::PaletteUsageEntry;
use crate::render_list::FocusDimmingMode;
use crate::theme::ThemePreference;
use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::KeymapMode;
use folio_spell::{DEFAULT_GHOST_MIN_CHARS, MAX_GHOST_MIN_CHARS, MIN_GHOST_MIN_CHARS};
use folio_typo::{AlignmentMode, ArticleFont, HeadingAlignment, RasterMode, TypographyConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
#[cfg(not(target_arch = "wasm32"))]
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Current JSON schema version for persisted Folio settings.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

/// Maximum number of entries kept in the persisted `Open Recent` list.
pub const MAX_RECENT_FILES: usize = 10;

const MIN_FONT_SIZE_PX: f32 = 12.0;
const MAX_FONT_SIZE_PX: f32 = 28.0;
const MIN_MEASURE_PX: f32 = 440.0;
const MAX_MEASURE_PX: f32 = 960.0;
const MIN_LINE_HEIGHT_MULT: f32 = 1.1;
const MAX_LINE_HEIGHT_MULT: f32 = 2.4;

fn default_version() -> u32 {
    SETTINGS_SCHEMA_VERSION
}

fn default_font_size_px() -> f32 {
    TypographyConfig::default().font_size_px
}

fn default_line_height_mult() -> f32 {
    TypographyConfig::default().line_height_mult
}

fn default_measure_px() -> f32 {
    TypographyConfig::default().measure_px
}

fn default_true() -> bool {
    true
}

fn default_ghost_min_chars() -> u8 {
    DEFAULT_GHOST_MIN_CHARS as u8
}

fn default_left_drawer() -> LeftDrawer {
    LeftDrawer::Outline
}

fn default_right_drawer() -> RightDrawer {
    RightDrawer::DocumentCitations
}

/// Cross-document author metadata persisted in `settings.json`, used as the default
/// author on new margin comments and to seed new Document Metadata blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthorProfile {
    pub name: String,
    pub email: String,
    pub affiliation: String,
    pub orcid: String,
    pub website: String,
}

impl AuthorProfile {
    pub fn is_empty(&self) -> bool {
        self.name.is_empty()
            && self.email.is_empty()
            && self.affiliation.is_empty()
            && self.orcid.is_empty()
            && self.website.is_empty()
    }

    pub fn sanitized(mut self) -> Self {
        self.name = self.name.trim().to_owned();
        self.email = self.email.trim().to_owned();
        self.affiliation = self.affiliation.trim().to_owned();
        self.orcid = self.orcid.trim().to_owned();
        self.website = self.website.trim().to_owned();
        self
    }

    /// Trimmed author name for pre-filling new margin comments (empty when unset).
    pub fn default_comment_author(&self) -> String {
        self.name.trim().to_owned()
    }

    /// Trimmed author name as `Option<&str>` (`None` when blank).
    pub fn default_comment_author_opt(&self) -> Option<&str> {
        let trimmed = self.name.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }

    pub fn set_field(&mut self, field: AuthorField, value: String) {
        match field {
            AuthorField::Name => self.name = value,
            AuthorField::Email => self.email = value,
            AuthorField::Affiliation => self.affiliation = value,
            AuthorField::Orcid => self.orcid = value,
            AuthorField::Website => self.website = value,
        }
    }
}

/// Identifies one editable field inside [`AuthorProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorField {
    Name,
    Email,
    Affiliation,
    Orcid,
    Website,
}

/// Per-document citation style and bibliography placement override keyed by file path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentCitationSettings {
    pub citation_style: CitationStyle,
    pub placement: BibliographyPlacement,
}

/// OpenType and micro-typography toggles persisted as flat keys in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenTypeSettings {
    #[serde(default = "default_true")]
    pub enable_ligatures: bool,
    #[serde(default = "default_true")]
    pub enable_hyphenation: bool,
    #[serde(default = "default_true")]
    pub enable_hanging_punctuation: bool,
}

impl Default for OpenTypeSettings {
    fn default() -> Self {
        let typo = TypographyConfig::default();
        Self {
            enable_ligatures: typo.enable_ligatures,
            enable_hyphenation: typo.enable_hyphenation,
            enable_hanging_punctuation: typo.enable_hanging_punctuation,
        }
    }
}

/// Focus mode chrome toggles persisted as flat keys in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FocusChromeSettings {
    /// Whether the bottom status bar stays hidden while the workspace is in pure Focus mode
    /// (no sidebar open and a single pane). Only matters while `show_status_bar` is on.
    #[serde(default = "default_true")]
    pub hide_status_bar_in_focus: bool,
}

impl Default for FocusChromeSettings {
    fn default() -> Self {
        Self {
            hide_status_bar_in_focus: true,
        }
    }
}

/// Optional canvas guide toggles persisted as flat keys in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CanvasGuideSettings {
    /// Whether subtle horizontal soft page-break hairlines (`Page 2`, `Page 3`) appear on canvas
    /// for prose documents.
    #[serde(default)]
    pub show_page_breaks: bool,
    /// Whether export-accurate PDF page-break hairlines appear automatically on multi-page
    /// contiguous screenplay runs (default `true`; user can hide explicitly).
    #[serde(default = "default_true")]
    pub show_script_page_breaks: bool,
}

impl Default for CanvasGuideSettings {
    fn default() -> Self {
        Self {
            show_page_breaks: false,
            show_script_page_breaks: true,
        }
    }
}

/// Sidebar open/closed toggles persisted as flat keys in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelSettings {
    /// Whether the dedicated left Outline sidebar is open.
    #[serde(default)]
    pub outline_open: bool,
    /// Whether the right Inspector sidebar is open.
    #[serde(default)]
    pub right_panel_open: bool,
}

/// Destructive action confirmation toggles persisted as flat keys in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConfirmationSettings {
    /// Whether tapping a UI block Delete button opens a confirmation dialog before deleting.
    #[serde(default = "default_true")]
    pub confirm_block_delete: bool,
}

impl Default for ConfirmationSettings {
    fn default() -> Self {
        Self {
            confirm_block_delete: true,
        }
    }
}

/// Writing behavior toggles persisted as flat keys in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WritingBehaviorSettings {
    /// Whether live typing converts straight quotes and `--`/`---` into curly quotes and dashes.
    #[serde(default = "default_true")]
    pub smart_quotes: bool,
    /// Whether modified documents automatically flush atomic backups every bounded 1-second window.
    #[serde(default = "default_true")]
    pub autosave_enabled: bool,
    /// Whether spatial UI and canvas animations snap immediately to their resting state.
    #[serde(default)]
    pub reduce_motion: bool,
}

impl Default for WritingBehaviorSettings {
    fn default() -> Self {
        Self {
            smart_quotes: true,
            autosave_enabled: true,
            reduce_motion: false,
        }
    }
}

/// Publishing provider toggles persisted alongside `IntegrationSettings` as flat JSON keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PublishIntegrationSettings {
    #[serde(default = "default_true")]
    pub atproto_publishing_enabled: bool,
    #[serde(default = "default_true")]
    pub substack_publishing_enabled: bool,
}

impl Default for PublishIntegrationSettings {
    fn default() -> Self {
        Self {
            atproto_publishing_enabled: true,
            substack_publishing_enabled: true,
        }
    }
}

/// Persisted Linux AppImage auto-update preferences flattened into `IntegrationSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_update_version: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_check_updates: true,
            skipped_update_version: None,
        }
    }
}

/// External browser archive, cloud sync, publishing, and update toggles persisted as flat keys
/// in `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct IntegrationSettings {
    #[serde(default)]
    pub local_firefox_archive_enabled: bool,
    #[serde(default)]
    pub local_chrome_archive_enabled: bool,
    #[serde(default = "default_true")]
    pub firefox_sync_enabled: bool,
    #[serde(flatten)]
    pub publishing: PublishIntegrationSettings,
    #[serde(flatten)]
    pub updates: UpdateSettings,
    /// Remembered publication target IDs (`at://...` and `substack:https://...`) pre-checked
    /// in the Publish dialog for future essays.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub default_publish_publications: Vec<String>,
}

impl Default for IntegrationSettings {
    fn default() -> Self {
        Self {
            local_firefox_archive_enabled: false,
            local_chrome_archive_enabled: false,
            firefox_sync_enabled: true,
            publishing: PublishIntegrationSettings::default(),
            updates: UpdateSettings::default(),
            default_publish_publications: Vec::new(),
        }
    }
}

impl IntegrationSettings {
    /// Trims and deduplicates remembered publication AT-URIs while preserving order.
    pub fn sanitized(mut self) -> Self {
        let mut seen = std::collections::HashSet::new();
        let mut cleaned = Vec::with_capacity(self.default_publish_publications.len());
        for raw in self.default_publish_publications {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
                cleaned.push(trimmed.to_owned());
            }
        }
        self.default_publish_publications = cleaned;
        self.updates.skipped_update_version = self
            .updates
            .skipped_update_version
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self
    }
}

/// Complete set of user-configurable Folio settings persisted across launches.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    #[serde(default = "default_version")]
    pub version: u32,
    pub theme: ThemePreference,
    pub article_font: ArticleFont,
    #[serde(default = "default_font_size_px")]
    pub font_size_px: f32,
    #[serde(default = "default_line_height_mult")]
    pub line_height_mult: f32,
    #[serde(default = "default_measure_px")]
    pub measure_px: f32,
    pub alignment: AlignmentMode,
    #[serde(default)]
    pub heading_alignment: HeadingAlignment,
    #[serde(flatten)]
    pub opentype: OpenTypeSettings,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub typewriter_scroll: bool,
    /// Whether the bottom status bar displaying writing metrics is visible.
    #[serde(default = "default_true")]
    pub show_status_bar: bool,
    #[serde(flatten)]
    pub focus_chrome: FocusChromeSettings,
    pub keymap_mode: KeymapMode,
    #[serde(default)]
    pub wordstar_ring: crate::wordstar_grammar::WordStarRingMode,
    /// Default citation style applied to newly created documents and files without overrides.
    pub citation_style: CitationStyle,
    /// Default bibliography placement applied to newly created documents and files without overrides.
    pub placement: BibliographyPlacement,
    #[serde(default = "default_true")]
    pub spellcheck_enabled: bool,
    /// Minimum typed characters before inline ghost completion or autocorrect suggestions appear.
    #[serde(default = "default_ghost_min_chars")]
    pub ghost_min_chars: u8,
    #[serde(flatten)]
    pub panels: PanelSettings,
    #[serde(flatten)]
    pub canvas_guides: CanvasGuideSettings,
    #[serde(flatten)]
    pub writing: WritingBehaviorSettings,
    #[serde(flatten)]
    pub confirmations: ConfirmationSettings,
    #[serde(flatten)]
    pub integrations: IntegrationSettings,
    /// Last active tab inside the left Document sidebar (`Outline`, `Search`, `Spelling`).
    #[serde(default = "default_left_drawer")]
    pub left_drawer_tab: LeftDrawer,
    /// Last active tab inside the right Sources sidebar (`Citations`, `Library`).
    #[serde(default = "default_right_drawer")]
    pub right_drawer_tab: RightDrawer,
    /// Newest-first list of recently opened or saved document paths (capped at `MAX_RECENT_FILES`).
    pub recent_files: Vec<PathBuf>,
    /// Cross-document author metadata for margin comments and new Document Metadata blocks.
    #[serde(default, skip_serializing_if = "AuthorProfile::is_empty")]
    pub author: AuthorProfile,
    /// Per-document citation overrides saved for specific file paths.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub document_citations: BTreeMap<PathBuf, DocumentCitationSettings>,
    /// Persisted Command Palette frecency usage keyed by stable command ID string.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub command_palette_usage: BTreeMap<String, PaletteUsageEntry>,
    /// Persisted block-type picker frecency usage keyed by stable block-type key.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub block_type_usage: BTreeMap<String, PaletteUsageEntry>,
}

/// Deserialization helper that also migrates pre-sweep `"active_drawer"` keys cleanly.
#[derive(Debug, Deserialize)]
struct RawAppSettings {
    #[serde(flatten)]
    current: AppSettings,
    #[serde(default)]
    active_drawer: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        let typo = TypographyConfig::default();
        Self {
            version: SETTINGS_SCHEMA_VERSION,
            theme: ThemePreference::default(),
            article_font: typo.article_font,
            font_size_px: typo.font_size_px,
            line_height_mult: typo.line_height_mult,
            measure_px: typo.measure_px,
            alignment: typo.alignment,
            heading_alignment: typo.heading_alignment,
            opentype: OpenTypeSettings {
                enable_ligatures: typo.enable_ligatures,
                enable_hyphenation: typo.enable_hyphenation,
                enable_hanging_punctuation: typo.enable_hanging_punctuation,
            },
            raster_mode: RasterMode::default(),
            focus_dimming: FocusDimmingMode::default(),
            typewriter_scroll: false,
            show_status_bar: true,
            focus_chrome: FocusChromeSettings::default(),
            keymap_mode: KeymapMode::default(),
            wordstar_ring: crate::wordstar_grammar::WordStarRingMode::default(),
            citation_style: CitationStyle::default(),
            placement: BibliographyPlacement::default(),
            spellcheck_enabled: true,
            ghost_min_chars: default_ghost_min_chars(),
            panels: PanelSettings {
                outline_open: false,
                right_panel_open: false,
            },
            canvas_guides: CanvasGuideSettings::default(),
            writing: WritingBehaviorSettings::default(),
            confirmations: ConfirmationSettings::default(),
            integrations: IntegrationSettings::default(),
            left_drawer_tab: LeftDrawer::Outline,
            right_drawer_tab: RightDrawer::DocumentCitations,
            recent_files: Vec::new(),
            author: AuthorProfile::default(),
            document_citations: BTreeMap::new(),
            command_palette_usage: BTreeMap::new(),
            block_type_usage: BTreeMap::new(),
        }
    }
}

impl AppSettings {
    /// Clamps numeric fields to safe UI ranges, resets non-finite values to defaults,
    /// and deduplicates/caps `recent_files`.
    pub fn sanitized(mut self) -> Self {
        let defaults = Self::default();
        self.version = SETTINGS_SCHEMA_VERSION;
        self.font_size_px = if self.font_size_px.is_finite() {
            self.font_size_px.clamp(MIN_FONT_SIZE_PX, MAX_FONT_SIZE_PX)
        } else {
            defaults.font_size_px
        };
        self.measure_px = if self.measure_px.is_finite() {
            self.measure_px.clamp(MIN_MEASURE_PX, MAX_MEASURE_PX)
        } else {
            defaults.measure_px
        };
        self.line_height_mult = if self.line_height_mult.is_finite() {
            self.line_height_mult
                .clamp(MIN_LINE_HEIGHT_MULT, MAX_LINE_HEIGHT_MULT)
        } else {
            defaults.line_height_mult
        };
        self.ghost_min_chars = self
            .ghost_min_chars
            .clamp(MIN_GHOST_MIN_CHARS as u8, MAX_GHOST_MIN_CHARS as u8);

        let mut seen = HashSet::new();
        let mut cleaned = Vec::with_capacity(self.recent_files.len().min(MAX_RECENT_FILES));
        for p in self.recent_files {
            if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
                cleaned.push(p);
                if cleaned.len() >= MAX_RECENT_FILES {
                    break;
                }
            }
        }
        self.recent_files = cleaned;
        self.author = self.author.sanitized();
        self.integrations = self.integrations.sanitized();
        self.document_citations
            .retain(|path, _| !path.as_os_str().is_empty());
        self
    }

    /// Resolves effective citation settings for `path`: returns any saved per-document override,
    /// otherwise falls back to the global defaults for new documents.
    pub fn citation_settings_for_path(&self, path: Option<&Path>) -> DocumentCitationSettings {
        if let Some(p) = path
            && let Some(&override_cfg) = self.document_citations.get(p)
        {
            return override_cfg;
        }
        DocumentCitationSettings {
            citation_style: self.citation_style,
            placement: self.placement,
        }
    }

    /// Saves an explicit per-document citation override for `path`.
    pub fn set_document_citation_settings(
        &mut self,
        path: PathBuf,
        settings: DocumentCitationSettings,
    ) {
        if path.as_os_str().is_empty() {
            return;
        }
        self.document_citations.insert(path, settings);
    }

    /// Removes any saved per-document citation override for `path` so it inherits defaults again.
    pub fn clear_document_citation_settings(&mut self, path: &Path) {
        self.document_citations.remove(path);
    }

    /// Inserts or promotes `path` to the front of `recent_files`, enforcing `MAX_RECENT_FILES`.
    pub fn record_recent_file(&mut self, path: PathBuf) {
        if path.as_os_str().is_empty() {
            return;
        }
        self.recent_files.retain(|existing| existing != &path);
        self.recent_files.insert(0, path);
        self.recent_files.truncate(MAX_RECENT_FILES);
    }

    /// Clears all persisted recent-file entries.
    pub fn clear_recent_files(&mut self) {
        self.recent_files.clear();
    }

    /// Builds the `TypographyConfig` corresponding to the persisted typography settings.
    pub fn to_typography_config(&self) -> TypographyConfig {
        TypographyConfig {
            article_font: self.article_font,
            font_size_px: self.font_size_px,
            line_height_mult: self.line_height_mult,
            measure_px: self.measure_px,
            alignment: self.alignment,
            heading_alignment: self.heading_alignment,
            enable_ligatures: self.opentype.enable_ligatures,
            enable_hyphenation: self.opentype.enable_hyphenation,
            enable_hanging_punctuation: self.opentype.enable_hanging_punctuation,
            ..TypographyConfig::default()
        }
    }

    /// Loads settings from `path`, falling back to defaults if missing or invalid JSON
    /// and migrating any legacy `"active_drawer"` or pre-split `"right_drawer_tab"` values.
    pub fn load_from_path(path: &Path) -> Self {
        let Ok(raw) = folio_core::vfs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(mut value) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Self::default();
        };
        migrate_legacy_drawer_json(&mut value);
        let Ok(parsed) = serde_json::from_value::<RawAppSettings>(value) else {
            return Self::default();
        };
        let mut settings = parsed.current;
        if let Some(legacy) = parsed.active_drawer.as_deref()
            && !settings.panels.outline_open
            && !settings.panels.right_panel_open
        {
            match legacy {
                "HeadingOutline" => {
                    settings.panels.outline_open = true;
                    settings.left_drawer_tab = LeftDrawer::Outline;
                }
                "DocumentCitations" => {
                    settings.panels.right_panel_open = true;
                    settings.right_drawer_tab = RightDrawer::DocumentCitations;
                }
                "AllBookmarks" => {
                    settings.panels.right_panel_open = true;
                    settings.right_drawer_tab = RightDrawer::AllBookmarks;
                }
                "Spelling" => {
                    settings.panels.outline_open = true;
                    settings.left_drawer_tab = LeftDrawer::Spelling;
                }
                "Search" => {
                    settings.panels.outline_open = true;
                    settings.left_drawer_tab = LeftDrawer::Search;
                }
                _ => {}
            }
        }
        settings.sanitized()
    }

    /// Writes settings atomically to `path` via a sibling temporary file and rename on native
    /// targets, or via `folio_core::vfs` on `wasm32`.
    pub fn save_to_path(&self, path: &Path) -> io::Result<()> {
        let sanitized = self.clone().sanitized();
        let json = serde_json::to_string_pretty(&sanitized)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let payload = format!("{json}\n");
        #[cfg(target_arch = "wasm32")]
        {
            folio_core::vfs::write(path, payload.as_bytes())
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            let tmp_name = format!(
                ".{}.tmp.{}",
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("settings.json"),
                crate::platform::current_process_id()
            );
            let tmp_path = path.with_file_name(tmp_name);
            fs::write(&tmp_path, payload)?;
            fs::rename(&tmp_path, path)?;
            Ok(())
        }
    }

    /// Loads settings from the XDG config path (`$XDG_CONFIG_HOME/folio/settings.json`).
    pub fn load_default() -> Self {
        default_settings_path()
            .map(|p| Self::load_from_path(&p))
            .unwrap_or_default()
    }

    /// Saves settings to the XDG config path (`$XDG_CONFIG_HOME/folio/settings.json`).
    pub fn save_default(&self) -> io::Result<()> {
        let Some(path) = default_settings_path() else {
            return Ok(());
        };
        self.save_to_path(&path)
    }
}

/// Migrates older `settings.json` files where `"Search"` or `"Spelling"` lived in
/// `"right_drawer_tab"` onto the left Document panel (`"left_drawer_tab"`).
fn migrate_legacy_drawer_json(value: &mut serde_json::Value) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };
    let legacy_tab = obj
        .get("right_drawer_tab")
        .and_then(|v| v.as_str())
        .filter(|s| matches!(*s, "Search" | "Spelling"))
        .map(str::to_owned);
    if let Some(tab) = legacy_tab {
        obj.insert(
            "right_drawer_tab".to_owned(),
            serde_json::Value::String("DocumentCitations".to_owned()),
        );
        obj.entry("left_drawer_tab".to_owned())
            .or_insert_with(|| serde_json::Value::String(tab));
        let right_open = obj
            .get("right_panel_open")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let left_open = obj
            .get("outline_open")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if right_open && !left_open {
            obj.insert("outline_open".to_owned(), serde_json::Value::Bool(true));
            obj.insert(
                "right_panel_open".to_owned(),
                serde_json::Value::Bool(false),
            );
        }
    }
    if obj
        .get("right_drawer_tab")
        .is_some_and(|v| {
            !matches!(
                v.as_str(),
                Some("DocumentCitations" | "AllBookmarks" | "Entities" | "Script")
            )
        })
    {
        obj.insert(
            "right_drawer_tab".to_owned(),
            serde_json::Value::String("DocumentCitations".to_owned()),
        );
    }
    if obj
        .get("left_drawer_tab")
        .is_some_and(|v| !matches!(v.as_str(), Some("Outline" | "Search" | "Spelling")))
    {
        obj.insert(
            "left_drawer_tab".to_owned(),
            serde_json::Value::String("Outline".to_owned()),
        );
    }
}

/// Resolves the platform settings file path (`$XDG_CONFIG_HOME/folio/settings.json` on native,
/// `/folio/settings.json` on `wasm32`).
pub fn default_settings_path() -> Option<PathBuf> {
    crate::platform::default_config_dir().map(|d| d.join("settings.json"))
}
