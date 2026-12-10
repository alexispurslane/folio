//! Two-layer headless stateful model-based property testing for Folio's Iced UI.
//!
//! 1. **Layer 1 (Elm State + Block/Text Buffer + Nested Pane Geometry + Render-Cache + Persistence):**
//!    Generates swarm-weighted sequences of `UiAction`s covering:
//!    - Tabs, nested binary splits, 5-zone drag-and-drop, and pane collapse
//!    - Full block and plain-`String` text editing (`TypeInBlock` at Start/Middle/End, `PressEnter`,
//!      `PressBackspace`, `InsertBlock` between existing blocks or at end, `ConvertBlock` across
//!      all 10 block types, `DuplicateBlock`, `DeleteBlock`, `MoveBlock`, `ContextUndo`, `ContextRedo`)
//!    - Per-document vs global default citations, sidebars, Settings, File menu, Escape dismissal,
//!      lossless `.folio` save, and cold relaunch from `settings.json` + disk
//!
//!    Executes every action on BOTH `FolioApp` and an independent `ReferenceUiModel` (with zero
//!    readback from `FolioApp`), checking exact block types/strings, derived word/paragraph/heading
//!    counts, normalized nested `PaneRect` geometry, differential spellcheck, and multi-pane
//!    cached-vs-uncached render frames.
//!
//! 2. **Layer 2 (Real Iced Widget-Tree, Hit-Test & Laid-Out Pane Geometry Simulator PBT):**
//!    Drives the unmodified `FolioApp::view()` through `iced_test::Simulator` (pure-CPU
//!    `tiny-skia` backend at 1280x800, zero Wayland/Sway/GPU), verifying real clicks, inner-padding
//!    `opaque(...)` isolation, submenu switches, nested multi-pane drag-and-drop splits, GNOME
//!    Settings controls, `Escape` dismissal, and exact laid-out pixel bounds of `"workspace-root"`
//!    and every `"workspace-pane-{id}"` against normalized `PaneRect` geometry.

use folio_cite::{BibliographyPlacement, CitationStyle};
use folio_core::{BlockType, EditorCommand, KeymapMode};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{AlignmentMode, ArticleFont, FontLibrary, RasterMode};
use folio_ui::app::{
    FileMenuSubmenu, FocusDimmingChoice, FolioApp, FolioBootConfig, FontChoice, LeftDrawer,
    Message, PlacementChoice, RasterChoice, RightDrawer, SettingsTab, StyleChoice, ThemeChoice,
    map_global_keyboard_event,
};
use folio_ui::settings::{AppSettings, DocumentCitationSettings, MAX_RECENT_FILES};
use folio_ui::{
    DocumentSignal, DropZone, FocusDimmingMode, PaneId, PaneRect, PaperTheme, SplitAxis,
};
use iced::keyboard;
use iced::mouse;
use iced::{Event, Point, Rectangle, Settings as IcedSettings, Size};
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
    initial_blocks: &'static [(BlockType, &'static str)],
}

const FIXTURES: &[FixtureSpec] = &[
    FixtureSpec {
        filename: "alpha.md",
        markdown: "# Alpha Essay\n\nHeidegger studies philosohy and epistmology in the first pane.\n\n## Parts\n\nEvery part belongs to a whole.",
        initial_blocks: &[
            (BlockType::Heading1, "Alpha Essay"),
            (
                BlockType::Text,
                "Heidegger studies philosohy and epistmology in the first pane.",
            ),
            (BlockType::Heading2, "Parts"),
            (BlockType::Text, "Every part belongs to a whole."),
        ],
    },
    FixtureSpec {
        filename: "beta.md",
        markdown: "# Beta Notes\n\nPhenomenology explores lived experience in the second pane.",
        initial_blocks: &[
            (BlockType::Heading1, "Beta Notes"),
            (
                BlockType::Text,
                "Phenomenology explores lived experience in the second pane.",
            ),
        ],
    },
    FixtureSpec {
        filename: "gamma.md",
        markdown: "# Gamma Draft\n\nMereology examines parts and wholes with a third paragraph.\n\n## Modalities\n\nSupervenience links ontology across worlds.",
        initial_blocks: &[
            (BlockType::Heading1, "Gamma Draft"),
            (
                BlockType::Text,
                "Mereology examines parts and wholes with a third paragraph.",
            ),
            (BlockType::Heading2, "Modalities"),
            (
                BlockType::Text,
                "Supervenience links ontology across worlds.",
            ),
        ],
    },
    FixtureSpec {
        filename: "delta.md",
        markdown: "# Delta Study\n\nOne clear sentence with hylomoprhism misspelled once.",
        initial_blocks: &[
            (BlockType::Heading1, "Delta Study"),
            (
                BlockType::Text,
                "One clear sentence with hylomoprhism misspelled once.",
            ),
        ],
    },
];

/// Exact block sequence of Folio's built-in `Welcome.folio` draft for cold-boot without CLI files.
const WELCOME_BLOCKS: &[(BlockType, &str)] = &[
    (BlockType::Heading1, "Welcome to Folio"),
    (
        BlockType::Text,
        "Folio is a native block-based Markdown writer for long-form essays and academic manuscripts. Place the cursor inside any **bold**, *italic*, or `code` span to edit its raw Markdown in place, and move outside to read clean typeset prose.",
    ),
    (BlockType::Heading2, "Print Typography and Mathematics"),
    (
        BlockType::Text,
        "Every paragraph uses OpenType ligatures, Liang dictionary hyphenation, optical hanging punctuation, and Knuth-Plass line breaking in **iA Writer Quattro**, **iA Writer Duospace**, **iA Writer Mono**, or **STIX Two Text**.",
    ),
    (
        BlockType::Text,
        "Inline math such as $E = mc^2$ renders through the GPU glyph atlas using STIX Two Math, and display equations sit centered on the page:",
    ),
    (
        BlockType::Latex,
        "\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}",
    ),
    (
        BlockType::Quote,
        "Good typography makes structure visible before a reader notices the formatting.",
    ),
    (BlockType::Heading2, "Blocks, Emacs Editing, and Citations"),
    (
        BlockType::BulletItem,
        "Hover over any block to reorder it with the left drag gripper, click the gripper to turn it into another block type, or click the `+` bar below it to insert a new block.",
    ),
    (
        BlockType::BulletItem,
        "Type Markdown shortcuts like `# `, `- `, `1. `, `> `, `---`, `$$`, or triple backticks at the start of a text block.",
    ),
    (
        BlockType::BulletItem,
        "Move with `C-f`, `C-b`, `C-n`, `C-p`, `C-a`, `C-e`, `M-f`, and `M-b`, or select across blocks with `Shift+Arrow` and click-drag.",
    ),
    (
        BlockType::BulletItem,
        "Kill and yank with `C-k`, `C-w`, `M-w`, `C-y`, `M-y`, search the kill ring with `C-c y`, and undo losslessly with `C-/`.",
    ),
    (
        BlockType::NumberedItem,
        "Press `Enter` at the end of a block to create the next block automatically.",
    ),
    (
        BlockType::NumberedItem,
        "Press `Enter` at the start of a block to insert a blank block above it.",
    ),
    (
        BlockType::NumberedItem,
        "Type `[@` anywhere to search synced browser bookmarks and press `Tab` to insert an MLA or Chicago citation.",
    ),
    (
        BlockType::Code,
        "fn hello_folio(blocks: usize) {\nprintln!(\"Ready with {blocks} typed blocks.\");\n}",
    ),
    (
        BlockType::Table,
        "| Shortcut | Action |\n| `C-c c` | Toggle Document Citations drawer |\n| `C-c b` | Toggle Library drawer |\n| `C-c o` | Toggle Heading Outline drawer |\n| `C-c y` | Open Fuzzy Kill Ring picker |",
    ),
];

const SAVE_SLOT_COUNT: usize = 4;

/// Text snippets mixing plain words, typos, and multi-byte UTF-8 glyphs so byte-offset slicing,
/// word counts, Outline syncing, and spellcheck are exercised across Start/Middle/End positions.
const TEXT_SNIPPETS: &[&str] = &[
    " clear prose",
    " and teh",
    " with recieve",
    " regarding Dasein",
    " différance ",
    "Note: ",
];

