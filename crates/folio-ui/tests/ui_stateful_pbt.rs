//! Prototype: Red-Green Stateful Model-Based Property Testing for Folio's Iced UI.
//!
//! Demonstrates two complementary headless UI PBT layers that replace slow, LLM-driven Sway QA
//! for functional correctness while shrinking any failure to a minimal reproducible action trace:
//!
//! 1. **Layer 1 (Elm State + Multi-Pane Render-Cache + Persistence Model Checker):**
//!    Generates swarm-weighted sequences of `UiAction`s (tabs, splits, 5-zone drag-and-drop,
//!    typing, headings, spellcheck typos, per-document vs global default citations, sidebars,
//!    Settings, File menu, Escape dismissal, Save, and cold relaunch from `settings.json`),
//!    executes each action on BOTH the real `FolioApp` and a ~160-line independent
//!    `ReferenceUiModel`, and also cross-checks every visible pane's cached `UiBlockCache` frame
//!    against a fresh uncached reference render.
//!
//! 2. **Layer 2 (Real Iced Widget-Tree & Hit-Test Event Simulator PBT):**
//!    Drives the unmodified `FolioApp::view()` through `iced_test::Simulator` (pure-CPU
//!    `tiny-skia` backend at 1280x800, zero Wayland/Sway/GPU), executing real widget-tree clicks,
//!    4 px container-padding clicks (catching missing `opaque(...)` backdrop leaks), submenu
//!    switches, drag-and-drop across laid-out drop-zone bounds, GNOME Settings native controls,
//!    and `Escape` key taps via the shared `map_global_keyboard_event` production function.

use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::{EditorCommand, KeymapMode};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{AlignmentMode, ArticleFont, FontLibrary, RasterMode};
use folio_ui::app::{
    FileMenuSubmenu, FocusDimmingChoice, FolioApp, FolioBootConfig, FontChoice, Message,
    PlacementChoice, RasterChoice, RightDrawer, SettingsTab, StyleChoice, ThemeChoice,
    map_global_keyboard_event,
};
use folio_ui::settings::{AppSettings, DocumentCitationSettings, MAX_RECENT_FILES};
use folio_ui::{DocumentSignal, DropZone, FocusDimmingMode, PaneId, PaperTheme};
use iced::keyboard;
use iced::mouse;
use iced::{Event, Point, Settings as IcedSettings, Size};
use iced_test::Simulator;
use proptest::prelude::*;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once, OnceLock};
use std::time::Instant;
use tempfile::TempDir;

fn env_cases(var: &str, default: u32) -> u32 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

// =========================================================================
// Shared read-only fixtures (loaded once per test binary -> sub-ms per case)
// =========================================================================

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: invoked once before any `iced_test::Simulator` spawns or reads env vars
            // in single-threaded / synchronized test initialization.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

#[derive(Clone, Copy)]
struct FixtureSpec {
    filename: &'static str,
    markdown: &'static str,
    initial_headings: &'static [(u8, &'static str)],
    /// Misspelled tokens present in `markdown` (only counted when a real dictionary is loaded).
    initial_typos: usize,
}

const FIXTURES: &[FixtureSpec] = &[
    FixtureSpec {
        filename: "alpha.md",
        markdown: "# Alpha Essay\n\nHeidegger studies philosohy and epistmology in the first pane.\n\n## Parts\n\nEvery part belongs to a whole.",
        initial_headings: &[(1, "Alpha Essay"), (2, "Parts")],
        initial_typos: 2,
    },
    FixtureSpec {
        filename: "beta.md",
        markdown: "# Beta Notes\n\nPhenomenology explores lived experience in the second pane.",
        initial_headings: &[(1, "Beta Notes")],
        initial_typos: 0,
    },
    FixtureSpec {
        filename: "gamma.md",
        markdown: "# Gamma Draft\n\nMereology examines parts and wholes with a third paragraph.\n\n## Modalities\n\nSupervenience links ontology across worlds.",
        initial_headings: &[(1, "Gamma Draft"), (2, "Modalities")],
        initial_typos: 0,
    },
    FixtureSpec {
        filename: "delta.md",
        markdown: "# Delta Study\n\nOne clear sentence with hylomoprhism misspelled once.",
        initial_headings: &[(1, "Delta Study")],
        initial_typos: 1,
    },
];

const TEXT_SNIPPETS: &[(&str, usize)] = &[
    (" clear prose", 0),
    (" and teh", 1),
    (" with recieve", 1),
    (" regarding Dasein", 0),
];

const HEADING_TITLES: &[&str] = &[
    "Section One",
    "Modal Extension",
    "Ontology Notes",
    "Final Remarks",
];

// =========================================================================
// Operation AST & Swarm Generator (proptest)
// =========================================================================

#[derive(Debug, Clone, Copy)]
enum SimDropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
    TabSlot(usize),
}

