//! Shared read-only test fixtures, seeded SQLite citation library, large virtual-window
//! manuscript generator (> 1,500 blocks), and headless `FolioApp` boot helper.

use folio_cite::{BookmarkCitation, CitationKind, CitationStore, SourceKind};
use folio_core::BlockType;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioApp, FolioBootConfig};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once, OnceLock};

use crate::model::{DiskFileContent, DiskFileMap, ModelBlock};
use std::time::{Duration, UNIX_EPOCH};

const FIXTURE_MTIME_MS: u64 = 1_700_000_000_000;

pub fn env_cases(var: &str, default: u32) -> u32 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

pub fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

pub fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

pub fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: invoked once before any `iced_test::Simulator` initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

#[derive(Clone, Copy)]
pub struct FixtureSpec {
    pub filename: &'static str,
    pub markdown: &'static str,
    pub initial_blocks: &'static [(BlockType, &'static str)],
}

/// Core multi-document fixtures containing headings, search targets (`Part`/`part`/`PART`,
/// `a.b`, `12-alpha`, `34-BETA`), intentional typos (`philosohy`, `epistmology`, `hylomoprhism`),
/// and an uncommon surname (`Zylberberg`) for exercising `cited_authors` spell suppression.
pub const FIXTURES: &[FixtureSpec] = &[
    FixtureSpec {
        filename: "alpha.md",
        markdown: "# Part One\n\nPart links each part while PART holds a.b and 12-alpha.\n\n## Parts\n\nHeidegger studies philosohy and epistmology beside Zylberberg.",
        initial_blocks: &[
            (BlockType::Heading1, "Part One"),
            (
                BlockType::Text,
                "Part links each part while PART holds a.b and 12-alpha.",
            ),
            (BlockType::Heading2, "Parts"),
            (
                BlockType::Text,
                "Heidegger studies philosohy and epistmology beside Zylberberg.",
            ),
        ],
    },
    FixtureSpec {
        filename: "beta.md",
        markdown: "# Second Study\n\nPart two checks part and 56-gamma without noise.\n\n### Notes\n\nPhenomenology explores lived experience and 34-BETA near a.b.",
        initial_blocks: &[
            (BlockType::Heading1, "Second Study"),
            (
                BlockType::Text,
                "Part two checks part and 56-gamma without noise.",
            ),
            (BlockType::Heading3, "Notes"),
            (
                BlockType::Text,
                "Phenomenology explores lived experience and 34-BETA near a.b.",
            ),
        ],
    },
    FixtureSpec {
        filename: "gamma.md",
        markdown: "# Gamma Draft\n\nMereology examines part and whole with a third paragraph.\n\n## Modalities\n\nSupervenience links ontology across worlds.",
        initial_blocks: &[
            (BlockType::Heading1, "Gamma Draft"),
            (
                BlockType::Text,
                "Mereology examines part and whole with a third paragraph.",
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
        markdown: "# Delta Study\n\nOne clear sentence with hylomoprhism misspelled once near PART.",
        initial_blocks: &[
            (BlockType::Heading1, "Delta Study"),
            (
                BlockType::Text,
                "One clear sentence with hylomoprhism misspelled once near PART.",
            ),
        ],
    },
    FixtureSpec {
        filename: "empty.md",
        markdown: "",
        initial_blocks: &[(BlockType::Text, "")],
    },
];

/// Fixture slot index for the 1,600-block manuscript crossing both
/// `SYNC_SEARCH_BLOCK_THRESHOLD` (512) and `VIRTUAL_WINDOW_BLOCK_THRESHOLD` (1,500).
pub const LARGE_FIXTURE_BLOCKS: usize = 1_600;
pub const SAVE_SLOT_COUNT: usize = 4;
pub const PBT_TODAY_YMD: &str = "2026-12-11";

/// Exact block sequence of Folio's built-in `Welcome.md` draft for cold-boot without CLI files.
pub const WELCOME_BLOCKS: &[(BlockType, &str)] = &[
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

/// Text snippets mixing plain prose, typos, search tokens, and multi-byte UTF-8 glyphs.
pub const TEXT_SNIPPETS: &[&str] = &[
    " clear prose",
    " and teh part",
    " with recieve",
    " regarding Zylberberg",
    " différance 78-delta ",
    "Note: a.b ",
];

/// Straight-quote and dash snippets typed char-by-char to exercise `settings.writing.smart_quotes`.
pub const SMART_QUOTE_SNIPPETS: &[&str] = &[
    " \"quoted\" ",
    " don't ",
    " a--b ",
    " c---d ",
    " 'single' ",
];

/// Cached synthesized tiny MP4 file and pre-probed `LoadedVideo` shared across the test binary.
pub fn shared_test_video_fixture() -> (&'static Path, &'static folio_ui::video_player::LoadedVideo) {
    struct SharedVideo {
        _dir: tempfile::TempDir,
        path: PathBuf,
        loaded: folio_ui::video_player::LoadedVideo,
    }
    static VIDEO: OnceLock<SharedVideo> = OnceLock::new();
    let shared = VIDEO.get_or_init(|| {
        let dir = tempfile::TempDir::new().expect("video fixture tempdir");
        let path = dir.path().join("pbt-clip.mp4");
        let status = std::process::Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1.0:size=160x90:rate=10",
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
            ])
            .arg(&path)
            .status()
            .expect("ffmpeg must be available in PATH for video PBT fixture");
        assert!(status.success(), "ffmpeg synthetic mp4 generation failed");
        let loaded = folio_ui::video_player::probe_and_decode_poster(&path)
            .expect("probe synthetic mp4 poster");
        SharedVideo {
            _dir: dir,
            path,
            loaded,
        }
    });
    (&shared.path, &shared.loaded)
}

pub const EDITABLE_BLOCK_TYPES: &[BlockType] = &[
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

/// Curated Markdown prefix shortcuts typed at offset 0 of a `Text` block (`# `..`1. `).
pub const MD_PREFIX_SHORTCUTS: &[(&str, BlockType)] = &[
    ("# ", BlockType::Heading1),
    ("## ", BlockType::Heading2),
    ("### ", BlockType::Heading3),
    ("- ", BlockType::BulletItem),
    ("> ", BlockType::Quote),
    ("1. ", BlockType::NumberedItem),
];

/// Curated Enter-key block triggers typed into an empty `Text` block before pressing `Enter`.
pub const ENTER_TRIGGER_TEXTS: &[&str] = &["---", "$$", "```rust"];

/// Partial / misspelled word stems typed to trigger inline `ActiveWordGhost` (`Tab` accept).
pub const GHOST_PREFIXES: &[&str] = &[" philos", " epistmol", " phenom", " reciev"];

/// Queries typed immediately after `[@` to exercise fuzzy citation autocomplete.
pub const AUTOCOMPLETE_QUERIES: &[&str] = &["", "zyl", "kant", "heidegger", "aristotle"];

/// Slash-command queries paired with the block type that must rank first for them and that
/// type's persisted stable key. Each query is the exact display name of its type, so no ranking
/// history can outrank it.
pub const SLASH_QUERIES: &[(&str, BlockType, &str)] = &[
    ("quote", BlockType::Quote, "quote"),
    ("bullet list", BlockType::BulletItem, "bullet_item"),
    ("numbered list", BlockType::NumberedItem, "numbered_item"),
    ("heading 2", BlockType::Heading2, "heading2"),
    ("note callout", BlockType::CalloutNote, "callout_note"),
    ("code block", BlockType::Code, "code"),
];

/// Curated citation edit values for `CitationEditor` modal round-trips.
pub const CITATION_EDIT_TITLES: &[&str] = &[
    "Revised Perception Study",
    "Groundwork of Structure",
    "Phenomenological Inquiry",
];

pub const CITATION_EDIT_AUTHORS: &[&str] = &[
    "Ariel Zylberberg",
    "Maren Vandenbroucke",
    "Immanuel Kant; Martin Heidegger",
];

/// Builds the 4 deterministic seeded `BookmarkCitation` records stored in each case's SQLite DB.
pub fn seeded_citations() -> Vec<BookmarkCitation> {
    vec![
        BookmarkCitation {
            id: 1,
            cite_key: "aristotle-ethics".into(),
            title: "Nicomachean Ethics".into(),
            url: "https://stanford.edu/aristotle-ethics".into(),
            folder: "Philosophy".into(),
            firefox_tags: vec!["ethics".into()],
            authors: vec!["Aristotle".into()],
            date: Some("2020".into()),
            publisher: Some("Stanford Encyclopedia".into()),
            doi: None,
            entry_type: CitationKind::Book,
            container_title: None,
            volume: None,
            issue: None,
            pages: None,
            accessed_at: "2026-12-01".into(),
            enriched: true,
            is_bookmark: true,
            visit_count: 10,
            last_visit_secs: 1_700_000_100,
            frecency: 1_200,
            source: SourceKind::Bookmark,
            used_in_docs: Vec::new(),
        },
        BookmarkCitation {
            id: 2,
            cite_key: "kant-critique".into(),
            title: "Critique of Pure Reason".into(),
            url: "https://plato.stanford.edu/kant-critique".into(),
            folder: "Philosophy".into(),
            firefox_tags: vec!["epistemology".into()],
            authors: vec!["Immanuel Kant".into()],
            date: Some("1781".into()),
            publisher: Some("Cambridge University Press".into()),
            doi: None,
            entry_type: CitationKind::Book,
            container_title: None,
            volume: None,
            issue: None,
            pages: None,
            accessed_at: "2026-12-01".into(),
            enriched: true,
            is_bookmark: true,
            visit_count: 8,
            last_visit_secs: 1_700_000_200,
            frecency: 1_100,
            source: SourceKind::Bookmark,
            used_in_docs: Vec::new(),
        },
        BookmarkCitation {
            id: 3,
            cite_key: "heidegger-being".into(),
            title: "Being and Time".into(),
            url: "https://iep.utm.edu/heidegger-being".into(),
            folder: "Ontology".into(),
            firefox_tags: vec!["phenomenology".into()],
            authors: vec!["Martin Heidegger".into()],
            date: Some("1927".into()),
            publisher: Some("Harper".into()),
            doi: None,
            entry_type: CitationKind::Book,
            container_title: None,
            volume: None,
            issue: None,
            pages: None,
            accessed_at: "2026-12-01".into(),
            enriched: true,
            is_bookmark: true,
            visit_count: 6,
            last_visit_secs: 1_700_000_300,
            frecency: 1_000,
            source: SourceKind::Bookmark,
            used_in_docs: Vec::new(),
        },
        BookmarkCitation {
            id: 4,
            cite_key: "zylberberg-perception".into(),
            title: "Confidence and Perception".into(),
            url: "https://philpapers.org/zylberberg-perception".into(),
            folder: "Cognitive".into(),
            firefox_tags: vec!["perception".into()],
            authors: vec!["Ariel Zylberberg".into()],
            date: Some("2022".into()),
            publisher: Some("PhilPapers".into()),
            doi: None,
            entry_type: CitationKind::JournalArticle,
            container_title: Some("Mind & Language".into()),
            volume: Some("37".into()),
            issue: Some("2".into()),
            pages: Some("101-124".into()),
            accessed_at: "2026-12-01".into(),
            enriched: true,
            is_bookmark: true,
            visit_count: 12,
            last_visit_secs: 1_700_000_400,
            frecency: 1_300,
            source: SourceKind::Bookmark,
            used_in_docs: Vec::new(),
        },
    ]
}

/// Seeds an isolated SQLite `CitationStore` at `db_path` and returns the expected library map.
pub fn seed_citation_store(db_path: &Path) -> BTreeMap<String, BookmarkCitation> {
    let mut store = CitationStore::open(db_path).expect("open temp citation store");
    let entries = seeded_citations();
    for entry in &entries {
        store
            .upsert_manual_citation(entry)
            .expect("seed manual citation");
    }
    let loaded = store.list_all_with_usage().expect("list seeded citations");
    loaded
        .into_iter()
        .map(|c| (c.cite_key.clone(), c))
        .collect()
}

/// Generates a deterministic 1,600-block Markdown document (80 chapters × 20 blocks) that
/// crosses both `SYNC_SEARCH_BLOCK_THRESHOLD` (512) and `VIRTUAL_WINDOW_BLOCK_THRESHOLD` (1,500).
pub fn build_large_fixture_content() -> (String, Vec<ModelBlock>) {
    static CACHED: OnceLock<(String, Vec<(BlockType, String)>)> = OnceLock::new();
    let (md, pairs) = CACHED.get_or_init(|| {
        let mut md = String::with_capacity(96 * 1024);
        let mut pairs = Vec::with_capacity(LARGE_FIXTURE_BLOCKS);
        let chapters = LARGE_FIXTURE_BLOCKS / 20;
        for ch in 0..chapters {
            let h1 = format!("Chapter {} Overview", ch + 1);
            if !md.is_empty() {
                md.push_str("\n\n");
            }
            md.push_str("# ");
            md.push_str(&h1);
            pairs.push((BlockType::Heading1, h1));

            for sub in 0..19 {
                md.push_str("\n\n");
                if sub == 9 {
                    let h2 = format!("Section {}.2 Details", ch + 1);
                    md.push_str("## ");
                    md.push_str(&h2);
                    pairs.push((BlockType::Heading2, h2));
                } else if sub % 7 == 0 {
                    let line = format!(
                        "Part {} checks part and {}-alpha beside a.b.",
                        ch + 1,
                        (ch * 10 + sub) % 97
                    );
                    md.push_str(&line);
                    pairs.push((BlockType::Text, line));
                } else {
                    let line = format!(
                        "Paragraph {}.{} keeps clean prose inside the virtualized map.",
                        ch + 1,
                        sub
                    );
                    md.push_str(&line);
                    pairs.push((BlockType::Text, line));
                }
            }
        }
        (md, pairs)
    });
    let blocks = pairs
        .iter()
        .enumerate()
        .map(|(i, (k, t))| ModelBlock::with_uid((i + 1) as u64, *k, t.clone()))
        .collect();
    (md.clone(), blocks)
}

pub struct FixturePaths {
    pub fixtures: Vec<PathBuf>,
    pub large_fixture: Option<PathBuf>,
    pub pdf_fixture: PathBuf,
    pub transclusion_plain: PathBuf,
    pub transclusion_nested: PathBuf,
    pub transclusion_missing: PathBuf,
    pub save_paths: Vec<PathBuf>,
    pub settings_path: PathBuf,
    pub personal_dict_path: PathBuf,
    pub citations_db_path: PathBuf,
}

pub fn setup_fixtures(
    dir: &Path,
    include_large: bool,
) -> (
    FixturePaths,
    DiskFileMap,
    BTreeMap<String, BookmarkCitation>,
) {
    let stamp = UNIX_EPOCH + Duration::from_millis(FIXTURE_MTIME_MS);
    let mut fixture_paths = Vec::new();
    let mut disk = BTreeMap::new();
    for fx in FIXTURES {
        let p = dir.join(fx.filename);
        fs::write(&p, fx.markdown).expect("write fixture");
        let f = fs::OpenOptions::new().write(true).open(&p).expect("open fixture");
        let _ = f.set_modified(stamp);
        disk.insert(
            p.clone(),
            DiskFileContent {
                blocks: ModelBlock::from_pairs(fx.initial_blocks),
                content_rev: 1,
                disk_sha256: folio_core::sha256_hex(fx.markdown.as_bytes()),
            },
        );
        fixture_paths.push(p);
    }
    let large_fixture = if include_large {
        let (md, blocks) = build_large_fixture_content();
        let p = dir.join("large_1600.md");
        let large_sha = folio_core::sha256_hex(md.as_bytes());
        fs::write(&p, md).expect("write large fixture");
        let f = fs::OpenOptions::new().write(true).open(&p).expect("open large fixture");
        let _ = f.set_modified(stamp);
        disk.insert(
            p.clone(),
            DiskFileContent {
                blocks,
                content_rev: 1,
                disk_sha256: large_sha,
            },
        );
        Some(p)
    } else {
        None
    };
    let pdf_fixture = dir.join("spec.pdf");
    fs::write(&pdf_fixture, b"%PDF-1.7\n\x00binary-fixture").expect("write binary pdf fixture");
    let transclusion_plain = dir.join("transclude_plain.md");
    let plain_md = "# Transcluded Note\n\nIncluded body prose.";
    fs::write(&transclusion_plain, plain_md).expect("write transclusion_plain");
    disk.insert(
        transclusion_plain.clone(),
        DiskFileContent {
            blocks: ModelBlock::from_pairs(&[
                (BlockType::Heading1, "Transcluded Note"),
                (BlockType::Text, "Included body prose."),
            ]),
            content_rev: 1,
            disk_sha256: folio_core::sha256_hex(plain_md.as_bytes()),
        },
    );
    let transclusion_nested = dir.join("transclude_nested.md");
    let nested_md = "Outer nested note\n\n![[transclude_plain.md]]";
    fs::write(&transclusion_nested, nested_md).expect("write transclusion_nested");
    disk.insert(
        transclusion_nested.clone(),
        DiskFileContent {
            blocks: ModelBlock::from_pairs(&[
                (BlockType::Text, "Outer nested note"),
                (BlockType::Transclusion, "![[transclude_plain.md]]"),
            ]),
            content_rev: 1,
            disk_sha256: folio_core::sha256_hex(nested_md.as_bytes()),
        },
    );
    let transclusion_missing = dir.join("missing_transclude.md");
    let save_paths = (0..SAVE_SLOT_COUNT)
        .map(|slot| dir.join(format!("saved-{slot}.md")))
        .collect();
    let settings_path = dir.join("settings.json");
    let personal_dict_path = dir.join("dictionary.txt");
    let citations_db_path = dir.join("citations.sqlite");
    let library = seed_citation_store(&citations_db_path);
    (
        FixturePaths {
            fixtures: fixture_paths,
            large_fixture,
            pdf_fixture,
            transclusion_plain,
            transclusion_nested,
            transclusion_missing,
            save_paths,
            settings_path,
            personal_dict_path,
            citations_db_path,
        },
        disk,
        library,
    )
}

pub fn install_opener_recorder(app: &mut FolioApp) -> Arc<Mutex<Vec<String>>> {
    let opened = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&opened);
    app.set_external_opener(Arc::new(move |target: &str| {
        sink.lock().expect("opener lock").push(target.to_owned());
    }));
    opened
}

pub fn boot_headless_app(
    settings_path: PathBuf,
    personal_dict_path: PathBuf,
    citations_db_path: PathBuf,
    cli_paths: Vec<PathBuf>,
) -> FolioApp {
    let personal_dict = PersonalDictionary::load_from_path(&personal_dict_path);
    let (mut app, _task) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict,
        cli_paths,
        settings_path: Some(settings_path),
        citations_db_path: Some(citations_db_path),
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    app.set_external_opener(Arc::new(|_| {}));
    app.set_today_ymd_for_tests(Some(PBT_TODAY_YMD.to_owned()));
    app
}