const EDITABLE_BLOCK_TYPES: &[BlockType] = &[
    BlockType::Text,
    BlockType::Heading1,
    BlockType::Heading2,
    BlockType::Heading3,
    BlockType::BulletItem,
    BlockType::NumberedItem,
    BlockType::Quote,
    BlockType::Code,
    BlockType::Latex,
    BlockType::Divider,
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
enum BlockOffsetPos {
    Start,
    Middle,
    End,
}

impl BlockOffsetPos {
    fn byte_offset(self, text: &str) -> usize {
        match self {
            Self::Start => 0,
            Self::End => text.len(),
            Self::Middle => {
                let chars = text.chars().count();
                if chars <= 1 {
                    text.len()
                } else {
                    text.char_indices()
                        .nth(chars / 2)
                        .map_or(text.len(), |(b, _)| b)
                }
            }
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
    OpenFixtureOrSaved(usize),
    SelectTab {
        pane_slot: usize,
        tab_slot: usize,
    },
    CloseTab {
        pane_slot: usize,
        tab_slot: usize,
    },
    SaveActiveToSlot(usize),

    // Pane tiling & drop zones
    DragTab {
        from_pane_slot: usize,
        from_tab_slot: usize,
        to_pane_slot: usize,
        zone: SimDropZone,
    },
    SplitPaneKeyboard {
        vertical: bool,
    },
    FocusNextPane,
    FocusPaneClick(usize),
    NextTabKeyboard,
    CloseTabKeyboard,
    CloseCurrentPane,
    KeepOnlyCurrentPane,

    // Block structure, plain-text typing, Enter, Backspace, reorder & lossless Undo/Redo
    TypeInBlock {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
        snippet_idx: usize,
    },
    PressEnter {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
    },
    PressBackspace {
        block_slot: usize,
        pos_kind: BlockOffsetPos,
    },
    InsertBlock {
        after_slot: usize,
        at_end: bool,
        block_type: BlockType,
    },
    ConvertBlock {
        block_slot: usize,
        target: BlockType,
    },
    DuplicateBlock(usize),
    DeleteBlock(usize),
    MoveBlock {
        from_slot: usize,
        to_slot: usize,
    },
    ContextUndo,
    ContextRedo,

    // Sidebars & right Inspector
    ToggleOutline,
    SelectLeftDrawer(LeftDrawer),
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

    // Cold relaunch from persisted settings.json + saved .folio / fixture files
    Relaunch {
        cli_slot: Option<usize>,
    },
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

fn arb_offset_pos() -> impl Strategy<Value = BlockOffsetPos> {
    prop_oneof![
        Just(BlockOffsetPos::Start),
        Just(BlockOffsetPos::Middle),
        Just(BlockOffsetPos::End),
    ]
}

fn arb_block_type() -> impl Strategy<Value = BlockType> {
    (0usize..EDITABLE_BLOCK_TYPES.len()).prop_map(|i| EDITABLE_BLOCK_TYPES[i])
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
        prop_oneof![Just(RasterMode::Grayscale), Just(RasterMode::LcdSubpixel),]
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

/// Swarm profiles vary action weights across generated histories so tiling-heavy,
/// block-editing-heavy, citation-heavy, and persistence-heavy sequences all get deep exploration.
#[derive(Debug, Clone, Copy)]
enum SwarmProfile {
    Balanced,
    TilingHeavy,
    BlocksAndEditingHeavy,
    CitationsHeavy,
    ChromeAndRelaunch,
}

fn arb_ui_action(profile: SwarmProfile) -> impl Strategy<Value = UiAction> {
    let (w_tabs, w_tile, w_edit, w_cite, w_chrome, w_relaunch) = match profile {
        SwarmProfile::Balanced => (12, 16, 22, 12, 14, 4),
        SwarmProfile::TilingHeavy => (14, 38, 12, 6, 8, 2),
        SwarmProfile::BlocksAndEditingHeavy => (8, 8, 46, 6, 8, 4),
        SwarmProfile::CitationsHeavy => (12, 8, 10, 32, 10, 8),
        SwarmProfile::ChromeAndRelaunch => (10, 8, 12, 10, 30, 10),
    };

    let open_choices = FIXTURES.len() + SAVE_SLOT_COUNT;
    prop_oneof![
        w_tabs => prop_oneof![
            Just(UiAction::NewTab),
            (0usize..open_choices).prop_map(UiAction::OpenFixtureOrSaved),
            (0usize..4, 0usize..6).prop_map(|(pane_slot, tab_slot)| UiAction::SelectTab { pane_slot, tab_slot }),
            (0usize..4, 0usize..6).prop_map(|(pane_slot, tab_slot)| UiAction::CloseTab { pane_slot, tab_slot }),
            (0usize..SAVE_SLOT_COUNT).prop_map(UiAction::SaveActiveToSlot),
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
            4 => (0usize..8, arb_offset_pos(), 0usize..TEXT_SNIPPETS.len()).prop_map(
                |(block_slot, pos_kind, snippet_idx)| UiAction::TypeInBlock {
                    block_slot,
                    pos_kind,
                    snippet_idx,
                }
            ),
            4 => (0usize..8, arb_offset_pos())
                .prop_map(|(block_slot, pos_kind)| UiAction::PressEnter { block_slot, pos_kind }),
            4 => (0usize..8, arb_offset_pos())
                .prop_map(|(block_slot, pos_kind)| UiAction::PressBackspace { block_slot, pos_kind }),
            3 => (0usize..8, any::<bool>(), arb_block_type()).prop_map(
                |(after_slot, at_end, block_type)| UiAction::InsertBlock {
                    after_slot,
                    at_end,
                    block_type,
                }
            ),
            3 => (0usize..8, arb_block_type())
                .prop_map(|(block_slot, target)| UiAction::ConvertBlock { block_slot, target }),
            2 => (0usize..8).prop_map(UiAction::DuplicateBlock),
            2 => (0usize..8).prop_map(UiAction::DeleteBlock),
            3 => (0usize..8, 0usize..8)
                .prop_map(|(from_slot, to_slot)| UiAction::MoveBlock { from_slot, to_slot }),
            2 => Just(UiAction::ContextUndo),
            2 => Just(UiAction::ContextRedo),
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
            prop_oneof![
                Just(LeftDrawer::Outline),
                Just(LeftDrawer::Search),
                Just(LeftDrawer::Spelling),
            ]
            .prop_map(UiAction::SelectLeftDrawer),
            Just(UiAction::ToggleRightPanel),
            prop_oneof![
                Just(RightDrawer::DocumentCitations),
                Just(RightDrawer::AllBookmarks),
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
        w_relaunch => prop::option::of(0usize..open_choices)
            .prop_map(|cli_slot| UiAction::Relaunch { cli_slot }),
    ]
}

fn arb_action_trace() -> impl Strategy<Value = (SwarmProfile, Vec<UiAction>)> {
    prop_oneof![
        Just(SwarmProfile::Balanced),
        Just(SwarmProfile::TilingHeavy),
        Just(SwarmProfile::BlocksAndEditingHeavy),
        Just(SwarmProfile::CitationsHeavy),
        Just(SwarmProfile::ChromeAndRelaunch),
    ]
    .prop_flat_map(|profile| {
        (
            Just(profile),
            prop::collection::vec(arb_ui_action(profile), 12..46),
        )
    })
}

// =========================================================================
// Independent Simplified Reference Model:
//   1. `ModelBlock` + `ModelDoc` (plain `Vec<(BlockType, String)>` + lossless undo/redo)
//   2. `ModelLayout` (recursive binary split tree -> normalized `[0, 1]^2` `PaneRect`s)
//   3. `ReferenceUiModel` (zero readbacks from `FolioApp`)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct ModelBlock {
    kind: BlockType,
    text: String,
}

impl ModelBlock {
    fn new(kind: BlockType, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }

    fn empty_text() -> Self {
        Self::new(BlockType::Text, String::new())
    }

    fn from_pairs(pairs: &[(BlockType, &str)]) -> Vec<Self> {
        pairs.iter().map(|&(k, t)| Self::new(k, t)).collect()
    }

    fn allows_internal_newlines(&self) -> bool {
        matches!(
            self.kind,
            BlockType::Code | BlockType::Latex | BlockType::Table
        )
    }

    fn supports_inline_markdown(&self) -> bool {
        matches!(
            self.kind,
            BlockType::Text
                | BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
                | BlockType::BibliographyEntry
        )
    }

    fn is_text_editable(&self) -> bool {
        !matches!(
            self.kind,
            BlockType::Divider | BlockType::Table | BlockType::Image | BlockType::BibliographyEntry
        )
    }

    fn word_count(&self) -> usize {
        match self.kind {
            BlockType::Divider => 0,
            BlockType::Table => self
                .text
                .lines()
                .flat_map(|line| line.trim().trim_matches('|').split('|'))
                .map(|cell| cell.split_whitespace().count())
                .sum(),
            _ => self.text.split_whitespace().count(),
        }
    }

    fn is_non_empty(&self) -> bool {
        match self.kind {
            BlockType::Divider | BlockType::Table => true,
            _ => !self.text.trim().is_empty(),
        }
    }
}

#[derive(Debug, Clone)]
struct ModelUndoEntry {
    before: Vec<ModelBlock>,
}

#[derive(Debug, Clone)]
struct ModelDoc {
    title: String,
    path: Option<PathBuf>,
    dirty: bool,
    blocks: Vec<ModelBlock>,
    undo_log: Vec<ModelUndoEntry>,
    undo_cursor: Option<usize>,
    redo_indices: Vec<usize>,
    citation_style: CitationStyle,
    placement: BibliographyPlacement,
    has_custom_citations: bool,
}

impl ModelDoc {
    fn new(
        title: String,
        path: Option<PathBuf>,
        blocks: Vec<ModelBlock>,
        cite_cfg: DocumentCitationSettings,
        has_custom_citations: bool,
    ) -> Self {
        Self {
            title,
            path,
            dirty: false,
            blocks,
            undo_log: Vec::new(),
            undo_cursor: None,
            redo_indices: Vec::new(),
            citation_style: cite_cfg.citation_style,
            placement: cite_cfg.placement,
            has_custom_citations,
        }
    }

    fn blocks_view(&self) -> Vec<(BlockType, String)> {
        self.blocks
            .iter()
            .map(|b| (b.kind, b.text.clone()))
            .collect()
    }

    fn word_count(&self) -> usize {
        self.blocks.iter().map(ModelBlock::word_count).sum()
    }

    fn paragraph_count(&self) -> usize {
        self.blocks.iter().filter(|b| b.is_non_empty()).count()
    }

    fn headings(&self) -> Vec<(u8, String)> {
        self.blocks
            .iter()
            .filter_map(|b| {
                let level = match b.kind {
                    BlockType::Heading1 => 1,
                    BlockType::Heading2 => 2,
                    BlockType::Heading3 => 3,
                    BlockType::Heading4 => 4,
                    BlockType::Heading5 => 5,
                    BlockType::Heading6 => 6,
                    _ => return None,
                };
                Some((level, b.text.trim().to_owned()))
            })
            .collect()
    }

    fn record_mutation(&mut self, before: Vec<ModelBlock>) {
        self.undo_cursor = None;
        self.redo_indices.clear();
        self.undo_log.push(ModelUndoEntry { before });
        self.dirty = true;
    }

    fn type_in_block(&mut self, block_idx: usize, byte_offset: usize, snippet: &str) {
        if block_idx >= self.blocks.len() || !self.blocks[block_idx].is_text_editable() {
            return;
        }
        let before = self.blocks.clone();
        let off = byte_offset.min(self.blocks[block_idx].text.len());
        self.blocks[block_idx].text.insert_str(off, snippet);
        self.record_mutation(before);
    }

    fn press_enter(&mut self, block_idx: usize, byte_offset: usize) {
        if block_idx >= self.blocks.len() || self.blocks[block_idx].kind == BlockType::Table {
            return;
        }
        let before = self.blocks.clone();
        let cur = self.blocks[block_idx].clone();
        let off = byte_offset.min(cur.text.len());

        if cur.allows_internal_newlines() {
            self.blocks[block_idx].text.insert(off, '\n');
            self.record_mutation(before);
            return;
        }

        if cur.kind == BlockType::Text && cur.text.len() <= 64 {
            let trimmed = cur.text.trim();
            if matches!(trimmed, "---" | "***" | "___") {
                self.blocks.splice(
                    block_idx..=block_idx,
                    [
                        ModelBlock::new(BlockType::Divider, ""),
                        ModelBlock::empty_text(),
                    ],
                );
                self.record_mutation(before);
                return;
            }
            if trimmed == "$$" {
                self.blocks[block_idx] = ModelBlock::new(BlockType::Latex, "");
                self.record_mutation(before);
                return;
            }
            if let Some(rest) = trimmed.strip_prefix("```")
                && !rest.contains('`')
            {
                self.blocks[block_idx] = ModelBlock::new(BlockType::Code, "");
                self.record_mutation(before);
                return;
            }
        }

        if matches!(
            cur.kind,
            BlockType::BulletItem | BlockType::NumberedItem | BlockType::Quote
        ) && cur.text.is_empty()
        {
            self.blocks[block_idx] = ModelBlock::empty_text();
            self.record_mutation(before);
            return;
        }

        if matches!(
            cur.kind,
            BlockType::Divider | BlockType::Image | BlockType::BibliographyEntry
        ) {
            self.blocks.insert(block_idx + 1, ModelBlock::empty_text());
            self.record_mutation(before);
            return;
        }

        if off == 0 && !cur.text.is_empty() {
            let before_kind = match cur.kind {
                BlockType::BulletItem => BlockType::BulletItem,
                BlockType::NumberedItem => BlockType::NumberedItem,
                _ => BlockType::Text,
            };
            self.blocks
                .insert(block_idx, ModelBlock::new(before_kind, ""));
            self.record_mutation(before);
            return;
        }

        let (left, right) = cur.text.split_at(off);
        let next_kind = match cur.kind {
            BlockType::BulletItem => BlockType::BulletItem,
            BlockType::NumberedItem => BlockType::NumberedItem,
            BlockType::Quote => BlockType::Quote,
            _ => BlockType::Text,
        };
        self.blocks.splice(
            block_idx..=block_idx,
            [
                ModelBlock::new(cur.kind, left),
                ModelBlock::new(next_kind, right),
            ],
        );
        self.record_mutation(before);
    }

    fn press_backspace(&mut self, block_idx: usize, byte_offset: usize) {
        if block_idx >= self.blocks.len() || self.blocks[block_idx].kind == BlockType::Table {
            return;
        }
        let cur = self.blocks[block_idx].clone();
        let off = byte_offset.min(cur.text.len());

        if off > 0 {
            let before = self.blocks.clone();
            let prev = cur.text[..off]
                .char_indices()
                .next_back()
                .map_or(0, |(i, _)| i);
            self.blocks[block_idx].text.drain(prev..off);
            self.record_mutation(before);
            return;
        }

        if matches!(
            cur.kind,
            BlockType::Heading1
                | BlockType::Heading2
                | BlockType::Heading3
                | BlockType::Heading4
                | BlockType::Heading5
                | BlockType::Heading6
                | BlockType::BulletItem
                | BlockType::NumberedItem
                | BlockType::Quote
        ) {
            let before = self.blocks.clone();
            self.blocks[block_idx].kind = BlockType::Text;
            self.record_mutation(before);
            return;
        }

        if matches!(cur.kind, BlockType::Code | BlockType::Latex) && !cur.text.is_empty() {
            let before = self.blocks.clone();
            let split_lines: Vec<ModelBlock> = cur
                .text
                .split('\n')
                .map(|line| ModelBlock::new(BlockType::Text, line))
                .collect();
            self.blocks.splice(block_idx..=block_idx, split_lines);
            self.record_mutation(before);
            return;
        }

        if matches!(cur.kind, BlockType::Divider | BlockType::Image)
            || (matches!(cur.kind, BlockType::Code | BlockType::Latex) && cur.text.is_empty())
        {
            let before = self.blocks.clone();
            if self.blocks.len() == 1 {
                self.blocks[0] = ModelBlock::empty_text();
            } else {
                self.blocks.remove(block_idx);
            }
            self.record_mutation(before);
            return;
        }

        if block_idx == 0 {
            return;
        }

        let prev = self.blocks[block_idx - 1].clone();
        if prev.kind == BlockType::Divider || (prev.kind == BlockType::Text && prev.text.is_empty())
        {
            let before = self.blocks.clone();
            self.blocks.remove(block_idx - 1);
            self.record_mutation(before);
            return;
        }

        if !prev.supports_inline_markdown() {
            if cur.text.is_empty() {
                let before = self.blocks.clone();
                self.blocks.remove(block_idx);
                self.record_mutation(before);
            }
            return;
        }

        let before = self.blocks.clone();
        self.blocks[block_idx - 1].text.push_str(&cur.text);
        self.blocks.remove(block_idx);
        self.record_mutation(before);
    }

    fn insert_block(&mut self, after_block: usize, kind: BlockType) {
        let before = self.blocks.clone();
        let idx = (after_block + 1).min(self.blocks.len());
        self.blocks.insert(idx, ModelBlock::new(kind, ""));
        self.record_mutation(before);
    }

    fn convert_block(&mut self, block_idx: usize, target: BlockType) {
        if block_idx >= self.blocks.len() {
            return;
        }
        let before = self.blocks.clone();
        if target == BlockType::Divider {
            self.blocks[block_idx] = ModelBlock::new(BlockType::Divider, "");
        } else {
            self.blocks[block_idx].kind = target;
        }
        self.record_mutation(before);
    }

    fn duplicate_block(&mut self, block_idx: usize) {
        if block_idx >= self.blocks.len() {
            return;
        }
        let before = self.blocks.clone();
        let copy = self.blocks[block_idx].clone();
        self.blocks.insert(block_idx + 1, copy);
        self.record_mutation(before);
    }

    fn delete_block(&mut self, block_idx: usize) {
        if block_idx >= self.blocks.len() {
            return;
        }
        let before = self.blocks.clone();
        if self.blocks.len() == 1 {
            self.blocks[0] = ModelBlock::empty_text();
        } else {
            self.blocks.remove(block_idx);
        }
        self.record_mutation(before);
    }

    fn move_block(&mut self, from: usize, to: usize) {
        let len = self.blocks.len();
        if from >= len || len <= 1 {
            return;
        }
        let target = to.min(len - 1);
        if from == target {
            return;
        }
        let before = self.blocks.clone();
        let item = self.blocks.remove(from);
        self.blocks.insert(target, item);
        self.record_mutation(before);
    }

    fn undo(&mut self) {
        if self.undo_log.is_empty() {
            return;
        }
        let idx = match self.undo_cursor {
            Some(0) => return,
            Some(c) => c - 1,
            None => self.undo_log.len() - 1,
        };
        let target = self.undo_log[idx].before.clone();
        let prev = std::mem::replace(&mut self.blocks, target);
        self.undo_cursor = Some(idx);
        self.undo_log.push(ModelUndoEntry { before: prev });
        let inv_idx = self.undo_log.len() - 1;
        self.redo_indices.push(inv_idx);
        self.dirty = true;
    }

    fn redo(&mut self) {
        let Some(inv_idx) = self.redo_indices.pop() else {
            return;
        };
        let Some(target) = self.undo_log.get(inv_idx).map(|e| e.before.clone()) else {
            return;
        };
        let prev = std::mem::replace(&mut self.blocks, target);
        self.undo_log.push(ModelUndoEntry { before: prev });
        if let Some(ref mut c) = self.undo_cursor {
            *c = (*c + 1).min(self.undo_log.len());
        }
        self.dirty = true;
    }
}

/// Independent binary split-layout model tracking nested relative visual rectangles (`[0, 1]^2`).
#[derive(Debug, Clone)]
enum ModelLayout {
    Leaf {
        id: usize,
        tabs: Vec<usize>,
        active_tab: usize,
    },
    Split {
        axis: SplitAxis,
        first: Box<ModelLayout>,
        second: Box<ModelLayout>,
    },
}

#[derive(Debug, Clone)]
struct ModelPaneSummary {
    id: usize,
    rect: PaneRect,
    tabs: Vec<usize>,
    active_tab: usize,
}

impl ModelLayout {
    fn collect_panes(&self, area: PaneRect, out: &mut Vec<ModelPaneSummary>) {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } => out.push(ModelPaneSummary {
                id: *id,
                rect: area,
                tabs: tabs.clone(),
                active_tab: *active_tab,
            }),
            Self::Split {
                axis,
                first,
                second,
            } => {
                // Independent `[0, 1]^2` half-split geometry calculation (matching default 50/50 split).
                let (a, b) = match axis {
                    SplitAxis::Vertical => {
                        let half_w = area.width * 0.5;
                        (
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                width: half_w,
                                height: area.height,
                            },
                            PaneRect {
                                x: area.x + half_w,
                                y: area.y,
                                width: area.width - half_w,
                                height: area.height,
                            },
                        )
                    }
                    SplitAxis::Horizontal => {
                        let half_h = area.height * 0.5;
                        (
                            PaneRect {
                                x: area.x,
                                y: area.y,
                                width: area.width,
                                height: half_h,
                            },
                            PaneRect {
                                x: area.x,
                                y: area.y + half_h,
                                width: area.width,
                                height: area.height - half_h,
                            },
                        )
                    }
                };
                first.collect_panes(a, out);
                second.collect_panes(b, out);
            }
        }
    }

    fn panes(&self) -> Vec<ModelPaneSummary> {
        let mut out = Vec::new();
        self.collect_panes(PaneRect::FULL, &mut out);
        out
    }

    fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    fn first_leaf_id(&self) -> usize {
        match self {
            Self::Leaf { id, .. } => *id,
            Self::Split { first, .. } => first.first_leaf_id(),
        }
    }

    fn find_leaf(&self, target_id: usize) -> Option<(&[usize], usize)> {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } if *id == target_id => Some((tabs, *active_tab)),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf(target_id)
                .or_else(|| second.find_leaf(target_id)),
        }
    }

    fn find_leaf_mut(&mut self, target_id: usize) -> Option<(&mut Vec<usize>, &mut usize)> {
        match self {
            Self::Leaf {
                id,
                tabs,
                active_tab,
            } if *id == target_id => Some((tabs, active_tab)),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .find_leaf_mut(target_id)
                .or_else(|| second.find_leaf_mut(target_id)),
        }
    }

    fn split_leaf(
        &mut self,
        target_id: usize,
        axis: SplitAxis,
        place_first: bool,
        new_leaf: ModelLayout,
    ) -> bool {
        match self {
            Self::Leaf { id, .. } if *id == target_id => {
                let placeholder = Self::Leaf {
                    id: 0,
                    tabs: Vec::new(),
                    active_tab: 0,
                };
                let existing = std::mem::replace(self, placeholder);
                *self = if place_first {
                    Self::Split {
                        axis,
                        first: Box::new(new_leaf),
                        second: Box::new(existing),
                    }
                } else {
                    Self::Split {
                        axis,
                        first: Box::new(existing),
                        second: Box::new(new_leaf),
                    }
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                if first.split_leaf(target_id, axis, place_first, new_leaf.clone()) {
                    true
                } else {
                    second.split_leaf(target_id, axis, place_first, new_leaf)
                }
            }
        }
    }

    fn remove_leaf(self, target_id: usize) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if id == target_id => None,
            leaf @ Self::Leaf { .. } => Some(leaf),
            Self::Split {
                axis,
                first,
                second,
            } => match (first.remove_leaf(target_id), second.remove_leaf(target_id)) {
                (Some(f), Some(s)) => Some(Self::Split {
                    axis,
                    first: Box::new(f),
                    second: Box::new(s),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    fn clone_leaf(&self, target_id: usize) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if *id == target_id => Some(self.clone()),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .clone_leaf(target_id)
                .or_else(|| second.clone_leaf(target_id)),
        }
    }
}

type DiskFileMap = BTreeMap<PathBuf, Vec<ModelBlock>>;

/// Completely independent specification of Folio's UI state machine.
/// Never reads back document state, layout rects, headings, or stats from `FolioApp`.
#[derive(Debug, Clone)]
struct ReferenceUiModel {
    docs: BTreeMap<usize, ModelDoc>,
    next_doc_id: usize,
    layout: ModelLayout,
    next_pane_id: usize,
    focused_pane_id: usize,

    // Persisted application settings & on-disk file snapshots
    settings: AppSettings,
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
        let (title, path, blocks) = if let Some(p) = cli_path.clone() {
            let name = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("Untitled.folio")
                .to_owned();
            let blocks = disk_files
                .get(&p)
                .cloned()
                .unwrap_or_else(|| vec![ModelBlock::empty_text()]);
            (name, Some(p), blocks)
        } else {
            (
                "Welcome.folio".to_owned(),
                None,
                ModelBlock::from_pairs(WELCOME_BLOCKS),
            )
        };

        let has_custom = path
            .as_ref()
            .is_some_and(|p| settings.document_citations.contains_key(p));
        let cite_cfg = settings.citation_settings_for_path(path.as_deref());

        if let Some(p) = cli_path {
            settings.record_recent_file(p);
        }

        docs.insert(1, ModelDoc::new(title, path, blocks, cite_cfg, has_custom));

        Self {
            docs,
            next_doc_id: 2,
            layout: ModelLayout::Leaf {
                id: 1,
                tabs: vec![1],
                active_tab: 0,
            },
            next_pane_id: 2,
            focused_pane_id: 1,
            settings,
            disk_files,
            file_menu_open: false,
            file_menu_sub: FileMenuSubmenu::None,
            settings_open: false,
            settings_tab: SettingsTab::Typography,
        }
    }

    fn alloc_pane_id(&mut self) -> usize {
        let id = self.next_pane_id;
        self.next_pane_id += 1;
        id
    }

    fn active_doc_id(&self) -> usize {
        let (tabs, active) = self
            .layout
            .find_leaf(self.focused_pane_id)
            .expect("focused model pane exists");
        tabs[active]
    }

    fn active_doc(&self) -> &ModelDoc {
        &self.docs[&self.active_doc_id()]
    }

    fn active_doc_mut(&mut self) -> &mut ModelDoc {
        let id = self.active_doc_id();
        self.docs.get_mut(&id).expect("active model doc exists")
    }

    fn pane_id_at_dfs(&self, dfs_idx: usize) -> Option<usize> {
        self.layout.panes().get(dfs_idx).map(|p| p.id)
    }

    fn reorder_tab_in_pane(&mut self, from_pid: usize, from_tab: usize, slot: usize) {
        if let Some((tabs, active)) = self.layout.find_leaf_mut(from_pid) {
            let doc = tabs.remove(from_tab);
            let raw_slot = if slot > from_tab { slot - 1 } else { slot };
            let insert_at = raw_slot.min(tabs.len());
            tabs.insert(insert_at, doc);
            *active = insert_at;
        }
        self.focused_pane_id = from_pid;
    }

    fn new_tab(&mut self) {
        let id = self.next_doc_id;
        self.next_doc_id += 1;
        let title = format!("Untitled-{id}.folio");
        self.docs.insert(
            id,
            ModelDoc::new(
                title,
                None,
                vec![ModelBlock::new(BlockType::Heading1, "Untitled")],
                DocumentCitationSettings {
                    citation_style: self.settings.citation_style,
                    placement: self.settings.placement,
                },
                false,
            ),
        );
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id) {
            tabs.push(id);
            *active = tabs.len() - 1;
        }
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
        let blocks = self
            .disk_files
            .get(&path)
            .cloned()
            .unwrap_or_else(|| vec![ModelBlock::empty_text()]);
        let has_custom = self.settings.document_citations.contains_key(&path);
        let cite_cfg = self.settings.citation_settings_for_path(Some(&path));
        self.docs.insert(
            id,
            ModelDoc::new(title, Some(path.clone()), blocks, cite_cfg, has_custom),
        );
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id) {
            tabs.push(id);
            *active = tabs.len() - 1;
        }
        self.settings.record_recent_file(path);
    }

    fn select_tab(&mut self, pane_dfs_idx: usize, tab_idx: usize) {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return;
        };
        if let Some((tabs, active)) = self.layout.find_leaf_mut(pid)
            && tab_idx < tabs.len()
        {
            *active = tab_idx;
            self.focused_pane_id = pid;
        }
    }

    fn close_tab(&mut self, pane_dfs_idx: usize, tab_idx: usize) {
        let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) else {
            return;
        };
        let pane_count = self.layout.leaf_count();
        let Some((tabs_len, _)) = self.layout.find_leaf(pid).map(|(t, a)| (t.len(), a)) else {
            return;
        };
        if tab_idx >= tabs_len || (pane_count == 1 && tabs_len == 1) {
            return;
        }
        if let Some((tabs, active)) = self.layout.find_leaf_mut(pid) {
            tabs.remove(tab_idx);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
        }
        if tabs_len == 1 {
            self.remove_pane_by_id(pid);
        }
    }

    fn remove_pane_by_id(&mut self, pid: usize) {
        let placeholder = ModelLayout::Leaf {
            id: 0,
            tabs: Vec::new(),
            active_tab: 0,
        };
        let old = std::mem::replace(&mut self.layout, placeholder);
        if let Some(next_layout) = old.remove_leaf(pid) {
            self.layout = next_layout;
            if self.focused_pane_id == pid {
                self.focused_pane_id = self.layout.first_leaf_id();
            }
        }
    }

    fn drag_tab(
        &mut self,
        from_pane_dfs: usize,
        from_tab: usize,
        to_pane_dfs: usize,
        zone: SimDropZone,
    ) {
        let Some(from_pid) = self.pane_id_at_dfs(from_pane_dfs) else {
            return;
        };
        let Some(to_pid) = self.pane_id_at_dfs(to_pane_dfs) else {
            return;
        };
        let Some(from_len) = self.layout.find_leaf(from_pid).map(|(t, _)| t.len()) else {
            return;
        };
        if from_tab >= from_len {
            return;
        }
        // Pressing a tab selects it first (`TabDragStart`).
        if let Some((_, active)) = self.layout.find_leaf_mut(from_pid) {
            *active = from_tab;
        }
        self.focused_pane_id = from_pid;

        // Lone tab in a single-pane workspace never starts a drag.
        if self.layout.leaf_count() == 1 && from_len <= 1 {
            return;
        }

        if from_pid == to_pid {
            match zone {
                SimDropZone::Center => return,
                SimDropZone::TabSlot(slot) => {
                    self.reorder_tab_in_pane(from_pid, from_tab, slot);
                    return;
                }
                SimDropZone::Left | SimDropZone::Right | SimDropZone::Top | SimDropZone::Bottom => {
                    if from_len <= 1 {
                        return;
                    }
                }
            }
        }

        let dragged_doc = {
            let (tabs, active) = self
                .layout
                .find_leaf_mut(from_pid)
                .expect("from_pid exists");
            let doc = tabs.remove(from_tab);
            if !tabs.is_empty() {
                *active = (*active).min(tabs.len() - 1);
            }
            doc
        };

        let mut target_focus = to_pid;
        match zone {
            SimDropZone::Center => {
                if let Some((tabs, active)) = self.layout.find_leaf_mut(to_pid) {
                    tabs.push(dragged_doc);
                    *active = tabs.len() - 1;
                }
            }
            SimDropZone::TabSlot(slot) => {
                if let Some((tabs, active)) = self.layout.find_leaf_mut(to_pid) {
                    let idx = slot.min(tabs.len());
                    tabs.insert(idx, dragged_doc);
                    *active = idx;
                }
            }
            SimDropZone::Left | SimDropZone::Right | SimDropZone::Top | SimDropZone::Bottom => {
                let (axis, place_first) = match zone {
                    SimDropZone::Left => (SplitAxis::Vertical, true),
                    SimDropZone::Right => (SplitAxis::Vertical, false),
                    SimDropZone::Top => (SplitAxis::Horizontal, true),
                    SimDropZone::Bottom => (SplitAxis::Horizontal, false),
                    _ => unreachable!(),
                };
                let new_id = self.alloc_pane_id();
                let new_leaf = ModelLayout::Leaf {
                    id: new_id,
                    tabs: vec![dragged_doc],
                    active_tab: 0,
                };
                self.layout.split_leaf(to_pid, axis, place_first, new_leaf);
                target_focus = new_id;
            }
        }

        if from_pid != target_focus
            && self
                .layout
                .find_leaf(from_pid)
                .is_some_and(|(tabs, _)| tabs.is_empty())
        {
            self.remove_pane_by_id(from_pid);
        }
        self.focused_pane_id = target_focus;
    }

    fn split_focused_keyboard(&mut self, vertical: bool) {
        let doc_id = self.active_doc_id();
        let axis = if vertical {
            SplitAxis::Vertical
        } else {
            SplitAxis::Horizontal
        };
        let new_id = self.alloc_pane_id();
        let new_leaf = ModelLayout::Leaf {
            id: new_id,
            tabs: vec![doc_id],
            active_tab: 0,
        };
        self.layout
            .split_leaf(self.focused_pane_id, axis, false, new_leaf);
        self.focused_pane_id = new_id;
    }

    fn focus_next_pane(&mut self) {
        let panes = self.layout.panes();
        let cur_idx = panes
            .iter()
            .position(|p| p.id == self.focused_pane_id)
            .unwrap_or(0);
        self.focused_pane_id = panes[(cur_idx + 1) % panes.len()].id;
    }

    fn focus_pane(&mut self, pane_dfs_idx: usize) {
        if let Some(pid) = self.pane_id_at_dfs(pane_dfs_idx) {
            self.focused_pane_id = pid;
            self.settings_open = false;
        }
    }

    fn next_tab_in_focused_pane(&mut self) {
        if let Some((tabs, active)) = self.layout.find_leaf_mut(self.focused_pane_id)
            && tabs.len() > 1
        {
            *active = (*active + 1) % tabs.len();
        }
    }

    fn close_active_tab_in_focused_pane(&mut self) {
        let panes = self.layout.panes();
        if let Some(p_idx) = panes.iter().position(|p| p.id == self.focused_pane_id) {
            let t_idx = panes[p_idx].active_tab;
            self.close_tab(p_idx, t_idx);
        }
    }

    fn close_current_pane(&mut self) {
        if self.layout.leaf_count() <= 1 {
            return;
        }
        self.remove_pane_by_id(self.focused_pane_id);
    }

    fn keep_only_current_pane(&mut self) {
        if let Some(leaf) = self.layout.clone_leaf(self.focused_pane_id) {
            self.layout = leaf;
        }
    }

    fn save_active_to(&mut self, path: PathBuf) {
        let new_title = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Document.folio")
            .to_owned();
        let (blocks, custom_cfg) = {
            let doc = self.active_doc_mut();
            doc.path = Some(path.clone());
            doc.title = new_title;
            doc.dirty = false;
            let cfg = doc
                .has_custom_citations
                .then_some(DocumentCitationSettings {
                    citation_style: doc.citation_style,
                    placement: doc.placement,
                });
            (doc.blocks.clone(), cfg)
        };
        self.disk_files.insert(path.clone(), blocks);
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
}