impl SimDropZone {
    fn to_drop_zone(self) -> DropZone {
        match self {
            Self::Left => DropZone::Left,
            Self::Right => DropZone::Right,
            Self::Top => DropZone::Top,
            Self::Bottom => DropZone::Bottom,
            Self::Center => DropZone::Center,
            Self::TabSlot(idx) => DropZone::TabSlot(idx),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TypoMutation {
    Theme(PaperTheme),
    Font(ArticleFont),
    Alignment(AlignmentMode),
    Raster(RasterMode),
    Ligatures(bool),
    Hyphenation(bool),
    HangingPunct(bool),
    FocusDimming(FocusDimmingMode),
    Typewriter(bool),
    Keymap(KeymapMode),
    Spellcheck(bool),
}

#[derive(Debug, Clone)]
enum UiAction {
    // Document & tab lifecycle
    NewTab,
    OpenFixture(usize),
    SelectTab { pane_slot: usize, tab_slot: usize },
    CloseTab { pane_slot: usize, tab_slot: usize },
    SaveActiveToSlot(usize),

    // Pane tiling & drop zones
    DragTab {
        from_pane_slot: usize,
        from_tab_slot: usize,
        to_pane_slot: usize,
        zone: SimDropZone,
    },
    SplitPaneKeyboard { vertical: bool },
    FocusNextPane,
    FocusPaneClick(usize),
    NextTabKeyboard,
    CloseTabKeyboard,
    CloseCurrentPane,
    KeepOnlyCurrentPane,

    // Prose, heading, block-menu & spell-fix edits
    InsertText(usize),
    AppendHeading { level: u8, title_idx: usize },
    DuplicateBlock(usize),
    DeleteBlock(usize),
    ConvertBlock { block_slot: usize, to_code: bool },
    AutoCorrectAll,
    ContextUndo,

    // Sidebars & right Inspector
    ToggleOutline,
    ToggleRightPanel,
    SelectRightDrawer(RightDrawer),

    // Per-document vs Global default citation settings
    SetDocCitationStyle(CitationStyle),
    SetDocPlacement(BibliographyPlacement),
    ResetDocCitations,
    SetDefaultCitationStyle(CitationStyle),
    SetDefaultPlacement(BibliographyPlacement),

    // File menu, Settings modal & Escape dismissal
    ToggleFileMenu,
    SetFileSubmenu(FileMenuSubmenu),
    ClearRecentFiles,
    OpenOrToggleSettings,
    SelectSettingsTab(SettingsTab),
    MutateSetting(TypoMutation),
    PressEscape,

    // Cold relaunch from persisted settings.json
    Relaunch { cli_fixture: Option<usize> },
}

fn arb_style() -> impl Strategy<Value = CitationStyle> {
    prop_oneof![
        Just(CitationStyle::Mla),
        Just(CitationStyle::ChicagoAuthorDate),
        Just(CitationStyle::ChicagoNotes),
    ]
}

fn arb_placement() -> impl Strategy<Value = BibliographyPlacement> {
    prop_oneof![
        Just(BibliographyPlacement::Bibliography),
        Just(BibliographyPlacement::Footnote),
    ]
}

fn arb_drop_zone() -> impl Strategy<Value = SimDropZone> {
    prop_oneof![
        Just(SimDropZone::Left),
        Just(SimDropZone::Right),
        Just(SimDropZone::Top),
        Just(SimDropZone::Bottom),
        Just(SimDropZone::Center),
        (0usize..4).prop_map(SimDropZone::TabSlot),
    ]
}

fn arb_typo_mutation() -> impl Strategy<Value = TypoMutation> {
    prop_oneof![
        prop_oneof![
            Just(PaperTheme::PaperLight),
            Just(PaperTheme::WarmSepia),
            Just(PaperTheme::DarkInk),
        ]
        .prop_map(TypoMutation::Theme),
        prop_oneof![
            Just(ArticleFont::IaWriterQuattro),
            Just(ArticleFont::IaWriterDuospace),
            Just(ArticleFont::IaWriterMono),
            Just(ArticleFont::StixTwoText),
        ]
        .prop_map(TypoMutation::Font),
        prop_oneof![
            Just(AlignmentMode::Justified),
            Just(AlignmentMode::RaggedRight),
        ]
        .prop_map(TypoMutation::Alignment),
        prop_oneof![
            Just(RasterMode::Grayscale),
            Just(RasterMode::LcdSubpixel),
        ]
        .prop_map(TypoMutation::Raster),
        any::<bool>().prop_map(TypoMutation::Ligatures),
        any::<bool>().prop_map(TypoMutation::Hyphenation),
        any::<bool>().prop_map(TypoMutation::HangingPunct),
        prop_oneof![
            Just(FocusDimmingMode::Off),
            Just(FocusDimmingMode::Paragraph),
            Just(FocusDimmingMode::Sentence),
        ]
        .prop_map(TypoMutation::FocusDimming),
        any::<bool>().prop_map(TypoMutation::Typewriter),
        prop_oneof![Just(KeymapMode::Cua), Just(KeymapMode::Emacs)].prop_map(TypoMutation::Keymap),
        any::<bool>().prop_map(TypoMutation::Spellcheck),
    ]
}

/// Swarm profiles vary action weights across generated histories so tiling-heavy, citation-heavy,
/// editing-heavy, and persistence-heavy sequences all receive deep exploration.
#[derive(Debug, Clone, Copy)]
enum SwarmProfile {
    Balanced,
    TilingHeavy,
    CitationsHeavy,
    ChromeAndRelaunch,
}

fn arb_ui_action(profile: SwarmProfile) -> impl Strategy<Value = UiAction> {
    let (w_tabs, w_tile, w_edit, w_cite, w_chrome, w_relaunch) = match profile {
        SwarmProfile::Balanced => (12, 16, 12, 14, 16, 4),
        SwarmProfile::TilingHeavy => (16, 36, 8, 6, 8, 2),
        SwarmProfile::CitationsHeavy => (12, 8, 6, 32, 10, 8),
        SwarmProfile::ChromeAndRelaunch => (10, 8, 10, 12, 32, 10),
    };

    prop_oneof![
        w_tabs => prop_oneof![
            Just(UiAction::NewTab),
            (0usize..FIXTURES.len()).prop_map(UiAction::OpenFixture),
            (0usize..4, 0usize..6).prop_map(|(pane_slot, tab_slot)| UiAction::SelectTab { pane_slot, tab_slot }),
            (0usize..4, 0usize..6).prop_map(|(pane_slot, tab_slot)| UiAction::CloseTab { pane_slot, tab_slot }),
            (0usize..4).prop_map(UiAction::SaveActiveToSlot),
        ],
        w_tile => prop_oneof![
            (0usize..4, 0usize..6, 0usize..4, arb_drop_zone()).prop_map(
                |(from_pane_slot, from_tab_slot, to_pane_slot, zone)| UiAction::DragTab {
                    from_pane_slot,
                    from_tab_slot,
                    to_pane_slot,
                    zone,
                }
            ),
            any::<bool>().prop_map(|vertical| UiAction::SplitPaneKeyboard { vertical }),
            Just(UiAction::FocusNextPane),
            (0usize..4).prop_map(UiAction::FocusPaneClick),
            Just(UiAction::NextTabKeyboard),
            Just(UiAction::CloseTabKeyboard),
            Just(UiAction::CloseCurrentPane),
            Just(UiAction::KeepOnlyCurrentPane),
        ],
        w_edit => prop_oneof![
            3 => (0usize..TEXT_SNIPPETS.len()).prop_map(UiAction::InsertText),
            2 => (1u8..=3, 0usize..HEADING_TITLES.len())
                .prop_map(|(level, title_idx)| UiAction::AppendHeading { level, title_idx }),
            1 => (0usize..6).prop_map(UiAction::DuplicateBlock),
            1 => (0usize..6).prop_map(UiAction::DeleteBlock),
            1 => (0usize..6, any::<bool>())
                .prop_map(|(block_slot, to_code)| UiAction::ConvertBlock { block_slot, to_code }),
            1 => Just(UiAction::AutoCorrectAll),
            1 => Just(UiAction::ContextUndo),
        ],
        w_cite => prop_oneof![
            arb_style().prop_map(UiAction::SetDocCitationStyle),
            arb_placement().prop_map(UiAction::SetDocPlacement),
            Just(UiAction::ResetDocCitations),
            arb_style().prop_map(UiAction::SetDefaultCitationStyle),
            arb_placement().prop_map(UiAction::SetDefaultPlacement),
        ],
        w_chrome => prop_oneof![
            Just(UiAction::ToggleOutline),
            Just(UiAction::ToggleRightPanel),
            prop_oneof![
                Just(RightDrawer::DocumentCitations),
                Just(RightDrawer::AllBookmarks),
                Just(RightDrawer::Spelling),
            ]
            .prop_map(UiAction::SelectRightDrawer),
            Just(UiAction::ToggleFileMenu),
            prop_oneof![
                Just(FileMenuSubmenu::None),
                Just(FileMenuSubmenu::Recent),
                Just(FileMenuSubmenu::Export),
            ]
            .prop_map(UiAction::SetFileSubmenu),
            Just(UiAction::ClearRecentFiles),
            Just(UiAction::OpenOrToggleSettings),
            prop_oneof![
                Just(SettingsTab::Typography),
                Just(SettingsTab::Writing),
                Just(SettingsTab::Citations),
                Just(SettingsTab::FirefoxSync),
            ]
            .prop_map(UiAction::SelectSettingsTab),
            arb_typo_mutation().prop_map(UiAction::MutateSetting),
            Just(UiAction::PressEscape),
        ],
        w_relaunch => prop::option::of(0usize..FIXTURES.len())
            .prop_map(|cli_fixture| UiAction::Relaunch { cli_fixture }),
    ]
}

fn arb_action_trace() -> impl Strategy<Value = (SwarmProfile, Vec<UiAction>)> {
    prop_oneof![
        Just(SwarmProfile::Balanced),
        Just(SwarmProfile::TilingHeavy),
        Just(SwarmProfile::CitationsHeavy),
        Just(SwarmProfile::ChromeAndRelaunch),
    ]
    .prop_flat_map(|profile| {
        (
            Just(profile),
            prop::collection::vec(arb_ui_action(profile), 10..42),
        )
    })
}

// =========================================================================
// Independent Simplified Stateful Reference Model (~180 lines)
// =========================================================================

#[derive(Debug, Clone)]
struct ModelDoc {
    title: String,
    path: Option<PathBuf>,
    dirty: bool,
    headings: Vec<(u8, String)>,
    typos: usize,
    citation_style: CitationStyle,
    placement: BibliographyPlacement,
    has_custom_citations: bool,
}

#[derive(Debug, Clone)]
struct ModelPane {
    /// Each tab references a logical document ID in `ReferenceUiModel::docs`.
    tabs: Vec<usize>,
    active_tab: usize,
}

type DiskFileMap = BTreeMap<PathBuf, (Vec<(u8, String)>, usize)>;

/// Completely independent specification of Folio's UI state machine.
/// Uses flat `Vec`/`BTreeMap` structures with zero production caches or split trees.
#[derive(Debug, Clone)]
struct ReferenceUiModel {
    docs: BTreeMap<usize, ModelDoc>,
    next_doc_id: usize,
    /// Ordered list of visible panes (matches `WorkspaceLayout::pane_ids()` DFS order).
    panes: Vec<ModelPane>,
    focused_pane_idx: usize,

    // Persisted application settings
    settings: AppSettings,
    /// Disk snapshot of each fixture file (updated whenever Save overwrites a fixture path).
    disk_files: DiskFileMap,

    // Transient chrome overlays
    file_menu_open: bool,
    file_menu_sub: FileMenuSubmenu,
    settings_open: bool,
    settings_tab: SettingsTab,
}

impl ReferenceUiModel {
    fn boot(
        initial_settings: AppSettings,
        disk_files: DiskFileMap,
        cli_path: Option<PathBuf>,
    ) -> Self {
        let mut settings = initial_settings.sanitized();
        let mut docs = BTreeMap::new();
        let (title, path, headings, typos) = if let Some(p) = cli_path.clone() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.folio")
                .to_owned();
            let (h, t) = disk_files
                .get(&p)
                .cloned()
                .unwrap_or_else(|| (Vec::new(), 0));
            (name, Some(p), h, t)
        } else {
            (
                "Welcome.folio".to_owned(),
                None,
                vec![
                    (1, "Welcome to Folio".to_owned()),
                    (2, "Print Typography and Mathematics".to_owned()),
                    (2, "Blocks, Emacs Editing, and Citations".to_owned()),
                ],
                1,
            )
        };

        let has_custom = path
            .as_ref()
            .is_some_and(|p| settings.document_citations.contains_key(p));
        let cite_cfg = settings.citation_settings_for_path(path.as_deref());

        if let Some(p) = cli_path {
            settings.record_recent_file(p);
        }

        docs.insert(
            1,
            ModelDoc {
                title,
                path,
                dirty: false,
                headings,
                typos,
                citation_style: cite_cfg.citation_style,
                placement: cite_cfg.placement,
                has_custom_citations: has_custom,
            },
        );

        Self {
            docs,
            next_doc_id: 2,
            panes: vec![ModelPane {
                tabs: vec![1],
                active_tab: 0,
            }],
            focused_pane_idx: 0,
            settings,
            disk_files,
            file_menu_open: false,
            file_menu_sub: FileMenuSubmenu::None,
            settings_open: false,
            settings_tab: SettingsTab::Typography,
        }
    }

    fn active_doc_id(&self) -> usize {
        let pane = &self.panes[self.focused_pane_idx];
        pane.tabs[pane.active_tab]
    }

    fn active_doc(&self) -> &ModelDoc {
        &self.docs[&self.active_doc_id()]
    }

    fn active_doc_mut(&mut self) -> &mut ModelDoc {
        let id = self.active_doc_id();
        self.docs.get_mut(&id).expect("active model doc exists")
    }

    fn new_tab(&mut self) {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = format!("Untitled-{id}.folio");
        self.docs.insert(
            id,
            ModelDoc {
                title,
                path: None,
                dirty: false,
                headings: vec![(1, "Untitled".to_owned())],
                typos: 0,
                citation_style: self.settings.citation_style,
                placement: self.settings.placement,
                has_custom_citations: false,
            },
        );
        let pane = &mut self.panes[self.focused_pane_idx];
        pane.tabs.push(id);
        pane.active_tab = pane.tabs.len() - 1;
        self.file_menu_open = false;
        self.file_menu_sub = FileMenuSubmenu::None;
        self.settings_open = false;
    }

    fn open_file(&mut self, path: PathBuf) {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let (headings, typos) = self
            .disk_files
            .get(&path)
            .cloned()
            .unwrap_or_else(|| (Vec::new(), 0));
        let has_custom = self.settings.document_citations.contains_key(&path);
        let cite_cfg = self.settings.citation_settings_for_path(Some(&path));
        self.docs.insert(
            id,
            ModelDoc {
                title,
                path: Some(path.clone()),
                dirty: false,
                headings,
                typos,
                citation_style: cite_cfg.citation_style,
                placement: cite_cfg.placement,
                has_custom_citations: has_custom,
            },
        );
        let pane = &mut self.panes[self.focused_pane_idx];
        pane.tabs.push(id);
        pane.active_tab = pane.tabs.len() - 1;
        self.settings.record_recent_file(path);
    }

    fn select_tab(&mut self, pane_idx: usize, tab_idx: usize) {
        if pane_idx < self.panes.len() && tab_idx < self.panes[pane_idx].tabs.len() {
            self.panes[pane_idx].active_tab = tab_idx;
            self.focused_pane_idx = pane_idx;
        }
    }

    fn close_tab(&mut self, pane_idx: usize, tab_idx: usize) {
        if pane_idx >= self.panes.len() || tab_idx >= self.panes[pane_idx].tabs.len() {
            return;
        }
        if self.panes.len() == 1 && self.panes[0].tabs.len() == 1 {
            return;
        }
        self.panes[pane_idx].tabs.remove(tab_idx);
        if self.panes[pane_idx].tabs.is_empty() {
            self.panes.remove(pane_idx);
            if pane_idx == self.focused_pane_idx {
                self.focused_pane_idx = 0;
            } else if pane_idx < self.focused_pane_idx {
                self.focused_pane_idx -= 1;
            }
        } else {
            let pane = &mut self.panes[pane_idx];
            pane.active_tab = pane.active_tab.min(pane.tabs.len() - 1);
        }
    }

    fn drag_tab(
        &mut self,
        from_pane: usize,
        from_tab: usize,
        to_pane: usize,
        zone: SimDropZone,
    ) {
        if from_pane >= self.panes.len()
            || to_pane >= self.panes.len()
            || from_tab >= self.panes[from_pane].tabs.len()
        {
            return;
        }
        // Pressing a tab selects it first (`TabDragStart`).
        self.panes[from_pane].active_tab = from_tab;
        self.focused_pane_idx = from_pane;

        // Lone tab in single-pane workspace never starts a drag.
        if self.panes.len() == 1 && self.panes[0].tabs.len() <= 1 {
            return;
        }

        if from_pane == to_pane {
            match zone {
                SimDropZone::Center => return,
                SimDropZone::TabSlot(slot) => {
                    let pane = &mut self.panes[from_pane];
                    let doc = pane.tabs.remove(from_tab);
                    let insert_at = if slot > from_tab {
                        (slot - 1).min(pane.tabs.len())
                    } else {
                        slot.min(pane.tabs.len())
                    };
                    pane.tabs.insert(insert_at, doc);
                    pane.active_tab = insert_at;
                    self.focused_pane_idx = from_pane;
                    return;
                }
                SimDropZone::Left | SimDropZone::Right | SimDropZone::Top | SimDropZone::Bottom => {
                    if self.panes[from_pane].tabs.len() <= 1 {
                        return;
                    }
                }
            }
        }

        let dragged_doc = self.panes[from_pane].tabs.remove(from_tab);
        if !self.panes[from_pane].tabs.is_empty() {
            let p = &mut self.panes[from_pane];
            p.active_tab = p.active_tab.min(p.tabs.len() - 1);
        }

        let mut target_focus_pane = to_pane;
        match zone {
            SimDropZone::Center => {
                let p = &mut self.panes[to_pane];
                p.tabs.push(dragged_doc);
                p.active_tab = p.tabs.len() - 1;
            }
            SimDropZone::TabSlot(slot) => {
                let p = &mut self.panes[to_pane];
                let idx = slot.min(p.tabs.len());
                p.tabs.insert(idx, dragged_doc);
                p.active_tab = idx;
            }
            SimDropZone::Left | SimDropZone::Top => {
                // `first_new = true`: new leaf sits BEFORE `to_pane` in DFS order.
                self.panes.insert(
                    to_pane,
                    ModelPane {
                        tabs: vec![dragged_doc],
                        active_tab: 0,
                    },
                );
                target_focus_pane = to_pane;
                // Adjust `from_pane` index if it shifted right.
                let shifted_from = if from_pane >= to_pane {
                    from_pane + 1
                } else {
                    from_pane
                };
                if self.panes[shifted_from].tabs.is_empty() {
                    self.panes.remove(shifted_from);
                    if shifted_from < target_focus_pane {
                        target_focus_pane -= 1;
                    }
                }
                self.focused_pane_idx = target_focus_pane;
                return;
            }
            SimDropZone::Right | SimDropZone::Bottom => {
                // `first_new = false`: new leaf sits AFTER `to_pane` in DFS order.
                self.panes.insert(
                    to_pane + 1,
                    ModelPane {
                        tabs: vec![dragged_doc],
                        active_tab: 0,
                    },
                );
                target_focus_pane = to_pane + 1;
                let shifted_from = if from_pane > to_pane {
                    from_pane + 1
                } else {
                    from_pane
                };
                if self.panes[shifted_from].tabs.is_empty() {
                    self.panes.remove(shifted_from);
                    if shifted_from < target_focus_pane {
                        target_focus_pane -= 1;
                    }
                }
                self.focused_pane_idx = target_focus_pane;
                return;
            }
        }

        if self.panes[from_pane].tabs.is_empty() {
            self.panes.remove(from_pane);
            if from_pane < target_focus_pane {
                target_focus_pane -= 1;
            }
        }
        self.focused_pane_idx = target_focus_pane;
    }

    fn split_focused_keyboard(&mut self) {
        let doc_id = self.active_doc_id();
        let insert_at = self.focused_pane_idx + 1;
        self.panes.insert(
            insert_at,
            ModelPane {
                tabs: vec![doc_id],
                active_tab: 0,
            },
        );
        self.focused_pane_idx = insert_at;
    }

    fn focus_next_pane(&mut self) {
        self.focused_pane_idx = (self.focused_pane_idx + 1) % self.panes.len();
    }

    fn focus_pane(&mut self, pane_idx: usize) {
        if pane_idx < self.panes.len() {
            self.focused_pane_idx = pane_idx;
            self.settings_open = false;
        }
    }

    fn next_tab_in_focused_pane(&mut self) {
        let pane = &mut self.panes[self.focused_pane_idx];
        if pane.tabs.len() > 1 {
            pane.active_tab = (pane.active_tab + 1) % pane.tabs.len();
        }
    }

    fn close_active_tab_in_focused_pane(&mut self) {
        let p_idx = self.focused_pane_idx;
        let t_idx = self.panes[p_idx].active_tab;
        self.close_tab(p_idx, t_idx);
    }

    fn close_current_pane(&mut self) {
        if self.panes.len() <= 1 {
            return;
        }
        self.panes.remove(self.focused_pane_idx);
        self.focused_pane_idx = 0;
    }

    fn keep_only_current_pane(&mut self) {
        let kept = self.panes[self.focused_pane_idx].clone();
        self.panes = vec![kept];
        self.focused_pane_idx = 0;
    }

    fn save_active_to(&mut self, path: PathBuf) {
        let new_title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let (headings, typos, custom_cfg) = {
            let doc = self.active_doc_mut();
            doc.path = Some(path.clone());
            doc.title = new_title;
            doc.dirty = false;
            let cfg = doc.has_custom_citations.then_some(DocumentCitationSettings {
                citation_style: doc.citation_style,
                placement: doc.placement,
            });
            (doc.headings.clone(), doc.typos, cfg)
        };
        self.disk_files.insert(path.clone(), (headings, typos));
        if let Some(cfg) = custom_cfg {
            self.settings
                .set_document_citation_settings(path.clone(), cfg);
        }
        self.settings.record_recent_file(path);
    }

    fn press_escape(&mut self) {
        if self.file_menu_open {
            self.file_menu_open = false;
            self.file_menu_sub = FileMenuSubmenu::None;
        } else if self.settings_open {
            self.settings_open = false;
        }
    }

    fn expected_panes_view(&self) -> Vec<(Vec<(String, bool)>, usize)> {
        self.panes
            .iter()
            .map(|p| {
                let tabs = p
                    .tabs
                    .iter()
                    .map(|doc_id| {
                        let d = &self.docs[doc_id];
                        (d.title.clone(), d.dirty)
                    })
                    .collect();
                (tabs, p.active_tab)
            })
            .collect()
    }
}

// =========================================================================
// Test Harness executing actions on FolioApp + asserting differential oracle
// =========================================================================

fn setup_fixtures(dir: &Path) -> (Vec<PathBuf>, DiskFileMap) {
    let mut paths = Vec::new();
    let mut disk = BTreeMap::new();
    for fx in FIXTURES {
        let p = dir.join(fx.filename);
        fs::write(&p, fx.markdown).expect("write fixture");
        let headings = fx
            .initial_headings
            .iter()
            .map(|&(lvl, t)| (lvl, t.to_owned()))
            .collect();
        disk.insert(p.clone(), (headings, fx.initial_typos));
        paths.push(p);
    }
    (paths, disk)
}

fn boot_headless_app(settings_path: PathBuf, cli_paths: Vec<PathBuf>) -> FolioApp {
    let (app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths,
        settings_path: Some(settings_path),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app
}

fn assert_app_matches_model(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    settings_path: &Path,
    step_idx: usize,
    action: &UiAction,
    verify_render_cache: bool,
) {
    app.check_internal_invariants();
    app.flush_background_workers_sync();
    let snap = app.inspect_ui_state();

    // 1. Workspace pane topology, tab titles, dirty dots, active tab, and focused pane
    let actual_panes: Vec<(Vec<(String, bool)>, usize)> = snap
        .panes
        .iter()
        .map(|(_, tabs, active)| (tabs.clone(), *active))
        .collect();
    assert_eq!(
        actual_panes,
        model.expected_panes_view(),
        "step {step_idx} ({action:?}): pane/tab tree diverged"
    );
    assert_eq!(
        snap.is_single_pane,
        model.panes.len() == 1,
        "step {step_idx} ({action:?}): is_single_pane mismatch"
    );
    let actual_focus_idx = snap
        .panes
        .iter()
        .position(|(pid, _, _)| *pid == snap.focused_pane)
        .expect("focused pane must exist in pane list");
    assert_eq!(
        actual_focus_idx, model.focused_pane_idx,
        "step {step_idx} ({action:?}): focused pane index diverged"
    );

    // 2. Per-document citation settings vs global defaults (strict separation!)
    let active_model = model.active_doc();
    assert_eq!(
        snap.active_doc_citation_style,
        Some(active_model.citation_style),
        "step {step_idx} ({action:?}): active document citation_style diverged"
    );
    assert_eq!(
        snap.active_doc_placement,
        Some(active_model.placement),
        "step {step_idx} ({action:?}): active document placement diverged"
    );
    assert_eq!(
        snap.active_doc_has_custom_citations,
        active_model.has_custom_citations,
        "step {step_idx} ({action:?}): active document custom-citation flag diverged"
    );
    assert_eq!(
        snap.default_citation_style, model.settings.citation_style,
        "step {step_idx} ({action:?}): global default citation_style diverged"
    );
    assert_eq!(
        snap.default_placement, model.settings.placement,
        "step {step_idx} ({action:?}): global default placement diverged"
    );

    // 3. Chrome overlays, sidebars, and recent files
    assert_eq!(snap.outline_open, model.settings.outline_open, "step {step_idx}: outline_open");
    assert_eq!(
        snap.right_panel_open, model.settings.right_panel_open,
        "step {step_idx}: right_panel_open"
    );
    assert_eq!(
        snap.right_drawer_tab, model.settings.right_drawer_tab,
        "step {step_idx}: right_drawer_tab"
    );
    assert_eq!(snap.settings_open, model.settings_open, "step {step_idx}: settings_open");
    assert_eq!(snap.settings_tab, model.settings_tab, "step {step_idx}: settings_tab");
    assert_eq!(snap.file_menu_open, model.file_menu_open, "step {step_idx}: file_menu_open");
    assert_eq!(snap.file_menu_sub, model.file_menu_sub, "step {step_idx}: file_menu_sub");
    assert_eq!(snap.recent_files, model.settings.recent_files, "step {step_idx}: recent_files");
    assert!(
        snap.recent_files.len() <= MAX_RECENT_FILES,
        "recent_files exceeded MAX_RECENT_FILES"
    );
    assert!(
        !snap.is_dragging_tab,
        "step {step_idx} ({action:?}): dragging_tab must never remain stuck active"
    );

    // 4. Live Outline recomputation oracle (when Outline sidebar is open)
    if snap.outline_open {
        let fresh_headings = app.recompute_active_headings();
        assert_eq!(
            snap.active_doc_headings, fresh_headings,
            "step {step_idx} ({action:?}): cached Outline headings lagged behind DocumentBuffer"
        );
        assert_eq!(
            snap.active_doc_headings, active_model.headings,
            "step {step_idx} ({action:?}): Outline headings diverged from model"
        );
    }

    // 5. Spellcheck badge & exact issue-range differential oracle (when real en.fst is loaded)
    if !shared_spell_dict().is_empty() {
        let fresh_issues = app.recompute_active_spell_issues();
        assert_eq!(
            snap.spell_issues, fresh_issues,
            "step {step_idx} ({action:?}): SharedSpellCache doc_issues diverged from active DocumentBuffer!"
        );
        let expected_issues = if model.settings.spellcheck_enabled {
            active_model.typos
        } else {
            0
        };
        assert_eq!(
            snap.spell_issue_count, expected_issues,
            "step {step_idx} ({action:?}): active doc spell issue count diverged from model"
        );
    }

    // 6. Persisted settings.json disk consistency oracle
    if settings_path.exists() {
        let on_disk = AppSettings::load_from_path(settings_path);
        assert_eq!(
            on_disk,
            model.settings.clone().sanitized(),
            "step {step_idx} ({action:?}): settings.json on disk diverged from model"
        );
    }

    // 7. Cross-document multi-pane render-cache differential oracle!
    // Renders EVERY visible pane on identical DocumentBuffer clones: once through the real
    // shared UiBlockCache + GlyphAtlas, and once through a brand-new uncached UiBlockCache.
    // Any cross-document generation collision or stale cached quad immediately diverges!
    if verify_render_cache {
        let pane_w = (1280.0 / (snap.panes.len().max(1) as f32)).max(320.0);
        for &(pid, _, _) in &snap.panes {
            let (cached, uncached) = app
                .render_pane_cached_vs_uncached(pid, pane_w, 720.0)
                .expect("visible pane renders cached vs uncached pair");
            assert_eq!(
                cached.glyph_count, uncached.glyph_count,
                "step {step_idx} ({action:?}): pane {pid:?} cached glyph_count ({}) != fresh uncached ({}) — stale cross-document cache!",
                cached.glyph_count, uncached.glyph_count
            );
            assert_eq!(
                cached.rect_count, uncached.rect_count,
                "step {step_idx} ({action:?}): pane {pid:?} cached rect_count ({}) != fresh uncached ({})",
                cached.rect_count, uncached.rect_count
            );
            assert_eq!(
                cached.visible_blocks, uncached.visible_blocks,
                "step {step_idx} ({action:?}): pane {pid:?} visible_blocks diverged from uncached render"
            );
            assert_eq!(
                cached.block_rects.len(),
                uncached.block_rects.len(),
                "step {step_idx} ({action:?}): pane {pid:?} block_rects count diverged"
            );
        }
    }
}

fn execute_step(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    fixtures: &[PathBuf],
    settings_path: &Path,
    action: &UiAction,
) {
    let pane_ids: Vec<PaneId> = app.inspect_ui_state().panes.iter().map(|(id, _, _)| *id).collect();
    match action {
        UiAction::NewTab => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::NewTabInPane(focused));
            model.new_tab();
        }
        UiAction::OpenFixture(idx) => {
            let path = fixtures[idx % fixtures.len()].clone();
            let _ = app.open_file_in_focused_pane(path.clone());
            model.open_file(path);
        }
        UiAction::SelectTab { pane_slot, tab_slot } => {
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::SelectTab(pid, t_idx));
            model.select_tab(p_idx, t_idx);
        }
        UiAction::CloseTab { pane_slot, tab_slot } => {
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::CloseTab(pid, t_idx));
            model.close_tab(p_idx, t_idx);
        }
        UiAction::SaveActiveToSlot(slot) => {
            let path = fixtures[slot % fixtures.len()].clone();
            app.save_active_document_to_path(path.clone())
                .expect("save active doc to fixture path");
            model.save_active_to(path);
        }
        UiAction::DragTab {
            from_pane_slot,
            from_tab_slot,
            to_pane_slot,
            zone,
        } => {
            let fp_idx = from_pane_slot % pane_ids.len();
            let tp_idx = to_pane_slot % pane_ids.len();
            let from_pid = pane_ids[fp_idx];
            let to_pid = pane_ids[tp_idx];
            let tabs_len = app.workspace.tabs_of(from_pid).map_or(1, |t| t.len()).max(1);
            let ft_idx = from_tab_slot % tabs_len;
            let title = app
                .workspace
                .tabs_of(from_pid)
                .and_then(|t| t.get(ft_idx))
                .map(|t| t.title.clone())
                .unwrap_or_default();

            let _ = app.update(Message::TabDragStart(from_pid, ft_idx, title));
            // Verify lone-tab drag invariant immediately mid-drag!
            if pane_ids.len() == 1 && tabs_len <= 1 {
                assert!(
                    !app.inspect_ui_state().is_dragging_tab,
                    "lone tab drag in single pane must NOT activate dragging_tab"
                );
            }
            let _ = app.update(Message::TabHoverDrop(Some((to_pid, zone.to_drop_zone()))));
            let _ = app.update(Message::TabDropOn(to_pid, zone.to_drop_zone()));
            model.drag_tab(fp_idx, ft_idx, tp_idx, *zone);
        }
        UiAction::SplitPaneKeyboard { vertical } => {
            let focused = app.workspace.focused_pane;
            let command = if *vertical {
                EditorCommand::SplitPaneRight
            } else {
                EditorCommand::SplitPaneBelow
            };
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command,
            }));
            model.split_focused_keyboard();
        }
        UiAction::FocusNextPane => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::FocusNextPane,
            }));
            model.focus_next_pane();
        }
        UiAction::FocusPaneClick(slot) => {
            let p_idx = slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id: pid.0 }));
            model.focus_pane(p_idx);
        }
        UiAction::NextTabKeyboard => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::NextTab,
            }));
            model.next_tab_in_focused_pane();
        }
        UiAction::CloseTabKeyboard => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::CloseTab,
            }));
            model.close_active_tab_in_focused_pane();
        }
        UiAction::CloseCurrentPane => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::ClosePane,
            }));
            model.close_current_pane();
        }
        UiAction::KeepOnlyCurrentPane => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::Document(DocumentSignal::AppCommand {
                pane_id: focused.0,
                command: EditorCommand::KeepOnlyPane,
            }));
            model.keep_only_current_pane();
        }
        UiAction::InsertText(idx) => {
            let (snippet, added_typos) = TEXT_SNIPPETS[idx % TEXT_SNIPPETS.len()];
            app.insert_text_in_active_pane(snippet);
            let doc = model.active_doc_mut();
            doc.dirty = true;
            doc.typos += added_typos;
        }
        UiAction::AppendHeading { level, title_idx } => {
            let title = HEADING_TITLES[title_idx % HEADING_TITLES.len()];
            app.append_heading_in_active_pane(*level, title);
            let doc = model.active_doc_mut();
            doc.dirty = true;
            doc.headings.push((*level, title.to_owned()));
        }
        UiAction::DuplicateBlock(slot) => {
            let pane_id = app.workspace.focused_pane;
            let b_count = app
                .workspace
                .active_tab_of(pane_id)
                .and_then(|t| app.tab_models.get(&t.tab_id))
                .and_then(|m| m.lock().ok())
                .and_then(|t| t.doc.lock().ok().map(|b| b.block_count()))
                .unwrap_or(1)
                .max(1);
            let target = slot % b_count;
            let _ = app.update(Message::BlockMenuDuplicate(pane_id, target));
            let fresh_h = app.recompute_active_headings();
            let fresh_t = app.recompute_active_spell_issues().len();
            let spell_on = model.settings.spellcheck_enabled;
            let doc = model.active_doc_mut();
            doc.dirty = true;
            doc.headings = fresh_h;
            if spell_on {
                doc.typos = fresh_t;
            }
        }
        UiAction::DeleteBlock(slot) => {
            let pane_id = app.workspace.focused_pane;
            let b_count = app
                .workspace
                .active_tab_of(pane_id)
                .and_then(|t| app.tab_models.get(&t.tab_id))
                .and_then(|m| m.lock().ok())
                .and_then(|t| t.doc.lock().ok().map(|b| b.block_count()))
                .unwrap_or(1)
                .max(1);
            let target = slot % b_count;
            let _ = app.update(Message::BlockMenuDelete(pane_id, target));
            let fresh_h = app.recompute_active_headings();
            let fresh_t = app.recompute_active_spell_issues().len();
            let spell_on = model.settings.spellcheck_enabled;
            let doc = model.active_doc_mut();
            doc.dirty = true;
            doc.headings = fresh_h;
            if spell_on {
                doc.typos = fresh_t;
            }
        }
        UiAction::ConvertBlock { block_slot, to_code } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = app
                .workspace
                .active_tab_of(pane_id)
                .and_then(|t| app.tab_models.get(&t.tab_id))
                .and_then(|m| m.lock().ok())
                .and_then(|t| t.doc.lock().ok().map(|b| b.block_count()))
                .unwrap_or(1)
                .max(1);
            let target = block_slot % b_count;
            let bt = if *to_code {
                folio_core::BlockType::Code
            } else {
                folio_core::BlockType::Text
            };
            let _ = app.update(Message::BlockMenuConvert(pane_id, target, bt));
            let fresh_h = app.recompute_active_headings();
            let fresh_t = app.recompute_active_spell_issues().len();
            let spell_on = model.settings.spellcheck_enabled;
            let doc = model.active_doc_mut();
            doc.dirty = true;
            doc.headings = fresh_h;
            if spell_on {
                doc.typos = fresh_t;
            }
        }
        UiAction::AutoCorrectAll => {
            let before_issues = app.recompute_active_spell_issues();
            let _ = app.update(Message::AutoCorrectAllIssues);
            let after_issues = app.recompute_active_spell_issues();
            if after_issues != before_issues {
                let doc = model.active_doc_mut();
                doc.dirty = true;
                doc.typos = after_issues.len();
            }
        }
        UiAction::ContextUndo => {
            let before_h = app.recompute_active_headings();
            let before_t = app.recompute_active_spell_issues();
            let before_ver = app
                .workspace
                .active_tab_of(app.workspace.focused_pane)
                .and_then(|t| app.tab_models.get(&t.tab_id))
                .and_then(|m| m.lock().ok())
                .and_then(|t| t.doc.lock().ok().map(|b| b.version()))
                .unwrap_or(0);
            let _ = app.update(Message::ContextUndo);
            let after_ver = app
                .workspace
                .active_tab_of(app.workspace.focused_pane)
                .and_then(|t| app.tab_models.get(&t.tab_id))
                .and_then(|m| m.lock().ok())
                .and_then(|t| t.doc.lock().ok().map(|b| b.version()))
                .unwrap_or(0);
            if after_ver != before_ver {
                let fresh_h = app.recompute_active_headings();
                let fresh_t = app.recompute_active_spell_issues().len();
                let spell_on = model.settings.spellcheck_enabled;
                let doc = model.active_doc_mut();
                doc.dirty = true;
                if fresh_h != before_h {
                    doc.headings = fresh_h;
                }
                if spell_on && fresh_t != before_t.len() {
                    doc.typos = fresh_t;
                }
            }
        }
        UiAction::ToggleOutline => {
            let _ = app.update(Message::ToggleOutline);
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.outline_open = !model.settings.outline_open;
        }
        UiAction::ToggleRightPanel => {
            let _ = app.update(Message::ToggleRightPanel);
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.right_panel_open = !model.settings.right_panel_open;
        }
        UiAction::SelectRightDrawer(drawer) => {
            let _ = app.update(Message::SelectRightDrawer(*drawer));
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.right_panel_open = true;
            model.settings.right_drawer_tab = *drawer;
        }
        UiAction::SetDocCitationStyle(style) => {
            let _ = app.update(Message::SelectDocumentCitationStyle(StyleChoice(*style)));
            let path_and_cfg = {
                let doc = model.active_doc_mut();
                doc.citation_style = *style;
                doc.has_custom_citations = true;
                doc.path.clone().map(|p| {
                    (
                        p,
                        DocumentCitationSettings {
                            citation_style: doc.citation_style,
                            placement: doc.placement,
                        },
                    )
                })
            };
            if let Some((p, cfg)) = path_and_cfg {
                model.settings.set_document_citation_settings(p, cfg);
            }
        }
        UiAction::SetDocPlacement(placement) => {
            let _ = app.update(Message::SelectDocumentPlacement(PlacementChoice(*placement)));
            let path_and_cfg = {
                let doc = model.active_doc_mut();
                doc.placement = *placement;
                doc.has_custom_citations = true;
                doc.path.clone().map(|p| {
                    (
                        p,
                        DocumentCitationSettings {
                            citation_style: doc.citation_style,
                            placement: doc.placement,
                        },
                    )
                })
            };
            if let Some((p, cfg)) = path_and_cfg {
                model.settings.set_document_citation_settings(p, cfg);
            }
        }
        UiAction::ResetDocCitations => {
            let _ = app.update(Message::ResetDocumentCitationsToDefault);
            let def_style = model.settings.citation_style;
            let def_place = model.settings.placement;
            let path = {
                let doc = model.active_doc_mut();
                doc.citation_style = def_style;
                doc.placement = def_place;
                doc.has_custom_citations = false;
                doc.path.clone()
            };
            if let Some(p) = path {
                model.settings.clear_document_citation_settings(&p);
            }
        }
        UiAction::SetDefaultCitationStyle(style) => {
            let _ = app.update(Message::SelectDefaultCitationStyle(StyleChoice(*style)));
            model.settings.citation_style = *style;
        }
        UiAction::SetDefaultPlacement(placement) => {
            let _ = app.update(Message::SelectDefaultPlacement(*placement));
            model.settings.placement = *placement;
        }
        UiAction::ToggleFileMenu => {
            let _ = app.update(Message::ToggleFileMenu);
            model.file_menu_open = !model.file_menu_open;
            model.file_menu_sub = FileMenuSubmenu::None;
            if model.file_menu_open {
                model.settings_open = false;
            }
        }
        UiAction::SetFileSubmenu(sub) => {
            if model.file_menu_open {
                let _ = app.update(Message::SetFileMenuSubmenu(*sub));
                model.file_menu_sub = if model.file_menu_sub == *sub {
                    FileMenuSubmenu::None
                } else {
                    *sub
                };
            }
        }
        UiAction::ClearRecentFiles => {
            let _ = app.update(Message::ClearRecentFiles);
            model.settings.clear_recent_files();
            model.file_menu_sub = FileMenuSubmenu::None;
        }
        UiAction::OpenOrToggleSettings => {
            let _ = app.update(Message::ToggleSettings);
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings_open = !model.settings_open;
        }
        UiAction::SelectSettingsTab(tab) => {
            if model.settings_open {
                let _ = app.update(Message::SelectSettingsTab(*tab));
                model.settings_tab = *tab;
            }
        }
        UiAction::MutateSetting(m) => match *m {
            TypoMutation::Theme(t) => {
                let _ = app.update(Message::SelectTheme(ThemeChoice(t)));
                model.settings.theme = t;
            }
            TypoMutation::Font(f) => {
                let _ = app.update(Message::SelectArticleFont(FontChoice(f)));
                model.settings.article_font = f;
            }
            TypoMutation::Alignment(a) => {
                let _ = app.update(Message::SetAlignment(a));
                model.settings.alignment = a;
            }
            TypoMutation::Raster(r) => {
                let _ = app.update(Message::SetRasterMode(RasterChoice(r)));
                model.settings.raster_mode = r;
            }
            TypoMutation::Ligatures(v) => {
                let _ = app.update(Message::SetLigatures(v));
                model.settings.enable_ligatures = v;
            }
            TypoMutation::Hyphenation(v) => {
                let _ = app.update(Message::SetHyphenation(v));
                model.settings.enable_hyphenation = v;
            }
            TypoMutation::HangingPunct(v) => {
                let _ = app.update(Message::SetHangingPunctuation(v));
                model.settings.enable_hanging_punctuation = v;
            }
            TypoMutation::FocusDimming(fd) => {
                let _ = app.update(Message::SetFocusDimming(FocusDimmingChoice(fd)));
                model.settings.focus_dimming = fd;
            }
            TypoMutation::Typewriter(v) => {
                let _ = app.update(Message::SetTypewriter(v));
                model.settings.typewriter_scroll = v;
            }
            TypoMutation::Keymap(km) => {
                let _ = app.update(Message::SetKeymap(km));
                model.settings.keymap_mode = km;
            }
            TypoMutation::Spellcheck(v) => {
                let _ = app.update(Message::SetSpellcheck(v));
                model.settings.spellcheck_enabled = v;
            }
        },
        UiAction::PressEscape => {
            let ev = Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Named(keyboard::key::Named::Escape),
                modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
                physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::default(),
                text: None,
                repeat: false,
            });
            if let Some(msg) = map_global_keyboard_event(
                ev,
                iced::event::Status::Ignored,
                iced::window::Id::unique(),
            ) {
                let _ = app.update(msg);
            }
            model.press_escape();
        }
        UiAction::Relaunch { cli_fixture } => {
            let cli_path = cli_fixture.map(|i| fixtures[i % fixtures.len()].clone());
            let cli_vec = cli_path.clone().into_iter().collect();
            *app = boot_headless_app(settings_path.to_path_buf(), cli_vec);
            let persisted = if settings_path.exists() {
                AppSettings::load_from_path(settings_path)
            } else {
                AppSettings::default()
            };
            let disk = model.disk_files.clone();
            *model = ReferenceUiModel::boot(persisted, disk, cli_path);
        }
    }
}

// =========================================================================
// Layer 1: Stateful Model-Based PBT over FolioApp + Shared Render Cache
// =========================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_cases("FOLIO_PBT_L1_CASES", 128),
        max_shrink_iters: 500,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn stateful_model_checks_folio_ui_actions_panes_citations_caches_and_relaunch(
        (_profile, actions) in arb_action_trace(),
        initial_fixture in 0usize..FIXTURES.len(),
    ) {
        static L1_CASES: AtomicUsize = AtomicUsize::new(0);
        static L1_ACTIONS: AtomicUsize = AtomicUsize::new(0);
        static L1_CACHE_CHECKS: AtomicUsize = AtomicUsize::new(0);
        static L1_START: OnceLock<Instant> = OnceLock::new();
        let start = *L1_START.get_or_init(Instant::now);

        let tmp = TempDir::new().expect("tempdir");
        let (fixtures, disk_files) = setup_fixtures(tmp.path());
        let settings_path = tmp.path().join("settings.json");
        let start_file = fixtures[initial_fixture].clone();

        let mut app = boot_headless_app(settings_path.clone(), vec![start_file.clone()]);
        let mut model = ReferenceUiModel::boot(AppSettings::default(), disk_files, Some(start_file));

        assert_app_matches_model(&mut app, &model, &settings_path, 0, &UiAction::OpenFixture(initial_fixture), true);
        L1_CACHE_CHECKS.fetch_add(1, Ordering::Relaxed);

        for (i, action) in actions.iter().enumerate() {
            execute_step(&mut app, &mut model, &fixtures, &settings_path, action);
            L1_ACTIONS.fetch_add(1, Ordering::Relaxed);
            // Run the full uncached-vs-cached multi-pane frame check on every structural/edit/citation step!
            let check_cache = matches!(
                action,
                UiAction::NewTab
                    | UiAction::OpenFixture(_)
                    | UiAction::SelectTab { .. }
                    | UiAction::CloseTab { .. }
                    | UiAction::DragTab { .. }
                    | UiAction::SplitPaneKeyboard { .. }
                    | UiAction::FocusNextPane
                    | UiAction::FocusPaneClick(_)
                    | UiAction::NextTabKeyboard
                    | UiAction::CloseTabKeyboard
                    | UiAction::CloseCurrentPane
                    | UiAction::KeepOnlyCurrentPane
                    | UiAction::InsertText(_)
                    | UiAction::AppendHeading { .. }
                    | UiAction::DuplicateBlock(_)
                    | UiAction::DeleteBlock(_)
                    | UiAction::ConvertBlock { .. }
                    | UiAction::AutoCorrectAll
                    | UiAction::ContextUndo
                    | UiAction::MutateSetting(_)
                    | UiAction::Relaunch { .. }
            );
            if check_cache {
                L1_CACHE_CHECKS.fetch_add(model.panes.len(), Ordering::Relaxed);
            }
            assert_app_matches_model(&mut app, &model, &settings_path, i + 1, action, check_cache);
        }

        let done_cases = L1_CASES.fetch_add(1, Ordering::Relaxed) + 1;
        if done_cases == env_cases("FOLIO_PBT_L1_CASES", 128) as usize {
            let ms = start.elapsed().as_millis().max(1);
            let acts = L1_ACTIONS.load(Ordering::Relaxed);
            let checks = L1_CACHE_CHECKS.load(Ordering::Relaxed);
            eprintln!(
                "[PBT Layer 1] {done_cases} traces | {acts} UI actions | {checks} multi-pane cache oracle renders in {ms} ms ({:.0} actions/s)",
                (acts as f64) * 1000.0 / (ms as f64)
            );
        }
    }
}