#[derive(Debug, Clone)]
struct ExpectedPaneView {
    rect: PaneRect,
    tabs: Vec<(String, bool)>,
    active_tab: usize,
}

impl ReferenceUiModel {
    fn expected_panes_view(&self) -> Vec<ExpectedPaneView> {
        self.layout
            .panes()
            .into_iter()
            .map(|p| {
                let tabs = p
                    .tabs
                    .iter()
                    .map(|doc_id| {
                        let d = &self.docs[doc_id];
                        (d.title.clone(), d.dirty)
                    })
                    .collect();
                ExpectedPaneView {
                    rect: p.rect,
                    tabs,
                    active_tab: p.active_tab,
                }
            })
            .collect()
    }

    fn focused_pane_dfs_idx(&self) -> usize {
        self.layout
            .panes()
            .iter()
            .position(|p| p.id == self.focused_pane_id)
            .expect("focused model pane in layout")
    }
}

// =========================================================================
// Test Harness executing actions on FolioApp + asserting differential oracle
// =========================================================================

fn setup_fixtures(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>, DiskFileMap) {
    let mut fixture_paths = Vec::new();
    let mut disk = BTreeMap::new();
    for fx in FIXTURES {
        let p = dir.join(fx.filename);
        fs::write(&p, fx.markdown).expect("write fixture");
        disk.insert(p.clone(), ModelBlock::from_pairs(fx.initial_blocks));
        fixture_paths.push(p);
    }
    let save_paths = (0..SAVE_SLOT_COUNT)
        .map(|slot| dir.join(format!("saved-{slot}.folio")))
        .collect();
    (fixture_paths, save_paths, disk)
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

struct StepCheckCtx<'a> {
    settings_path: &'a Path,
    step_idx: usize,
    action: &'a UiAction,
    verify_render_cache: bool,
}