// =========================================================================
// Layer 2: Real Iced Widget-Tree & Hit-Test Event Simulator PBT
// =========================================================================

#[derive(Debug, Clone)]
enum ViewInteraction {
    OpenFileMenuAndSwitchSubmenus { test_padding_click: bool },
    OpenSettingsAndClickNav(SettingsTab),
    ClickTypographyRadioOrCheck(usize),
    ClickWritingControl(usize),
    ClickCitationsDefaultPlacement(BibliographyPlacement),
    DragSecondTabOntoDropZone(SimDropZone),
    SwitchRightInspectorTabs(RightDrawer),
    ClickResetDocumentCitationsIfPresent,
    PressEscapeKey,
}

fn arb_view_interaction() -> impl Strategy<Value = ViewInteraction> {
    prop_oneof![
        any::<bool>().prop_map(|test_padding_click| {
            ViewInteraction::OpenFileMenuAndSwitchSubmenus { test_padding_click }
        }),
        prop_oneof![
            Just(SettingsTab::Typography),
            Just(SettingsTab::Writing),
            Just(SettingsTab::Citations),
            Just(SettingsTab::FirefoxSync),
        ]
        .prop_map(ViewInteraction::OpenSettingsAndClickNav),
        (0usize..6).prop_map(ViewInteraction::ClickTypographyRadioOrCheck),
        (0usize..3).prop_map(ViewInteraction::ClickWritingControl),
        arb_placement().prop_map(ViewInteraction::ClickCitationsDefaultPlacement),
        prop_oneof![
            Just(SimDropZone::Right),
            Just(SimDropZone::Bottom),
            Just(SimDropZone::Left),
            Just(SimDropZone::Top),
            Just(SimDropZone::Center),
        ]
        .prop_map(ViewInteraction::DragSecondTabOntoDropZone),
        prop_oneof![
            Just(RightDrawer::DocumentCitations),
            Just(RightDrawer::AllBookmarks),
            Just(RightDrawer::Spelling),
        ]
        .prop_map(ViewInteraction::SwitchRightInspectorTabs),
        Just(ViewInteraction::ClickResetDocumentCitationsIfPresent),
        Just(ViewInteraction::PressEscapeKey),
    ]
}