fn assert_panes_and_doc_match(
    snap: &folio_ui::app::FolioUiSnapshot,
    model: &ReferenceUiModel,
    step_idx: usize,
    action: &UiAction,
) {
    let expected_panes = model.expected_panes_view();
    assert_eq!(
        snap.panes.len(),
        expected_panes.len(),
        "step {step_idx} ({action:?}): visible pane count diverged"
    );
    for (idx, (actual, expected)) in snap.panes.iter().zip(expected_panes.iter()).enumerate() {
        assert!(
            actual.rect.approx_eq(expected.rect, 1e-4),
            "step {step_idx} ({action:?}): pane {idx} normalized rect diverged: actual {:?} != model {:?}",
            actual.rect,
            expected.rect
        );
        assert_eq!(
            actual.tabs, expected.tabs,
            "step {step_idx} ({action:?}): pane {idx} tabs diverged"
        );
        assert_eq!(
            actual.active_tab, expected.active_tab,
            "step {step_idx} ({action:?}): pane {idx} active_tab diverged"
        );
    }
    assert_eq!(
        snap.is_single_pane,
        expected_panes.len() == 1,
        "step {step_idx} ({action:?}): is_single_pane mismatch"
    );
    let actual_focus_idx = snap
        .panes
        .iter()
        .position(|p| p.pane_id == snap.focused_pane)
        .expect("focused pane must exist in pane list");
    assert_eq!(
        actual_focus_idx,
        model.focused_pane_dfs_idx(),
        "step {step_idx} ({action:?}): focused pane index diverged"
    );

    let active_model = model.active_doc();
    assert_eq!(
        snap.active_doc_blocks,
        active_model.blocks_view(),
        "step {step_idx} ({action:?}): active document blocks (type, text) diverged from naive String model"
    );
    assert_eq!(
        snap.active_doc_word_count,
        active_model.word_count(),
        "step {step_idx} ({action:?}): live status-bar word_count diverged from model"
    );
    assert_eq!(
        snap.active_doc_paragraph_count,
        active_model.paragraph_count(),
        "step {step_idx} ({action:?}): live status-bar paragraph_count diverged from model"
    );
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
        snap.active_doc_has_custom_citations, active_model.has_custom_citations,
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
}

fn assert_chrome_and_oracles_match(
    app: &FolioApp,
    snap: &folio_ui::app::FolioUiSnapshot,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        snap.panels.outline_open, model.settings.panels.outline_open,
        "step {step_idx}: outline_open"
    );
    assert_eq!(
        snap.left_drawer_tab, model.settings.left_drawer_tab,
        "step {step_idx}: left_drawer_tab"
    );
    assert_eq!(
        snap.panels.right_panel_open, model.settings.panels.right_panel_open,
        "step {step_idx}: right_panel_open"
    );
    assert_eq!(
        snap.right_drawer_tab, model.settings.right_drawer_tab,
        "step {step_idx}: right_drawer_tab"
    );
    assert_eq!(
        snap.overlays.settings_open, model.settings_open,
        "step {step_idx}: settings_open"
    );
    assert_eq!(
        snap.settings_tab, model.settings_tab,
        "step {step_idx}: settings_tab"
    );
    assert_eq!(
        snap.overlays.file_menu_open, model.file_menu_open,
        "step {step_idx}: file_menu_open"
    );
    assert_eq!(
        snap.file_menu_sub, model.file_menu_sub,
        "step {step_idx}: file_menu_sub"
    );
    assert_eq!(
        snap.recent_files, model.settings.recent_files,
        "step {step_idx}: recent_files"
    );
    assert!(
        snap.recent_files.len() <= MAX_RECENT_FILES,
        "recent_files exceeded MAX_RECENT_FILES"
    );
    assert!(
        !snap.overlays.is_dragging_tab,
        "step {step_idx} ({action:?}): dragging_tab must never remain stuck active"
    );

    if snap.panels.outline_open {
        let fresh_headings = app.recompute_active_headings();
        assert_eq!(
            snap.active_doc_headings, fresh_headings,
            "step {step_idx} ({action:?}): cached Outline headings lagged behind DocumentBuffer"
        );
        assert_eq!(
            snap.active_doc_headings,
            model.active_doc().headings(),
            "step {step_idx} ({action:?}): Outline headings diverged from model blocks"
        );
    }

    if !shared_spell_dict().is_empty() {
        let fresh_issues = app.recompute_active_spell_issues();
        assert_eq!(
            snap.spell_issues, fresh_issues,
            "step {step_idx} ({action:?}): SharedSpellCache doc_issues diverged from active DocumentBuffer"
        );
        if !model.settings.spellcheck_enabled {
            assert_eq!(
                snap.spell_issue_count, 0,
                "step {step_idx} ({action:?}): spell issue count must be 0 when spellcheck is off"
            );
        }
    }

    assert_citation_cache_oracle_matches(app, snap, step_idx, action);

    if ctx.settings_path.exists() {
        let on_disk = AppSettings::load_from_path(ctx.settings_path);
        assert_eq!(
            on_disk,
            model.settings.clone().sanitized(),
            "step {step_idx} ({action:?}): settings.json on disk diverged from model"
        );
    }
}

fn assert_citation_cache_oracle_matches(
    app: &FolioApp,
    snap: &folio_ui::app::FolioUiSnapshot,
    step_idx: usize,
    action: &UiAction,
) {
    let Some(active_doc_id) = snap.active_doc_id else {
        return;
    };
    let Some(open) = app.documents.get(&active_doc_id) else {
        return;
    };
    let (doc_version, fresh_occs, block_gens) = open.doc.read(|buf| {
        let gens: Vec<(usize, u64)> = (0..buf.block_count())
            .map(|i| (i, buf.block(i).generation))
            .collect();
        (
            buf.version(),
            folio_core::extract_document_citations(buf),
            gens,
        )
    });
    let index_snap = app.search_index.load();
    let by_key: std::collections::HashMap<String, folio_cite::BookmarkCitation> = fresh_occs
        .iter()
        .flat_map(|o| o.items.iter())
        .filter_map(|it| {
            index_snap
                .get_by_key(&it.key)
                .map(|c| (it.key.clone(), c.clone()))
        })
        .collect();
    let fresh_formatted = folio_cite::format_document_citations(
        &fresh_occs,
        &by_key,
        open.citation_style,
        open.placement,
    );
    let cached = app.services.citation_cache.doc_output(active_doc_id.0);
    assert_eq!(
        cached.doc_version, doc_version,
        "step {step_idx} ({action:?}): SharedCitationCache doc_version lagged active DocumentBuffer"
    );
    assert_eq!(
        cached.occurrences, fresh_occs,
        "step {step_idx} ({action:?}): SharedCitationCache occurrences diverged from fresh extraction"
    );
    assert_eq!(
        cached.formatted.inline_labels, fresh_formatted.inline_labels,
        "step {step_idx} ({action:?}): SharedCitationCache inline_labels diverged from fresh CSL format"
    );
    assert_eq!(
        cached.formatted.entries.len(),
        fresh_formatted.entries.len(),
        "step {step_idx} ({action:?}): SharedCitationCache entry count diverged from fresh CSL format"
    );
    let cited_block_indices: std::collections::HashSet<usize> =
        fresh_occs.iter().map(|o| o.block_idx).collect();
    for (block_idx, block_gen) in block_gens {
        let expected = cited_block_indices.contains(&block_idx);
        assert_eq!(
            app.services.citation_cache.block_has_citations(
                block_gen,
                active_doc_id.0,
                doc_version,
                || !expected
            ),
            expected,
            "step {step_idx} ({action:?}): sparse SharedCitationCache::block_has_citations diverged"
        );
    }
}

fn assert_render_cache_matches(
    app: &FolioApp,
    snap: &folio_ui::app::FolioUiSnapshot,
    step_idx: usize,
    action: &UiAction,
) {
    for pane in &snap.panes {
        let pane_w = (1280.0 * pane.rect.width).max(240.0);
        let pane_h = (760.0 * pane.rect.height).max(200.0);
        let (cached, uncached) = app
            .render_pane_cached_vs_uncached(pane.pane_id, pane_w, pane_h)
            .expect("visible pane renders cached vs uncached pair");
        assert_eq!(
            cached.glyph_count, uncached.glyph_count,
            "step {step_idx} ({action:?}): pane {:?} cached glyph_count ({}) != fresh uncached ({})",
            pane.pane_id, cached.glyph_count, uncached.glyph_count
        );
        assert_eq!(
            cached.rect_count, uncached.rect_count,
            "step {step_idx} ({action:?}): pane {:?} cached rect_count ({}) != fresh uncached ({})",
            pane.pane_id, cached.rect_count, uncached.rect_count
        );
        assert_eq!(
            cached.visible_blocks, uncached.visible_blocks,
            "step {step_idx} ({action:?}): pane {:?} visible_blocks diverged from uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.block_rects.len(),
            uncached.block_rects.len(),
            "step {step_idx} ({action:?}): pane {:?} block_rects count diverged",
            pane.pane_id
        );
    }
}

fn assert_app_matches_model(app: &mut FolioApp, model: &ReferenceUiModel, ctx: &StepCheckCtx<'_>) {
    app.check_internal_invariants();
    app.flush_background_workers_sync();
    let snap = app.inspect_ui_state();
    assert_panes_and_doc_match(&snap, model, ctx.step_idx, ctx.action);
    assert_chrome_and_oracles_match(app, &snap, model, ctx);
    if ctx.verify_render_cache {
        assert_render_cache_matches(app, &snap, ctx.step_idx, ctx.action);
    }
}

struct StepHarness<'a> {
    fixtures: &'a [PathBuf],
    save_paths: &'a [PathBuf],
    settings_path: &'a Path,
}

fn execute_step(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_>,
    action: &UiAction,
) {
    match action {
        UiAction::NewTab
        | UiAction::OpenFixtureOrSaved(_)
        | UiAction::SelectTab { .. }
        | UiAction::CloseTab { .. }
        | UiAction::SaveActiveToSlot(_)
        | UiAction::DragTab { .. }
        | UiAction::SplitPaneKeyboard { .. }
        | UiAction::FocusNextPane
        | UiAction::FocusPaneClick(_)
        | UiAction::NextTabKeyboard
        | UiAction::CloseTabKeyboard
        | UiAction::CloseCurrentPane
        | UiAction::KeepOnlyCurrentPane => execute_workspace_action(app, model, harness, action),

        UiAction::TypeInBlock { .. }
        | UiAction::PressEnter { .. }
        | UiAction::PressBackspace { .. }
        | UiAction::InsertBlock { .. }
        | UiAction::ConvertBlock { .. }
        | UiAction::DuplicateBlock(_)
        | UiAction::DeleteBlock(_)
        | UiAction::MoveBlock { .. }
        | UiAction::ContextUndo
        | UiAction::ContextRedo => execute_editing_action(app, model, action),

        UiAction::MutateSetting(m) => execute_typo_mutation(app, model, *m),
        _ => execute_chrome_and_settings_action(app, model, harness, action),
    }
}

fn execute_workspace_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_>,
    action: &UiAction,
) {
    let pane_ids: Vec<PaneId> = app
        .inspect_ui_state()
        .panes
        .iter()
        .map(|p| p.pane_id)
        .collect();
    let fixtures = harness.fixtures;
    let save_paths = harness.save_paths;
    match action {
        UiAction::NewTab => {
            let focused = app.workspace.focused_pane;
            let _ = app.update(Message::NewTabInPane(focused));
            model.new_tab();
        }
        UiAction::OpenFixtureOrSaved(idx) => {
            let path = if *idx < fixtures.len() {
                fixtures[*idx].clone()
            } else {
                let save_p = &save_paths[(*idx - fixtures.len()) % save_paths.len()];
                if save_p.exists() {
                    save_p.clone()
                } else {
                    fixtures[*idx % fixtures.len()].clone()
                }
            };
            let _ = app.open_file_in_focused_pane(path.clone());
            model.open_file(path);
        }
        UiAction::SelectTab {
            pane_slot,
            tab_slot,
        } => {
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::SelectTab(pid, t_idx));
            model.select_tab(p_idx, t_idx);
        }
        UiAction::CloseTab {
            pane_slot,
            tab_slot,
        } => {
            let p_idx = pane_slot % pane_ids.len();
            let pid = pane_ids[p_idx];
            let tabs_len = app.workspace.tabs_of(pid).map_or(1, |t| t.len()).max(1);
            let t_idx = tab_slot % tabs_len;
            let _ = app.update(Message::CloseTab(pid, t_idx));
            model.close_tab(p_idx, t_idx);
        }
        UiAction::SaveActiveToSlot(slot) => {
            let path = save_paths[slot % save_paths.len()].clone();
            app.save_active_document_to_path(path.clone())
                .expect("save active doc to .folio slot");
            model.save_active_to(path);
        }
        UiAction::DragTab {
            from_pane_slot,
            from_tab_slot,
            to_pane_slot,
            zone,
        } => {
            execute_drag_tab_action(
                app,
                model,
                &pane_ids,
                (*from_pane_slot, *from_tab_slot, *to_pane_slot, *zone),
            );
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
            model.split_focused_keyboard(*vertical);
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
            let _ = app.update(Message::Document(DocumentSignal::Focused {
                pane_id: pid.0,
            }));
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
        _ => {}
    }
}

fn execute_drag_tab_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    pane_ids: &[PaneId],
    drag: (usize, usize, usize, SimDropZone),
) {
    let (from_pane_slot, from_tab_slot, to_pane_slot, zone) = drag;
    let fp_idx = from_pane_slot % pane_ids.len();
    let tp_idx = to_pane_slot % pane_ids.len();
    let from_pid = pane_ids[fp_idx];
    let to_pid = pane_ids[tp_idx];
    let tabs_len = app
        .workspace
        .tabs_of(from_pid)
        .map_or(1, |t| t.len())
        .max(1);
    let ft_idx = from_tab_slot % tabs_len;
    let title = app
        .workspace
        .tabs_of(from_pid)
        .and_then(|t| t.get(ft_idx))
        .map(|t| t.title.clone())
        .unwrap_or_default();

    let _ = app.update(Message::TabDragStart(from_pid, ft_idx, title));
    if pane_ids.len() == 1 && tabs_len <= 1 {
        assert!(
            !app.inspect_ui_state().overlays.is_dragging_tab,
            "lone tab drag in single pane must NOT activate dragging_tab"
        );
    }
    let _ = app.update(Message::TabHoverDrop(Some((to_pid, zone.to_drop_zone()))));
    let _ = app.update(Message::TabDropOn(to_pid, zone.to_drop_zone()));
    model.drag_tab(fp_idx, ft_idx, tp_idx, zone);
}

fn execute_editing_action(app: &mut FolioApp, model: &mut ReferenceUiModel, action: &UiAction) {
    match action {
        UiAction::TypeInBlock {
            block_slot,
            pos_kind,
            snippet_idx,
        } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let block = &model.active_doc().blocks[b_idx];
            if !block.is_text_editable() {
                return;
            }
            let offset = pos_kind.byte_offset(&block.text);
            let snippet = TEXT_SNIPPETS[snippet_idx % TEXT_SNIPPETS.len()];
            app.type_in_block_at(b_idx, offset, snippet);
            model.active_doc_mut().type_in_block(b_idx, offset, snippet);
        }
        UiAction::PressEnter {
            block_slot,
            pos_kind,
        } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let block = &model.active_doc().blocks[b_idx];
            if block.kind == BlockType::Table {
                return;
            }
            let offset = pos_kind.byte_offset(&block.text);
            app.press_enter_at(b_idx, offset);
            model.active_doc_mut().press_enter(b_idx, offset);
        }
        UiAction::PressBackspace {
            block_slot,
            pos_kind,
        } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let block = &model.active_doc().blocks[b_idx];
            if block.kind == BlockType::Table {
                return;
            }
            let offset = pos_kind.byte_offset(&block.text);
            app.press_backspace_at(b_idx, offset);
            model.active_doc_mut().press_backspace(b_idx, offset);
        }
        UiAction::InsertBlock {
            after_slot,
            at_end,
            block_type,
        } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let after_idx = if *at_end {
                b_count - 1
            } else {
                after_slot % b_count
            };
            let _ = app.update(Message::InsertBlockType(pane_id, after_idx, *block_type));
            model.active_doc_mut().insert_block(after_idx, *block_type);
        }
        UiAction::ConvertBlock { block_slot, target } => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = block_slot % b_count;
            let _ = app.update(Message::BlockMenuConvert(pane_id, b_idx, *target));
            model.active_doc_mut().convert_block(b_idx, *target);
        }
        UiAction::DuplicateBlock(slot) => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = slot % b_count;
            let _ = app.update(Message::BlockMenuDuplicate(pane_id, b_idx));
            model.active_doc_mut().duplicate_block(b_idx);
        }
        UiAction::DeleteBlock(slot) => {
            let pane_id = app.workspace.focused_pane;
            let b_count = model.active_doc().blocks.len().max(1);
            let b_idx = slot % b_count;
            let _ = app.update(Message::BlockMenuDelete(pane_id, b_idx));
            model.active_doc_mut().delete_block(b_idx);
        }
        UiAction::MoveBlock { from_slot, to_slot } => {
            let b_count = model.active_doc().blocks.len().max(1);
            let from = from_slot % b_count;
            let to = to_slot % b_count;
            app.move_block_in_active_pane(from, to);
            model.active_doc_mut().move_block(from, to);
        }
        UiAction::ContextUndo => {
            let _ = app.update(Message::ContextUndo);
            model.active_doc_mut().undo();
        }
        UiAction::ContextRedo => {
            let _ = app.update(Message::ContextRedo);
            model.active_doc_mut().redo();
        }
        _ => {}
    }
}

fn execute_typo_mutation(app: &mut FolioApp, model: &mut ReferenceUiModel, m: TypoMutation) {
    match m {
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
            model.settings.opentype.enable_ligatures = v;
        }
        TypoMutation::Hyphenation(v) => {
            let _ = app.update(Message::SetHyphenation(v));
            model.settings.opentype.enable_hyphenation = v;
        }
        TypoMutation::HangingPunct(v) => {
            let _ = app.update(Message::SetHangingPunctuation(v));
            model.settings.opentype.enable_hanging_punctuation = v;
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
    }
}

fn execute_citation_settings_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
) {
    match action {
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
            let _ = app.update(Message::SelectDocumentPlacement(PlacementChoice(
                *placement,
            )));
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
        _ => {}
    }
}