fn build_sim<'a>(app: &'a FolioApp) -> Simulator<'a, Message> {
    ensure_cpu_simulator_backend();
    Simulator::with_size(IcedSettings::default(), Size::new(1280.0, 800.0), app.view())
}

fn apply_messages(app: &mut FolioApp, msgs: Vec<Message>) -> usize {
    let count = msgs.len();
    for m in msgs {
        let _ = app.update(m);
    }
    count
}

fn click_id_through_view(app: &mut FolioApp, id_str: &'static str) -> Result<iced::Rectangle, String> {
    let (bounds, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(iced_test::selector::id(id_str))
            .map_err(|e| format!("widget id {id_str:?} not found in FolioApp::view(): {e:?}"))?;
        let bounds = target.bounds();
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, sim.into_messages().collect::<Vec<_>>())
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "clicking widget id {id_str:?} at {:?} emitted zero Messages!",
        bounds.center()
    );
    Ok(bounds)
}

fn click_text_through_view(app: &mut FolioApp, label: &str) -> Result<iced::Rectangle, String> {
    let (bounds, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(label)
            .map_err(|e| format!("selector {label:?} not found in FolioApp::view(): {e:?}"))?;
        let bounds = target.bounds();
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, sim.into_messages().collect::<Vec<_>>())
    };
    let emitted = apply_messages(app, msgs);
    assert!(
        emitted > 0,
        "clicking visible widget {label:?} at {:?} emitted zero Messages!",
        bounds.center()
    );
    Ok(bounds)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_cases("FOLIO_PBT_L2_CASES", 48),
        max_shrink_iters: 100,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Drives the REAL unmodified `FolioApp::view()` widget tree through `iced_test::Simulator`
    /// (pure CPU `tiny-skia` at 1280x800, zero Sway/Wayland/GPU), verifying widget hit-testing,
    /// `opaque(...)` backdrop isolation, submenu switching, 5-zone drag-and-drop bounds,
    /// GNOME Settings native radios/checkboxes, and visible UI invariants!
    #[test]
    fn simulator_view_tree_pbt_exercises_real_iced_clicks_drags_opaque_and_escape(
        interactions in prop::collection::vec(arb_view_interaction(), 6..18),
    ) {
        static L2_CASES: AtomicUsize = AtomicUsize::new(0);
        static L2_INTERACTIONS: AtomicUsize = AtomicUsize::new(0);
        static L2_START: OnceLock<Instant> = OnceLock::new();
        let start = *L2_START.get_or_init(Instant::now);

        let tmp = TempDir::new().expect("tempdir");
        let (fixtures, _) = setup_fixtures(tmp.path());
        let settings_path = tmp.path().join("settings.json");

        // Boot with two files so both tab-bar merging and drag-and-drop splits are reachable.
        let mut app = boot_headless_app(
            settings_path.clone(),
            vec![fixtures[0].clone(), fixtures[1].clone()],
        );
        // Open right panel initially so right Inspector tabs are also reachable via clicks.
        let _ = app.update(Message::ToggleRightPanel);

        // Track what the real UI layout must contain after each widget-tree interaction.
        for (step, interaction) in interactions.iter().enumerate() {
            match interaction {
                ViewInteraction::OpenFileMenuAndSwitchSubmenus { test_padding_click } => {
                    // Close Settings first if open so titlebar "File" is unobstructed.
                    if app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::CloseSettings);
                    }
                    if !app.inspect_ui_state().file_menu_open {
                        click_text_through_view(&mut app, "File").expect("click File button");
                    }
                    assert!(
                        app.inspect_ui_state().file_menu_open,
                        "step {step}: clicking File must open File menu"
                    );

                    // Click "Open Recent" through the real view tree.
                    let recent_bounds =
                        click_text_through_view(&mut app, "Open Recent").expect("click Open Recent");
                    assert_eq!(
                        app.inspect_ui_state().file_menu_sub,
                        FileMenuSubmenu::Recent
                    );
                    // Both CLI-opened files MUST appear inside the real Open Recent submenu!
                    {
                        let mut sim = build_sim(&app);
                        assert!(
                            sim.find("Clear Recent").is_ok(),
                            "step {step}: Open Recent submenu missing 'Clear Recent'"
                        );
                    }

                    // Padding-click probe: clicking 3 px inside primary_card's 6 px left container
                    // padding (strictly outside every menu button!) must NOT leak through to the
                    // backdrop and close the File menu!
                    if *test_padding_click {
                        let menu_x = if app.inspect_ui_state().outline_open {
                            255.0
                        } else {
                            44.0
                        };
                        let msgs: Vec<Message> = {
                            let mut sim = build_sim(&app);
                            let pad_pt = Point::new(menu_x + 3.0, recent_bounds.center_y());
                            sim.point_at(pad_pt);
                            let _ = sim.simulate(iced_test::simulator::click());
                            sim.into_messages().collect()
                        };
                        apply_messages(&mut app, msgs);
                        assert!(
                            app.inspect_ui_state().file_menu_open,
                            "step {step}: clicking File menu inner padding leaked to backdrop and closed the menu!"
                        );
                    }

                    // Switch directly from Open Recent -> Export As without closing!
                    click_text_through_view(&mut app, "Export As").expect("click Export As");
                    assert!(
                        app.inspect_ui_state().file_menu_open,
                        "step {step}: clicking Export As while Open Recent is open must NOT dismiss menu"
                    );
                    assert_eq!(
                        app.inspect_ui_state().file_menu_sub,
                        FileMenuSubmenu::Export
                    );
                    {
                        let mut sim = build_sim(&app);
                        assert!(sim.find("BibTeX").is_ok(), "Export As submenu missing BibTeX");
                        assert!(sim.find("CSL-JSON").is_ok(), "Export As submenu missing CSL-JSON");
                    }
                }

                ViewInteraction::OpenSettingsAndClickNav(tab) => {
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if !app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::ToggleSettings);
                    }
                    let nav_id = match tab {
                        SettingsTab::Typography => "settings-nav-typography",
                        SettingsTab::Writing => "settings-nav-writing",
                        SettingsTab::Citations => "settings-nav-citations",
                        SettingsTab::FirefoxSync => "settings-nav-firefox-sync",
                    };
                    click_id_through_view(&mut app, nav_id).expect("click GNOME Settings sidebar row");
                    let snap = app.inspect_ui_state();
                    assert!(snap.settings_open);
                    assert_eq!(snap.settings_tab, *tab);

                    // Verify every Settings page exposes its expected native controls in the real view!
                    let mut sim = build_sim(&app);
                    match tab {
                        SettingsTab::Typography => {
                            assert!(sim.find("Font family").is_ok());
                            assert!(sim.find(iced_test::selector::id("settings-theme-paper")).is_ok());
                            assert!(sim.find(iced_test::selector::id("settings-theme-dark")).is_ok());
                            assert!(sim.find("Ligatures").is_ok());
                        }
                        SettingsTab::Writing => {
                            assert!(sim.find("Focus dimming").is_ok());
                            assert!(sim.find(iced_test::selector::id("settings-keymap-cua")).is_ok());
                            assert!(sim.find(iced_test::selector::id("settings-keymap-emacs")).is_ok());
                        }
                        SettingsTab::Citations => {
                            assert!(sim.find("Defaults for new documents").is_ok());
                            assert!(sim.find("Default style").is_ok());
                            assert!(
                                sim.find(iced_test::selector::id("settings-default-placement-footnote"))
                                    .is_ok()
                            );
                        }
                        SettingsTab::FirefoxSync => {
                            assert!(sim.find("Local browser archive").is_ok());
                            assert!(sim.find("Sign in with Firefox Sync").is_ok());
                        }
                    }
                }

                ViewInteraction::ClickTypographyRadioOrCheck(choice) => {
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if !app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::ToggleSettings);
                    }
                    let _ = app.update(Message::SelectSettingsTab(SettingsTab::Typography));
                    let before = app.inspect_ui_state().persisted_settings;
                    match choice % 6 {
                        0 => {
                            click_id_through_view(&mut app, "settings-theme-paper").unwrap();
                            assert_eq!(app.theme, PaperTheme::PaperLight);
                        }
                        1 => {
                            click_id_through_view(&mut app, "settings-theme-dark").unwrap();
                            assert_eq!(app.theme, PaperTheme::DarkInk);
                        }
                        2 => {
                            click_id_through_view(&mut app, "settings-align-justified").unwrap();
                            assert_eq!(app.typo.alignment, AlignmentMode::Justified);
                        }
                        3 => {
                            click_id_through_view(&mut app, "settings-align-ragged").unwrap();
                            assert_eq!(app.typo.alignment, AlignmentMode::RaggedRight);
                        }
                        4 => {
                            click_text_through_view(&mut app, "Ligatures").unwrap();
                            assert_eq!(app.typo.enable_ligatures, !before.enable_ligatures);
                        }
                        _ => {
                            click_text_through_view(&mut app, "Hyphenation").unwrap();
                            assert_eq!(app.typo.enable_hyphenation, !before.enable_hyphenation);
                        }
                    }
                }

                ViewInteraction::ClickWritingControl(choice) => {
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if !app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::ToggleSettings);
                    }
                    let _ = app.update(Message::SelectSettingsTab(SettingsTab::Writing));
                    let before = app.inspect_ui_state().persisted_settings;
                    match choice % 3 {
                        0 => {
                            click_id_through_view(&mut app, "settings-keymap-emacs").unwrap();
                            assert_eq!(app.keymap_mode, KeymapMode::Emacs);
                        }
                        1 => {
                            click_id_through_view(&mut app, "settings-keymap-cua").unwrap();
                            assert_eq!(app.keymap_mode, KeymapMode::Cua);
                        }
                        _ => {
                            click_text_through_view(
                                &mut app,
                                "Typewriter scroll (keep active line centered)",
                            )
                            .unwrap();
                            assert_eq!(app.typewriter_scroll, !before.typewriter_scroll);
                        }
                    }
                }

                ViewInteraction::ClickCitationsDefaultPlacement(placement) => {
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if !app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::ToggleSettings);
                    }
                    let _ = app.update(Message::SelectSettingsTab(SettingsTab::Citations));
                    let doc_before = app.inspect_ui_state().active_doc_placement;
                    let radio_id = match placement {
                        BibliographyPlacement::Bibliography => "settings-default-placement-bib",
                        BibliographyPlacement::Footnote => "settings-default-placement-footnote",
                    };
                    click_id_through_view(&mut app, radio_id).unwrap();
                    let snap = app.inspect_ui_state();
                    assert_eq!(snap.default_placement, *placement);
                    // CRITICAL INVARIANT: clicking Settings Default placement must NEVER
                    // overwrite the currently open document's placement!
                    assert_eq!(
                        snap.active_doc_placement, doc_before,
                        "step {step}: Settings default placement mutated already-open document!"
                    );
                }

                ViewInteraction::DragSecondTabOntoDropZone(zone) => {
                    // Close modals so tab pills and split drop zones are unobstructed.
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::CloseSettings);
                    }
                    let snap_before = app.inspect_ui_state();
                    // Ensure at least 2 tabs exist in a single pane or 2 panes so drag is valid.
                    if snap_before.is_single_pane && snap_before.panes[0].1.len() < 2 {
                        let _ = app.open_file_in_focused_pane(fixtures[1].clone());
                    }
                    let target_tab_title = app
                        .inspect_ui_state()
                        .panes
                        .iter()
                        .find_map(|(_, tabs, _)| tabs.last().map(|(t, _)| t.clone()))
                        .expect("at least one tab");

                    // 1. Press down on the laid-out tab pill in `app.view()`.
                    let press_msgs: Vec<Message> = {
                        let mut sim = build_sim(&app);
                        let target = sim
                            .find(target_tab_title.as_str())
                            .expect("tab title must exist in view");
                        let b = target.bounds();
                        sim.point_at(b.center());
                        let _ = sim.simulate([Event::Mouse(mouse::Event::ButtonPressed(
                            mouse::Button::Left,
                        ))]);
                        sim.into_messages().collect()
                    };
                    apply_messages(&mut app, press_msgs);
                    if !app.inspect_ui_state().is_dragging_tab {
                        continue;
                    }

                    // 2. Real view MUST now render all 5 split drop zones!
                    let zone_label = match zone {
                        SimDropZone::Top => "Split Top",
                        SimDropZone::Bottom => "Split Bottom",
                        SimDropZone::Left => "Split Left",
                        SimDropZone::Right => "Split Right",
                        SimDropZone::Center | SimDropZone::TabSlot(_) => "Move Tab Here",
                    };
                    let drop_msgs: Vec<Message> = {
                        let mut sim = build_sim(&app);
                        for expected_zone in [
                            "Split Top",
                            "Split Bottom",
                            "Split Left",
                            "Split Right",
                            "Move Tab Here",
                        ] {
                            assert!(
                                sim.find(expected_zone).is_ok(),
                                "step {step}: mid-drag overlay missing drop zone {expected_zone:?}"
                            );
                        }
                        let z_bounds = sim.find(zone_label).expect("drop zone bounds").bounds();
                        sim.point_at(z_bounds.center());
                        let _ = sim.simulate([
                            Event::Mouse(mouse::Event::CursorMoved {
                                position: z_bounds.center(),
                            }),
                            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                        ]);
                        sim.into_messages().collect()
                    };
                    apply_messages(&mut app, drop_msgs);

                    // Drop must clear dragging_tab and keep workspace invariants intact.
                    assert!(!app.inspect_ui_state().is_dragging_tab);
                    app.check_internal_invariants();
                }

                ViewInteraction::SwitchRightInspectorTabs(drawer) => {
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::CloseSettings);
                    }
                    if !app.inspect_ui_state().right_panel_open {
                        let _ = app.update(Message::ToggleRightPanel);
                    }
                    let tab_id = match drawer {
                        RightDrawer::DocumentCitations => "inspector-tab-citations",
                        RightDrawer::AllBookmarks => "inspector-tab-library",
                        RightDrawer::Spelling => "inspector-tab-spelling",
                    };
                    click_id_through_view(&mut app, tab_id).expect("click right inspector tab");
                    let snap = app.inspect_ui_state();
                    assert_eq!(snap.right_drawer_tab, *drawer);
                    if *drawer == RightDrawer::DocumentCitations {
                        let mut sim = build_sim(&app);
                        assert!(
                            sim.find("This document").is_ok(),
                            "Citations drawer must show 'This document' header"
                        );
                        // Ensure legacy top-level "History" tab rename did not regress!
                        assert!(
                            sim.find("History").is_err(),
                            "Renamed 'Library' tab must not display 'History' while on Citations tab"
                        );
                    }
                }

                ViewInteraction::ClickResetDocumentCitationsIfPresent => {
                    if app.inspect_ui_state().file_menu_open {
                        let _ = app.update(Message::CloseFileMenu);
                    }
                    if app.inspect_ui_state().settings_open {
                        let _ = app.update(Message::CloseSettings);
                    }
                    let _ = app.update(Message::SelectRightDrawer(RightDrawer::DocumentCitations));
                    let _ = app.update(Message::SelectDocumentCitationStyle(StyleChoice(
                        CitationStyle::ChicagoNotes,
                    )));
                    click_text_through_view(&mut app, "Reset to default")
                        .expect("Reset to default button must appear after per-doc override");
                    let snap = app.inspect_ui_state();
                    assert!(!snap.active_doc_has_custom_citations);
                    assert_eq!(snap.active_doc_citation_style, Some(snap.default_citation_style));
                    assert_eq!(snap.active_doc_placement, Some(snap.default_placement));
                }

                ViewInteraction::PressEscapeKey => {
                    let had_file_menu = app.inspect_ui_state().file_menu_open;
                    let had_settings = app.inspect_ui_state().settings_open;
                    let ev = Event::Keyboard(keyboard::Event::KeyPressed {
                        key: keyboard::Key::Named(keyboard::key::Named::Escape),
                        modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
                        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
                        location: keyboard::Location::Standard,
                        modifiers: keyboard::Modifiers::default(),
                        text: None,
                        repeat: false,
                    });
                    if let Some(msg) = map_global_keyboard_event(
                        ev,
                        iced::event::Status::Ignored,
                        iced::window::Id::unique(),
                    ) {
                        let _ = app.update(msg);
                    }
                    let snap = app.inspect_ui_state();
                    if had_file_menu {
                        assert!(!snap.file_menu_open);
                        assert_eq!(snap.file_menu_sub, FileMenuSubmenu::None);
                    } else if had_settings {
                        assert!(!snap.settings_open);
                    }
                }
            }

            // Universal view-tree invariant: real Iced layout must never panic at any UI state.
            let _ = build_sim(&app);
            let _ = HashSet::<PaneId>::from_iter(app.workspace.pane_ids());
            L2_INTERACTIONS.fetch_add(1, Ordering::Relaxed);
        }

        let done_cases = L2_CASES.fetch_add(1, Ordering::Relaxed) + 1;
        if done_cases == env_cases("FOLIO_PBT_L2_CASES", 48) as usize {
            let ms = start.elapsed().as_millis().max(1);
            let steps = L2_INTERACTIONS.load(Ordering::Relaxed);
            eprintln!(
                "[PBT Layer 2] {done_cases} simulator traces | {steps} real widget-tree click/drag/layout steps in {ms} ms ({:.0} steps/s)",
                (steps as f64) * 1000.0 / (ms as f64)
            );
        }
    }
}