fn execute_chrome_and_settings_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_>,
    action: &UiAction,
) {
    let fixtures = harness.fixtures;
    let save_paths = harness.save_paths;
    let settings_path = harness.settings_path;
    match action {
        UiAction::ToggleOutline => {
            let _ = app.update(Message::ToggleOutline);
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.panels.outline_open = !model.settings.panels.outline_open;
        }
        UiAction::SelectLeftDrawer(drawer) => {
            let _ = app.update(Message::SelectLeftDrawer(*drawer));
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.panels.outline_open = true;
            model.settings.left_drawer_tab = *drawer;
        }
        UiAction::ToggleRightPanel => {
            let _ = app.update(Message::ToggleRightPanel);
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.panels.right_panel_open = !model.settings.panels.right_panel_open;
        }
        UiAction::SelectRightDrawer(drawer) => {
            let _ = app.update(Message::SelectRightDrawer(*drawer));
            model.file_menu_open = false;
            model.file_menu_sub = FileMenuSubmenu::None;
            model.settings.panels.right_panel_open = true;
            model.settings.right_drawer_tab = *drawer;
        }
        UiAction::SetDocCitationStyle(_)
        | UiAction::SetDocPlacement(_)
        | UiAction::ResetDocCitations
        | UiAction::SetDefaultCitationStyle(_)
        | UiAction::SetDefaultPlacement(_) => execute_citation_settings_action(app, model, action),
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
        UiAction::Relaunch { cli_slot } => {
            let cli_path = cli_slot.map(|i| {
                if i < fixtures.len() {
                    fixtures[i].clone()
                } else {
                    let save_p = &save_paths[(i - fixtures.len()) % save_paths.len()];
                    if save_p.exists() {
                        save_p.clone()
                    } else {
                        fixtures[i % fixtures.len()].clone()
                    }
                }
            });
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
        _ => {}
    }
}

// =========================================================================
// Layer 1: Stateful Model-Based PBT over FolioApp + Blocks + Layout + Cache
// =========================================================================

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_cases("FOLIO_PBT_L1_CASES", 64),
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
        let (fixtures, save_paths, disk_files) = setup_fixtures(tmp.path());
        let settings_path = tmp.path().join("settings.json");
        let start_file = fixtures[initial_fixture].clone();

        let mut app = boot_headless_app(settings_path.clone(), vec![start_file.clone()]);
        let mut model = ReferenceUiModel::boot(AppSettings::default(), disk_files, Some(start_file));

        let harness = StepHarness {
            fixtures: &fixtures,
            save_paths: &save_paths,
            settings_path: &settings_path,
        };
        assert_app_matches_model(
            &mut app,
            &model,
            &StepCheckCtx {
                settings_path: &settings_path,
                step_idx: 0,
                action: &UiAction::OpenFixtureOrSaved(initial_fixture),
                verify_render_cache: true,
            },
        );
        L1_CACHE_CHECKS.fetch_add(1, Ordering::Relaxed);

        for (i, action) in actions.iter().enumerate() {
            execute_step(&mut app, &mut model, &harness, action);
            L1_ACTIONS.fetch_add(1, Ordering::Relaxed);
            let check_cache = matches!(
                action,
                UiAction::NewTab
                    | UiAction::OpenFixtureOrSaved(_)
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
                    | UiAction::TypeInBlock { .. }
                    | UiAction::PressEnter { .. }
                    | UiAction::PressBackspace { .. }
                    | UiAction::InsertBlock { .. }
                    | UiAction::ConvertBlock { .. }
                    | UiAction::DuplicateBlock(_)
                    | UiAction::DeleteBlock(_)
                    | UiAction::MoveBlock { .. }
                    | UiAction::ContextUndo
                    | UiAction::ContextRedo
                    | UiAction::MutateSetting(_)
                    | UiAction::Relaunch { .. }
            );
            if check_cache {
                L1_CACHE_CHECKS.fetch_add(model.layout.leaf_count(), Ordering::Relaxed);
            }
            assert_app_matches_model(
                &mut app,
                &model,
                &StepCheckCtx {
                    settings_path: &settings_path,
                    step_idx: i + 1,
                    action,
                    verify_render_cache: check_cache,
                },
            );
        }

        let done_cases = L1_CASES.fetch_add(1, Ordering::Relaxed) + 1;
        if done_cases == env_cases("FOLIO_PBT_L1_CASES", 64) as usize {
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
// Layer 2: Pure-UI Real Iced Widget-Tree, Click, Drag, Typing & Shortcut PBT
// =========================================================================
// Every transition below drives ONLY real `Simulator` clicks, drags, keyboard
// shortcuts, and `typewrite` events (zero direct `app.update` or buffer shortcuts).

#[derive(Debug, Clone)]
enum ViewInteraction {
    OpenFileMenuAndSwitchSubmenus {
        test_padding_click: bool,
    },
    OpenSettingsAndClickNav(SettingsTab),
    ClickTypographyRadioOrCheck(usize),
    ClickWritingControl(usize),
    ClickCitationsDefaultPlacement(BibliographyPlacement),
    DragSecondTabOntoDropZone {
        target_pane_slot: usize,
        zone: SimDropZone,
    },
    SwitchLeftDocumentTabs(LeftDrawer),
    SwitchRightInspectorTabs(RightDrawer),
    TypeInRightBookmarksSearch(usize),
    ClickResetDocumentCitationsIfPresent,
    ToggleOutlineSidebar,
    EditActiveDocAndVerifyView(usize),
    PressEscapeKey,
}

const BOOKMARKS_QUERIES: &[&str] = &["kant", "typst", "plato"];

fn arb_view_interaction() -> impl Strategy<Value = ViewInteraction> {
    prop_oneof![
        1 => any::<bool>().prop_map(|test_padding_click| {
            ViewInteraction::OpenFileMenuAndSwitchSubmenus { test_padding_click }
        }),
        1 => prop_oneof![
            Just(SettingsTab::Typography),
            Just(SettingsTab::Writing),
            Just(SettingsTab::Citations),
            Just(SettingsTab::FirefoxSync),
        ]
        .prop_map(ViewInteraction::OpenSettingsAndClickNav),
        1 => (0usize..6).prop_map(ViewInteraction::ClickTypographyRadioOrCheck),
        1 => (0usize..3).prop_map(ViewInteraction::ClickWritingControl),
        1 => arb_placement().prop_map(ViewInteraction::ClickCitationsDefaultPlacement),
        3 => (
            0usize..4,
            prop_oneof![
                Just(SimDropZone::Right),
                Just(SimDropZone::Bottom),
                Just(SimDropZone::Left),
                Just(SimDropZone::Top),
                Just(SimDropZone::Center),
            ],
        )
            .prop_map(|(target_pane_slot, zone)| {
                ViewInteraction::DragSecondTabOntoDropZone {
                    target_pane_slot,
                    zone,
                }
            }),
        1 => prop_oneof![
            Just(LeftDrawer::Outline),
            Just(LeftDrawer::Search),
            Just(LeftDrawer::Spelling),
        ]
        .prop_map(ViewInteraction::SwitchLeftDocumentTabs),
        1 => prop_oneof![
            Just(RightDrawer::DocumentCitations),
            Just(RightDrawer::AllBookmarks),
        ]
        .prop_map(ViewInteraction::SwitchRightInspectorTabs),
        2 => (0usize..BOOKMARKS_QUERIES.len()).prop_map(ViewInteraction::TypeInRightBookmarksSearch),
        1 => Just(ViewInteraction::ClickResetDocumentCitationsIfPresent),
        1 => Just(ViewInteraction::ToggleOutlineSidebar),
        1 => (0usize..4).prop_map(ViewInteraction::EditActiveDocAndVerifyView),
        1 => Just(ViewInteraction::PressEscapeKey),
    ]
}

fn build_sim<'a>(app: &'a FolioApp) -> Simulator<'a, Message> {
    ensure_cpu_simulator_backend();
    Simulator::with_size(
        IcedSettings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    )
}

fn apply_messages(app: &mut FolioApp, msgs: Vec<Message>) -> usize {
    let count = msgs.len();
    for m in msgs {
        let _ = app.update(m);
    }
    count
}

fn key_press_char(ch: &str, modifiers: keyboard::Modifiers) -> Event {
    let key = keyboard::Key::Character(ch.into());
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text: None,
        repeat: false,
    })
}

fn key_press_named(named: keyboard::key::Named, modifiers: keyboard::Modifiers) -> Event {
    let key = keyboard::Key::Named(named);
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers,
        text: None,
        repeat: false,
    })
}

/// Dispatches a real keyboard press/release pair (with modifier transitions) through the
/// Iced widget tree first, then forwards `(press, real_status)` to `map_global_keyboard_event`.
fn send_key_through_view(app: &mut FolioApp, ev: Event) {
    let (mods, release) = match &ev {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            location,
            modifiers,
            ..
        }) => (
            *modifiers,
            Some(Event::Keyboard(keyboard::Event::KeyReleased {
                key: key.clone(),
                modified_key: modified_key.clone(),
                physical_key: *physical_key,
                location: *location,
                modifiers: *modifiers,
            })),
        ),
        _ => (keyboard::Modifiers::empty(), None),
    };
    let (status, mut msgs) = {
        let mut sim = build_sim(app);
        if !mods.is_empty() {
            let _ = sim.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(mods))]);
        }
        let statuses = sim.simulate([ev.clone()]);
        let status = statuses
            .into_iter()
            .fold(iced::event::Status::Ignored, iced::event::Status::merge);
        if let Some(rel) = release {
            let _ = sim.simulate([rel]);
        }
        if !mods.is_empty() {
            let _ = sim.simulate([Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::empty(),
            ))]);
        }
        (status, sim.into_messages().collect::<Vec<_>>())
    };
    if let Some(global_msg) = map_global_keyboard_event(ev, status, iced::window::Id::unique()) {
        msgs.push(global_msg);
    }
    apply_messages(app, msgs);
}

fn click_id_through_view(app: &mut FolioApp, id_str: &str) -> Result<Rectangle, String> {
    let (bounds, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(iced_test::selector::id(id_str.to_owned()))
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

fn click_text_through_view(app: &mut FolioApp, label: &str) -> Result<Rectangle, String> {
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

fn dismiss_overlays_via_ui(app: &mut FolioApp) {
    if app.inspect_ui_state().overlays.file_menu_open {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
    }
    if app.inspect_ui_state().overlays.settings_open {
        click_id_through_view(app, "settings-close").expect("click Settings close button");
    }
}

fn open_settings_tab_via_ui(app: &mut FolioApp, tab: SettingsTab) {
    if app.inspect_ui_state().overlays.file_menu_open {
        send_key_through_view(
            app,
            key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
        );
    }
    if !app.inspect_ui_state().overlays.settings_open {
        click_id_through_view(app, "titlebar-toggle-settings").expect("click Settings button");
    }
    let nav_id = match tab {
        SettingsTab::Typography => "settings-nav-typography",
        SettingsTab::Writing => "settings-nav-writing",
        SettingsTab::Citations => "settings-nav-citations",
        SettingsTab::FirefoxSync => "settings-nav-firefox-sync",
    };
    click_id_through_view(app, nav_id).expect("click Settings sidebar tab");
}

fn click_focused_editor_canvas(app: &mut FolioApp, step: usize) {
    let pane_id = app.inspect_ui_state().focused_pane.0;
    let canvas_id = format!("workspace-pane-canvas-{pane_id}");
    let msgs = {
        let mut sim = build_sim(app);
        let bounds = sim
            .find(iced_test::selector::id(canvas_id.clone()))
            .unwrap_or_else(|e| panic!("find editor canvas {canvas_id:?} failed: {e:?}"))
            .bounds();
        let max_dx = (bounds.width - 32.0).max(1.0) as usize;
        let max_dy = (bounds.height - 32.0).max(1.0) as usize;
        let x = bounds.x + 16.0 + ((step * 37) % max_dx) as f32;
        let y = bounds.y + 16.0 + ((step * 29) % max_dy) as f32;
        sim.point_at(Point::new(x, y));
        let _ = sim.simulate(iced_test::simulator::click());
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, msgs);
}

fn replace_text_in_input_via_ui(app: &mut FolioApp, id_str: &str, text: &str) {
    let click_msgs = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(id_str.to_owned()))
            .unwrap_or_else(|e| panic!("click input {id_str:?} failed: {e:?}"));
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, click_msgs);

    let edit_msgs = {
        let mut sim = build_sim(app);
        sim.click(iced_test::selector::id(id_str.to_owned()))
            .unwrap_or_else(|e| panic!("re-click input {id_str:?} failed: {e:?}"));
        let _ = sim.simulate([
            Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::COMMAND,
            )),
            key_press_char("a", keyboard::Modifiers::COMMAND),
            Event::Keyboard(keyboard::Event::ModifiersChanged(
                keyboard::Modifiers::empty(),
            )),
            key_press_named(
                keyboard::key::Named::Backspace,
                keyboard::Modifiers::empty(),
            ),
        ]);
        if !text.is_empty() {
            sim.typewrite(text);
        }
        sim.into_messages().collect::<Vec<_>>()
    };
    apply_messages(app, edit_msgs);
}

/// Verifies that Iced's ACTUAL rendered `FolioApp::view()` matches `FolioApp`'s live state:
/// 1. Laid-out pixel `Rectangle` of `"workspace-root"` and every `"workspace-pane-{id}"` matches
///    its normalized `[0, 1]^2` `PaneRect` with positive dimensions and zero sibling overlap.
/// 2. Every open tab renders its exact title and dirty dot (`" ·"`).
/// 3. The status HUD renders the active document's exact live word and paragraph counts.
/// 4. The Outline sidebar presence and rendered headings match `outline_open` and `active_doc_headings`.
/// 5. The Right Inspector and Settings modal presence match `right_panel_open` and `settings_open`.
fn assert_iced_view_reflects_app_state(app: &FolioApp, step: usize) {
    let snap = app.inspect_ui_state();
    let mut sim = build_sim(app);
    let root_bounds = sim
        .find(iced_test::selector::id("workspace-root"))
        .expect("workspace-root container must exist in FolioApp::view()")
        .bounds();
    assert!(
        root_bounds.width > 100.0 && root_bounds.height > 100.0,
        "step {step}: workspace-root collapsed to {root_bounds:?}"
    );

    let mut pixel_rects: Vec<(PaneId, Rectangle)> = Vec::with_capacity(snap.panes.len());
    for pane in &snap.panes {
        let widget_id = format!("workspace-pane-{}", pane.pane_id.0);
        let pb = sim
            .find(iced_test::selector::id(widget_id.clone()))
            .unwrap_or_else(|e| {
                panic!("step {step}: missing {widget_id} in FolioApp::view(): {e:?}")
            })
            .bounds();

        assert!(
            pb.width >= 20.0 && pb.height >= 20.0,
            "step {step}: pane {:?} collapsed to tiny pixel rect {pb:?}",
            pane.pane_id
        );
        assert!(
            pb.x >= root_bounds.x - 1.0
                && pb.y >= root_bounds.y - 1.0
                && pb.x + pb.width <= root_bounds.x + root_bounds.width + 1.0
                && pb.y + pb.height <= root_bounds.y + root_bounds.height + 1.0,
            "step {step}: pane {:?} rect {pb:?} escaped workspace-root {root_bounds:?}",
            pane.pane_id
        );

        let actual_norm = PaneRect {
            x: (pb.x - root_bounds.x) / root_bounds.width,
            y: (pb.y - root_bounds.y) / root_bounds.height,
            width: pb.width / root_bounds.width,
            height: pb.height / root_bounds.height,
        };
        assert!(
            actual_norm.approx_eq(pane.rect, 0.025),
            "step {step}: Iced laid-out geometry for pane {:?} diverged from split tree! laid out {:?} ({pb:?}) vs expected {:?} inside root {root_bounds:?}",
            pane.pane_id,
            actual_norm,
            pane.rect
        );
        pixel_rects.push((pane.pane_id, pb));

        // Verify every visible tab renders its exact title and dirty dot in the view tree.
        for (title, dirty) in &pane.tabs {
            let expected_label = if *dirty {
                format!("{title} ·")
            } else {
                title.clone()
            };
            assert!(
                sim.find(expected_label.as_str()).is_ok(),
                "step {step}: rendered view missing tab label {expected_label:?} for pane {:?}",
                pane.pane_id
            );
        }
    }

    for (i, &(pid_a, a)) in pixel_rects.iter().enumerate() {
        for &(pid_b, b) in pixel_rects.iter().skip(i + 1) {
            let x_overlap = a.x < b.x + b.width - 0.5 && b.x < a.x + a.width - 0.5;
            let y_overlap = a.y < b.y + b.height - 0.5 && b.y < a.y + a.height - 0.5;
            assert!(
                !(x_overlap && y_overlap),
                "step {step}: Iced laid-out panes {pid_a:?} ({a:?}) and {pid_b:?} ({b:?}) overlap!"
            );
        }
    }

    assert_iced_hud_and_sidebars(&mut sim, &snap, step);
}

fn assert_iced_hud_and_sidebars(
    sim: &mut iced_test::Simulator<'_, Message>,
    snap: &folio_ui::app::FolioUiSnapshot,
    step: usize,
) {
    let words = snap.active_doc_word_count;
    let paragraphs = snap.active_doc_paragraph_count;
    let pages = if words == 0 { 0 } else { words.div_ceil(250) };
    let read_mins = if words == 0 { 0 } else { words.div_ceil(230) };
    let word_label = if words == 1 { "word" } else { "words" };
    let para_label = if paragraphs == 1 {
        "paragraph"
    } else {
        "paragraphs"
    };
    let page_label = if pages == 1 { "page" } else { "pages" };
    let expected_stats = format!(
        "{}%  ·  {words} {word_label}  ·  {paragraphs} {para_label}  ·  {pages} {page_label}  ·  {read_mins} min read  ·  {} typed today",
        snap.active_scroll_percent, snap.words_typed_today
    );
    assert!(
        sim.find(expected_stats.as_str()).is_ok(),
        "step {step}: status HUD missing exact live stats {expected_stats:?}"
    );

    if snap.panels.outline_open {
        assert!(
            sim.find(iced_test::selector::id("left-tab-outline"))
                .is_ok(),
            "step {step}: outline_open is true but Outline tab is missing from view"
        );
        for (_, heading_title) in &snap.active_doc_headings {
            if !heading_title.is_empty() {
                assert!(
                    sim.find(heading_title.as_str()).is_ok(),
                    "step {step}: Unified Document Map missing heading {heading_title:?}"
                );
            }
        }
    } else {
        assert!(
            sim.find(iced_test::selector::id("left-tab-outline"))
                .is_err(),
            "step {step}: outline_open is false but Outline tab still appeared in view"
        );
    }

    assert_eq!(
        sim.find(iced_test::selector::id("inspector-tab-citations"))
            .is_ok(),
        snap.panels.right_panel_open,
        "step {step}: Right Sources panel presence diverged from right_panel_open"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("inspector-tab-search"))
            .is_ok(),
        snap.panels.outline_open,
        "step {step}: Left Search tab presence diverged from outline_open"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("settings-nav-typography"))
            .is_ok(),
        snap.overlays.settings_open,
        "step {step}: Settings modal view presence diverged from settings_open"
    );
}

fn run_file_menu_interaction(app: &mut FolioApp, step: usize, test_padding_click: bool) {
    if app.inspect_ui_state().overlays.settings_open {
        click_id_through_view(app, "settings-close").expect("close Settings before File menu");
    }
    if !app.inspect_ui_state().overlays.file_menu_open {
        click_text_through_view(app, "File").expect("click File button");
    }
    assert!(
        app.inspect_ui_state().overlays.file_menu_open,
        "step {step}: clicking File must open File menu"
    );

    let recent_bounds = click_text_through_view(app, "Open Recent").expect("click Open Recent");
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Recent
    );
    {
        let mut sim = build_sim(app);
        assert!(
            sim.find("Clear Recent").is_ok(),
            "step {step}: Open Recent submenu missing 'Clear Recent'"
        );
    }

    if test_padding_click {
        let menu_x = if app.inspect_ui_state().panels.outline_open {
            335.0
        } else {
            44.0
        };
        let msgs: Vec<Message> = {
            let mut sim = build_sim(app);
            sim.point_at(Point::new(menu_x + 3.0, recent_bounds.center_y()));
            let _ = sim.simulate(iced_test::simulator::click());
            sim.into_messages().collect()
        };
        apply_messages(app, msgs);
        assert!(
            app.inspect_ui_state().overlays.file_menu_open,
            "step {step}: clicking File menu inner padding leaked to backdrop and closed the menu!"
        );
    }

    click_text_through_view(app, "Export As").expect("click Export As");
    assert!(
        app.inspect_ui_state().overlays.file_menu_open,
        "step {step}: clicking Export As while Open Recent is open must NOT dismiss menu"
    );
    assert_eq!(
        app.inspect_ui_state().file_menu_sub,
        FileMenuSubmenu::Export
    );
    let mut sim = build_sim(app);
    assert!(
        sim.find("BibTeX").is_ok(),
        "Export As submenu missing BibTeX"
    );
    assert!(
        sim.find("CSL-JSON").is_ok(),
        "Export As submenu missing CSL-JSON"
    );
}

fn run_settings_nav_interaction(app: &mut FolioApp, tab: SettingsTab) {
    open_settings_tab_via_ui(app, tab);
    let snap = app.inspect_ui_state();
    assert!(snap.overlays.settings_open);
    assert_eq!(snap.settings_tab, tab);

    let mut sim = build_sim(app);
    match tab {
        SettingsTab::Typography => {
            assert!(sim.find("Font family").is_ok());
            assert!(
                sim.find(iced_test::selector::id("settings-theme-paper"))
                    .is_ok()
            );
            assert!(
                sim.find(iced_test::selector::id("settings-theme-dark"))
                    .is_ok()
            );
            assert!(sim.find("Ligatures").is_ok());
        }
        SettingsTab::Writing => {
            assert!(sim.find("Focus dimming").is_ok());
            assert!(
                sim.find(iced_test::selector::id("settings-keymap-cua"))
                    .is_ok()
            );
            assert!(
                sim.find(iced_test::selector::id("settings-keymap-emacs"))
                    .is_ok()
            );
        }
        SettingsTab::Citations => {
            assert!(sim.find("Defaults for new documents").is_ok());
            assert!(sim.find("Default style").is_ok());
            assert!(
                sim.find(iced_test::selector::id(
                    "settings-default-placement-footnote"
                ))
                .is_ok()
            );
        }
        SettingsTab::FirefoxSync => {
            assert!(sim.find("Local browser archive").is_ok());
            assert!(sim.find("Sign in with Firefox Sync").is_ok());
        }
    }
}

fn run_settings_control_interaction(
    app: &mut FolioApp,
    step: usize,
    interaction: &ViewInteraction,
) {
    match interaction {
        ViewInteraction::ClickTypographyRadioOrCheck(choice) => {
            open_settings_tab_via_ui(app, SettingsTab::Typography);
            let before = app.inspect_ui_state().persisted_settings;
            match choice % 6 {
                0 => {
                    click_id_through_view(app, "settings-theme-paper").unwrap();
                    assert_eq!(app.theme, PaperTheme::PaperLight);
                }
                1 => {
                    click_id_through_view(app, "settings-theme-dark").unwrap();
                    assert_eq!(app.theme, PaperTheme::DarkInk);
                }
                2 => {
                    click_id_through_view(app, "settings-align-justified").unwrap();
                    assert_eq!(app.typo.alignment, AlignmentMode::Justified);
                }
                3 => {
                    click_id_through_view(app, "settings-align-ragged").unwrap();
                    assert_eq!(app.typo.alignment, AlignmentMode::RaggedRight);
                }
                4 => {
                    click_text_through_view(app, "Ligatures").unwrap();
                    assert_eq!(app.typo.enable_ligatures, !before.opentype.enable_ligatures);
                }
                _ => {
                    click_text_through_view(app, "Hyphenation").unwrap();
                    assert_eq!(
                        app.typo.enable_hyphenation,
                        !before.opentype.enable_hyphenation
                    );
                }
            }
        }
        ViewInteraction::ClickWritingControl(choice) => {
            open_settings_tab_via_ui(app, SettingsTab::Writing);
            let before = app.inspect_ui_state().persisted_settings;
            match choice % 3 {
                0 => {
                    click_id_through_view(app, "settings-keymap-emacs").unwrap();
                    assert_eq!(app.keymap_mode, KeymapMode::Emacs);
                }
                1 => {
                    click_id_through_view(app, "settings-keymap-cua").unwrap();
                    assert_eq!(app.keymap_mode, KeymapMode::Cua);
                }
                _ => {
                    click_text_through_view(app, "Typewriter scroll (keep active line centered)")
                        .unwrap();
                    assert_eq!(app.typewriter_scroll, !before.typewriter_scroll);
                }
            }
        }
        ViewInteraction::ClickCitationsDefaultPlacement(placement) => {
            open_settings_tab_via_ui(app, SettingsTab::Citations);
            let doc_before = app.inspect_ui_state().active_doc_placement;
            let radio_id = match placement {
                BibliographyPlacement::Bibliography => "settings-default-placement-bib",
                BibliographyPlacement::Footnote => "settings-default-placement-footnote",
            };
            click_id_through_view(app, radio_id).unwrap();
            let snap = app.inspect_ui_state();
            assert_eq!(snap.default_placement, *placement);
            assert_eq!(
                snap.active_doc_placement, doc_before,
                "step {step}: Settings default placement mutated already-open document!"
            );
        }
        _ => {}
    }
}

fn run_tab_drag_interaction(
    app: &mut FolioApp,
    step: usize,
    target_pane_slot: usize,
    zone: SimDropZone,
) {
    dismiss_overlays_via_ui(app);
    let snap_before = app.inspect_ui_state();
    // Create a second tab via the real `+` new-tab button when all panes hold 1 tab.
    if snap_before.panes.len() < 4 && snap_before.panes.iter().all(|p| p.tabs.len() < 2) {
        let btn_id = format!("pane-new-tab-{}", snap_before.focused_pane.0);
        click_id_through_view(app, &btn_id).expect("click pane '+' new tab button");
    }
    let snap_ready = app.inspect_ui_state();
    let target_pane = &snap_ready.panes[target_pane_slot % snap_ready.panes.len()];
    let target_pane_id = target_pane.pane_id;
    let target_tab_title = snap_ready
        .panes
        .iter()
        .find(|p| p.tabs.len() >= 2)
        .or_else(|| snap_ready.panes.first())
        .and_then(|p| {
            p.tabs.last().map(
                |(t, dirty)| {
                    if *dirty { format!("{t} ·") } else { t.clone() }
                },
            )
        })
        .expect("at least one tab");

    let press_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let b = sim
            .find(target_tab_title.as_str())
            .expect("tab title must exist in view")
            .bounds();
        sim.point_at(b.center());
        let _ = sim.simulate([Event::Mouse(mouse::Event::ButtonPressed(
            mouse::Button::Left,
        ))]);
        sim.into_messages().collect()
    };
    apply_messages(app, press_msgs);
    if !app.inspect_ui_state().overlays.is_dragging_tab {
        return;
    }

    let zone_slug = match zone {
        SimDropZone::Top => "top",
        SimDropZone::Bottom => "bottom",
        SimDropZone::Left => "left",
        SimDropZone::Right => "right",
        SimDropZone::Center | SimDropZone::TabSlot(_) => "center",
    };
    let drop_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        for slug in ["top", "bottom", "left", "right", "center"] {
            let zid = format!("drop-zone-{}-{slug}", target_pane_id.0);
            assert!(
                sim.find(iced_test::selector::id(zid.clone())).is_ok(),
                "step {step}: mid-drag overlay on pane {target_pane_id:?} missing {zid}"
            );
        }
        let target_zone_id = format!("drop-zone-{}-{zone_slug}", target_pane_id.0);
        let z_bounds = sim
            .find(iced_test::selector::id(target_zone_id))
            .expect("drop zone bounds")
            .bounds();
        sim.point_at(z_bounds.center());
        let _ = sim.simulate([
            Event::Mouse(mouse::Event::CursorMoved {
                position: z_bounds.center(),
            }),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        sim.into_messages().collect()
    };
    apply_messages(app, drop_msgs);
    assert!(!app.inspect_ui_state().overlays.is_dragging_tab);
    app.check_internal_invariants();
}

fn run_citation_reset_via_ui(app: &mut FolioApp) {
    dismiss_overlays_via_ui(app);
    if !app.inspect_ui_state().panels.right_panel_open {
        click_id_through_view(app, "titlebar-toggle-right-panel").expect("open right sidebar");
    }
    click_id_through_view(app, "inspector-tab-citations").expect("click Citations tab");

    let snap = app.inspect_ui_state();
    let alt_row_idx: usize = if snap.default_citation_style == CitationStyle::all()[0] {
        1
    } else {
        0
    };
    // Open the real per-document style dropdown overlay, hover the alternate row, and click it!
    let pick_msgs: Vec<Message> = {
        let mut sim = build_sim(app);
        let bounds = sim
            .click(iced_test::selector::id("doc-citation-style-dropdown"))
            .expect("open document citation style dropdown")
            .bounds();
        let option_pt = Point::new(
            bounds.center_x(),
            bounds.y + bounds.height + bounds.height * (alt_row_idx as f32 + 0.5),
        );
        sim.point_at(option_pt);
        let _ = sim.simulate([
            Event::Mouse(mouse::Event::CursorMoved {
                position: option_pt,
            }),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        ]);
        sim.into_messages().collect()
    };
    apply_messages(app, pick_msgs);
    assert!(
        app.inspect_ui_state().active_doc_has_custom_citations,
        "selecting an alternate style from the real dropdown must mark document citations custom"
    );

    click_text_through_view(app, "Reset to default")
        .expect("Reset to default button must appear after per-doc override");
    let snap = app.inspect_ui_state();
    assert!(!snap.active_doc_has_custom_citations);
    assert_eq!(
        snap.active_doc_citation_style,
        Some(snap.default_citation_style)
    );
    assert_eq!(snap.active_doc_placement, Some(snap.default_placement));
}

fn run_sidebar_and_editor_interaction(
    app: &mut FolioApp,
    step: usize,
    interaction: &ViewInteraction,
) {
    match interaction {
        ViewInteraction::SwitchLeftDocumentTabs(drawer) => {
            dismiss_overlays_via_ui(app);
            if !app.inspect_ui_state().panels.outline_open {
                click_id_through_view(app, "titlebar-toggle-outline").expect("open left sidebar");
            }
            let tab_id = match drawer {
                LeftDrawer::Outline => "left-tab-outline",
                LeftDrawer::Search => "inspector-tab-search",
                LeftDrawer::Spelling => "inspector-tab-spelling",
            };
            click_id_through_view(app, tab_id).expect("click left document tab");
            assert_eq!(app.inspect_ui_state().left_drawer_tab, *drawer);
            if *drawer == LeftDrawer::Search {
                let mut sim = build_sim(app);
                assert!(
                    sim.find(iced_test::selector::id("search-mode-find"))
                        .is_ok()
                );
                assert!(
                    sim.find(iced_test::selector::id("search-mode-replace"))
                        .is_ok()
                );
            }
        }
        ViewInteraction::SwitchRightInspectorTabs(drawer) => {
            dismiss_overlays_via_ui(app);
            if !app.inspect_ui_state().panels.right_panel_open {
                click_id_through_view(app, "titlebar-toggle-right-panel")
                    .expect("open right sidebar");
            }
            let tab_id = match drawer {
                RightDrawer::DocumentCitations => "inspector-tab-citations",
                RightDrawer::AllBookmarks => "inspector-tab-library",
            };
            click_id_through_view(app, tab_id).expect("click right sources tab");
            assert_eq!(app.inspect_ui_state().right_drawer_tab, *drawer);
            if *drawer == RightDrawer::DocumentCitations {
                let mut sim = build_sim(app);
                assert!(sim.find("This document").is_ok());
                assert!(sim.find("History").is_err());
            }
        }
        ViewInteraction::TypeInRightBookmarksSearch(slot) => {
            dismiss_overlays_via_ui(app);
            click_focused_editor_canvas(app, step);
            if !app.inspect_ui_state().panels.right_panel_open {
                click_id_through_view(app, "titlebar-toggle-right-panel")
                    .expect("open right sidebar");
            }
            click_id_through_view(app, "inspector-tab-library").expect("click Library tab");
            let before_blocks = app.inspect_ui_state().active_doc_blocks;
            replace_text_in_input_via_ui(app, "bookmarks-search", BOOKMARKS_QUERIES[*slot]);
            assert_eq!(
                app.inspect_ui_state().active_doc_blocks,
                before_blocks,
                "step {step}: typing in right-sidebar bookmarks-search leaked into DocumentBuffer!"
            );
        }
        ViewInteraction::ClickResetDocumentCitationsIfPresent => run_citation_reset_via_ui(app),
        ViewInteraction::ToggleOutlineSidebar => {
            dismiss_overlays_via_ui(app);
            let before = app.inspect_ui_state().panels.outline_open;
            click_id_through_view(app, "titlebar-toggle-outline").expect("toggle left sidebar");
            assert_eq!(app.inspect_ui_state().panels.outline_open, !before);
        }
        ViewInteraction::EditActiveDocAndVerifyView(choice) => {
            dismiss_overlays_via_ui(app);
            click_focused_editor_canvas(app, step);
            let before_blocks = app.inspect_ui_state().active_doc_blocks;
            let type_msgs: Vec<Message> = {
                let mut sim = build_sim(app);
                match choice % 2 {
                    0 => {
                        sim.typewrite(" extra words");
                    }
                    _ => {
                        let titles = ["Axiom One", "Proof Sketch", "Closing Note", "Lemma"];
                        let heading = format!("## {}", titles[choice % titles.len()]);
                        let _ = sim.simulate([
                            key_press_named(
                                keyboard::key::Named::End,
                                keyboard::Modifiers::empty(),
                            ),
                            key_press_named(
                                keyboard::key::Named::Enter,
                                keyboard::Modifiers::empty(),
                            ),
                        ]);
                        sim.typewrite(&heading);
                    }
                }
                sim.into_messages().collect()
            };
            apply_messages(app, type_msgs);
            assert_ne!(
                app.inspect_ui_state().active_doc_blocks,
                before_blocks,
                "step {step}: real keyboard typing into focused editor canvas failed to edit document"
            );
        }
        ViewInteraction::PressEscapeKey => {
            let had_file_menu = app.inspect_ui_state().overlays.file_menu_open;
            let had_settings = app.inspect_ui_state().overlays.settings_open;
            send_key_through_view(
                app,
                key_press_named(keyboard::key::Named::Escape, keyboard::Modifiers::empty()),
            );
            let snap = app.inspect_ui_state();
            if had_file_menu {
                assert!(!snap.overlays.file_menu_open);
                assert_eq!(snap.file_menu_sub, FileMenuSubmenu::None);
            } else if had_settings {
                assert!(!snap.overlays.settings_open);
            }
        }
        _ => {}
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: env_cases("FOLIO_PBT_L2_CASES", 24),
        max_shrink_iters: 100,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Drives the REAL unmodified `FolioApp::view()` widget tree exclusively through
    /// `iced_test::Simulator` clicks, drags, dropdown picks, keyboard shortcuts, and typing
    /// (zero direct `app.update` or buffer mutation shortcuts), verifying focus isolation,
    /// `opaque(...)` backdrop isolation, submenu switching, multi-level nested drag-and-drop
    /// splits, Settings controls, and real laid-out pixel bounds of every split pane.
    #[test]
    fn simulator_view_tree_pbt_exercises_real_iced_clicks_drags_opaque_and_escape(
        interactions in prop::collection::vec(arb_view_interaction(), 6..18),
    ) {
        static L2_CASES: AtomicUsize = AtomicUsize::new(0);
        static L2_INTERACTIONS: AtomicUsize = AtomicUsize::new(0);
        static L2_START: OnceLock<Instant> = OnceLock::new();
        let start = *L2_START.get_or_init(Instant::now);

        let tmp = TempDir::new().expect("tempdir");
        let (fixtures, _, _) = setup_fixtures(tmp.path());
        let settings_path = tmp.path().join("settings.json");

        // Boot with two files so both tab-bar merging and drag-and-drop splits are reachable.
        let mut app = boot_headless_app(
            settings_path.clone(),
            vec![fixtures[0].clone(), fixtures[1].clone()],
        );
        // Open right panel strictly by clicking the real titlebar toggle button.
        click_id_through_view(&mut app, "titlebar-toggle-right-panel")
            .expect("click right panel toggle");
        assert_iced_view_reflects_app_state(&app, 0);

        for (step, interaction) in interactions.iter().enumerate() {
            match interaction {
                ViewInteraction::OpenFileMenuAndSwitchSubmenus { test_padding_click } => {
                    run_file_menu_interaction(&mut app, step, *test_padding_click);
                }
                ViewInteraction::OpenSettingsAndClickNav(tab) => {
                    run_settings_nav_interaction(&mut app, *tab);
                }
                ViewInteraction::ClickTypographyRadioOrCheck(_)
                | ViewInteraction::ClickWritingControl(_)
                | ViewInteraction::ClickCitationsDefaultPlacement(_) => {
                    run_settings_control_interaction(&mut app, step, interaction);
                }
                ViewInteraction::DragSecondTabOntoDropZone {
                    target_pane_slot,
                    zone,
                } => {
                    run_tab_drag_interaction(&mut app, step, *target_pane_slot, *zone);
                }
                _ => run_sidebar_and_editor_interaction(&mut app, step, interaction),
            }

            // Universal view-tree invariant: real Iced layout and rendered chrome match app state.
            assert_iced_view_reflects_app_state(&app, step + 1);
            let _ = HashSet::<PaneId>::from_iter(app.workspace.pane_ids());
            L2_INTERACTIONS.fetch_add(1, Ordering::Relaxed);
        }

        let done_cases = L2_CASES.fetch_add(1, Ordering::Relaxed) + 1;
        if done_cases == env_cases("FOLIO_PBT_L2_CASES", 24) as usize {
            let ms = start.elapsed().as_millis().max(1);
            let steps = L2_INTERACTIONS.load(Ordering::Relaxed);
            eprintln!(
                "[PBT Layer 2] {done_cases} simulator traces | {steps} pure-UI click/drag/type/key steps in {ms} ms ({:.0} steps/s)",
                (steps as f64) * 1000.0 / (ms as f64)
            );
        }
    }
}
