//! Layer 1 (stateful naive model checking) and Layer 2 (`iced_test::Simulator` real widget-tree
//! clicks) property-based tests for Search & Replace, Emacs smart-case, editable replacement
//! previews, per-document session ignores, wgpu highlight overlays, and atomic Replace All undo.

use folio_core::BlockType;
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{FolioBootConfig, LeftDrawer, Message, SearchPanelMode};
use folio_ui::{BlockMatchRun, FolioApp, SearchHighlightOverlay};
use iced::{Rectangle, Settings as IcedSettings, Size};
use iced_test::Simulator;
use proptest::prelude::*;
use regex::RegexBuilder;
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::sync::{Arc, Once, OnceLock};
use tempfile::tempdir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn ensure_cpu_simulator_backend() {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: executed once before any `iced_test::Simulator` initializes.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
    });
}

#[derive(Clone, Copy)]
struct SearchPreset {
    pattern: &'static str,
    replacement: &'static str,
    regex_mode: bool,
    /// Independent oracle ground truth: whether `pattern` contains a deliberate uppercase literal
    /// in regex mode (so the model never calls `folio_core::regex_pattern_has_uppercase_literal`).
    has_regex_upper: bool,
    /// Independent oracle ground truth: whether `replacement` contains a deliberate uppercase
    /// literal outside capture references.
    has_repl_upper: bool,
}

/// Five curated query classes covering every behavioral regime without duplicating production
/// escape-parsing logic inside the reference model.
const SEARCH_PRESETS: &[SearchPreset] = &[
    // 0: lowercase smart-case word -> case-insensitive + case-preserving replacement
    SearchPreset {
        pattern: r"\bpart\b",
        replacement: "piece",
        regex_mode: true,
        has_regex_upper: false,
        has_repl_upper: false,
    },
    // 1: uppercase smart-case word -> case-sensitive + unchanged replacement casing
    SearchPreset {
        pattern: r"\bPart\b",
        replacement: "piece",
        regex_mode: true,
        has_regex_upper: true,
        has_repl_upper: false,
    },
    // 2: regex capture groups (numbered)
    SearchPreset {
        pattern: r"(\d+)-([a-z]+)",
        replacement: "$2(#$1)",
        regex_mode: true,
        has_regex_upper: false,
        has_repl_upper: false,
    },
    // 3: literal mode with regex metacharacters and literal `$1`
    SearchPreset {
        pattern: "a.b",
        replacement: "$1-ok",
        regex_mode: false,
        has_regex_upper: false,
        has_repl_upper: false,
    },
    // 4: invalid regex syntax -> error state, zero matches, clean recovery
    SearchPreset {
        pattern: "[unclosed",
        replacement: "broken",
        regex_mode: true,
        has_regex_upper: false,
        has_repl_upper: false,
    },
];

const PREVIEW_OVERRIDES: &[&str] = &["CustomOne", "edited_span", ""];

const DOC_A_MD: &str = "\
# Part One

Part links each part while PART holds a.b and 12-alpha.

Another part mentions 34-BETA near a.b.";

const DOC_B_MD: &str = "\
# Second Study

Part two checks part and 56-gamma without noise.";

fn initial_doc_a_blocks() -> Vec<(BlockType, String)> {
    vec![
        (BlockType::Heading1, "Part One".into()),
        (
            BlockType::Text,
            "Part links each part while PART holds a.b and 12-alpha.".into(),
        ),
        (
            BlockType::Text,
            "Another part mentions 34-BETA near a.b.".into(),
        ),
    ]
}

fn initial_doc_b_blocks() -> Vec<(BlockType, String)> {
    vec![
        (BlockType::Heading1, "Second Study".into()),
        (
            BlockType::Text,
            "Part two checks part and 56-gamma without noise.".into(),
        ),
    ]
}

// =========================================================================
// Independent Naive Reference Model (zero calls to `folio_core::search`)
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
struct NaiveMatch {
    block_idx: usize,
    raw_range: Range<usize>,
    matched_text: String,
    expected_replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct NaiveQueryKey {
    doc_slot: usize,
    pattern: String,
    regex_mode: bool,
    exact_case: bool,
}

#[derive(Debug, Clone)]
struct NaiveDoc {
    blocks: Vec<(BlockType, String)>,
    undo_stack: Vec<Vec<(BlockType, String)>>,
}

#[derive(Debug, Clone)]
struct NaiveSearchModel {
    docs: Vec<NaiveDoc>,
    active_doc: usize,
    left_panel_open: bool,
    left_drawer: LeftDrawer,
    mode: SearchPanelMode,
    preset_idx: Option<usize>,
    pattern: String,
    replacement: String,
    regex_mode: bool,
    exact_case: bool,
    focused_idx: Option<usize>,
    preview_override: String,
    ignores: HashMap<NaiveQueryKey, Vec<(usize, Range<usize>, String)>>,
}

impl NaiveSearchModel {
    fn new() -> Self {
        Self {
            docs: vec![
                NaiveDoc {
                    blocks: initial_doc_a_blocks(),
                    undo_stack: Vec::new(),
                },
                NaiveDoc {
                    blocks: initial_doc_b_blocks(),
                    undo_stack: Vec::new(),
                },
            ],
            active_doc: 0,
            left_panel_open: false,
            left_drawer: LeftDrawer::Outline,
            mode: SearchPanelMode::Find,
            preset_idx: None,
            pattern: String::new(),
            replacement: String::new(),
            regex_mode: true,
            exact_case: false,
            focused_idx: None,
            preview_override: String::new(),
            ignores: HashMap::new(),
        }
    }

    fn query_key(&self) -> NaiveQueryKey {
        NaiveQueryKey {
            doc_slot: self.active_doc,
            pattern: self.pattern.clone(),
            regex_mode: self.regex_mode,
            exact_case: self.exact_case,
        }
    }

    fn is_case_insensitive(&self) -> bool {
        if self.exact_case {
            return false;
        }
        if !self.regex_mode {
            return !self.pattern.chars().any(char::is_uppercase);
        }
        self.preset_idx.map_or_else(
            || !self.pattern.chars().any(char::is_uppercase),
            |i| !SEARCH_PRESETS[i].has_regex_upper,
        )
    }

    fn replacement_has_explicit_upper(&self) -> bool {
        self.preset_idx.map_or_else(
            || self.replacement.chars().any(char::is_uppercase),
            |i| SEARCH_PRESETS[i].has_repl_upper,
        )
    }

    /// Naive scratch-recomputation oracle directly over `Vec<(BlockType, String)>`.
    fn recompute_matches(&self) -> Result<Vec<NaiveMatch>, ()> {
        if self.pattern.is_empty() {
            return Ok(Vec::new());
        }
        let case_insensitive = self.is_case_insensitive();
        let eff = if self.regex_mode {
            self.pattern.clone()
        } else {
            regex::escape(&self.pattern)
        };
        let re = RegexBuilder::new(&eff)
            .case_insensitive(case_insensitive)
            .build()
            .map_err(|_| ())?;
        let key = self.query_key();
        let ignored = self.ignores.get(&key);
        let adapt_allowed = case_insensitive && !self.replacement_has_explicit_upper();

        let mut out = Vec::new();
        for (block_idx, (_kind, text)) in self.docs[self.active_doc].blocks.iter().enumerate() {
            for caps in re.captures_iter(text) {
                let Some(m) = caps.get(0) else {
                    continue;
                };
                let raw_range = m.start()..m.end();
                let matched = m.as_str();
                if ignored.is_some_and(|list| {
                    list.iter()
                        .any(|(b, r, t)| *b == block_idx && *r == raw_range && t == matched)
                }) {
                    continue;
                }
                let mut expanded = String::new();
                if self.regex_mode {
                    caps.expand(&self.replacement, &mut expanded);
                } else {
                    expanded.push_str(&self.replacement);
                }
                let expected_replacement = if adapt_allowed {
                    naive_adapt_case(matched, &expanded)
                } else {
                    expanded
                };
                out.push(NaiveMatch {
                    block_idx,
                    raw_range,
                    matched_text: matched.to_owned(),
                    expected_replacement,
                });
            }
        }
        Ok(out)
    }

    fn sync_focus_and_preview(&mut self, keep_index: Option<usize>) {
        match self.recompute_matches() {
            Ok(matches) if !matches.is_empty() => {
                let idx = keep_index.map_or(0, |i| i.min(matches.len() - 1));
                self.focused_idx = Some(idx);
                self.preview_override = matches[idx].expected_replacement.clone();
            }
            _ => {
                self.focused_idx = None;
                self.preview_override.clear();
            }
        }
    }

    fn shift_ignores_for_edit(&mut self, block_idx: usize, range: Range<usize>, new_len: usize) {
        let delta = new_len as isize - (range.end - range.start) as isize;
        let doc_slot = self.active_doc;
        for (k, list) in &mut self.ignores {
            if k.doc_slot != doc_slot {
                continue;
            }
            list.retain_mut(|(b, r, _)| {
                if *b != block_idx {
                    return true;
                }
                if r.end <= range.start {
                    return true;
                }
                if r.start >= range.end {
                    r.start = (r.start as isize + delta) as usize;
                    r.end = (r.end as isize + delta) as usize;
                    return true;
                }
                false
            });
        }
        self.ignores.retain(|_, v| !v.is_empty());
    }

    fn ignored_count(&self) -> usize {
        if self.pattern.is_empty() {
            return 0;
        }
        self.ignores.get(&self.query_key()).map_or(0, Vec::len)
    }
}

fn naive_adapt_case(matched: &str, expanded: &str) -> String {
    let letters: Vec<char> = matched
        .chars()
        .filter(|c| c.is_uppercase() || c.is_lowercase())
        .collect();
    if letters.len() >= 2 && letters.iter().all(|c| c.is_uppercase()) {
        return expanded.to_uppercase();
    }
    if letters.first().is_some_and(|c| c.is_uppercase()) {
        let mut out = String::with_capacity(expanded.len());
        let mut cap_done = false;
        for ch in expanded.chars() {
            if !cap_done && (ch.is_lowercase() || ch.is_uppercase()) {
                for up in ch.to_uppercase() {
                    out.push(up);
                }
                cap_done = true;
            } else {
                out.push(ch);
            }
        }
        return out;
    }
    expanded.to_owned()
}

// =========================================================================
// Layer 1 Operation AST & Generator
// =========================================================================

#[derive(Debug, Clone)]
enum SearchAction {
    OpenSearch { replace: bool },
    SetMode(SearchPanelMode),
    ApplyPreset(usize),
    ToggleRegex,
    ToggleExactCase,
    StepMatch { forward: bool },
    FocusMatch(usize),
    EditPreview(usize),
    ResetPreview,
    ReplaceFocused,
    ReplaceAll,
    IgnoreFocused,
    ClearIgnored,
    UndoDoc,
    SwitchTab(usize),
    ToggleLeftPanel,
    SelectDrawer(LeftDrawer),
}

fn arb_search_action() -> impl Strategy<Value = SearchAction> {
    prop_oneof![
        2 => any::<bool>().prop_map(|replace| SearchAction::OpenSearch { replace }),
        2 => prop_oneof![Just(SearchPanelMode::Find), Just(SearchPanelMode::Replace)]
            .prop_map(SearchAction::SetMode),
        5 => (0usize..SEARCH_PRESETS.len()).prop_map(SearchAction::ApplyPreset),
        2 => Just(SearchAction::ToggleRegex),
        2 => Just(SearchAction::ToggleExactCase),
        3 => any::<bool>().prop_map(|forward| SearchAction::StepMatch { forward }),
        2 => (0usize..6).prop_map(SearchAction::FocusMatch),
        3 => (0usize..PREVIEW_OVERRIDES.len()).prop_map(SearchAction::EditPreview),
        1 => Just(SearchAction::ResetPreview),
        4 => Just(SearchAction::ReplaceFocused),
        3 => Just(SearchAction::ReplaceAll),
        4 => Just(SearchAction::IgnoreFocused),
        2 => Just(SearchAction::ClearIgnored),
        2 => Just(SearchAction::UndoDoc),
        2 => (0usize..2).prop_map(SearchAction::SwitchTab),
        2 => Just(SearchAction::ToggleLeftPanel),
        2 => prop_oneof![
            Just(LeftDrawer::Outline),
            Just(LeftDrawer::Search),
            Just(LeftDrawer::Spelling),
        ]
        .prop_map(SearchAction::SelectDrawer),
    ]
}

fn boot_two_doc_app() -> (FolioApp, tempfile::TempDir) {
    let dir = tempdir().expect("tempdir");
    let path_a = dir.path().join("doc_a.md");
    let path_b = dir.path().join("doc_b.md");
    fs::write(&path_a, DOC_A_MD).expect("write doc_a");
    fs::write(&path_b, DOC_B_MD).expect("write doc_b");
    let (mut app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: Arc::new(SpellDictionary::empty()),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path_a, path_b],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    let root = app.workspace.focused_pane;
    let _ = app.update(Message::SelectTab(root, 0));
    (app, dir)
}

fn execute_search_action(app: &mut FolioApp, model: &mut NaiveSearchModel, action: &SearchAction) {
    match action {
        SearchAction::OpenSearch { .. }
        | SearchAction::SetMode(_)
        | SearchAction::ApplyPreset(_)
        | SearchAction::ToggleRegex
        | SearchAction::ToggleExactCase
        | SearchAction::StepMatch { .. }
        | SearchAction::FocusMatch(_) => execute_search_query_action(app, model, action),
        SearchAction::EditPreview(_)
        | SearchAction::ResetPreview
        | SearchAction::ReplaceFocused
        | SearchAction::ReplaceAll
        | SearchAction::IgnoreFocused
        | SearchAction::ClearIgnored
        | SearchAction::UndoDoc
        | SearchAction::SwitchTab(_)
        | SearchAction::ToggleLeftPanel
        | SearchAction::SelectDrawer(_) => execute_search_mutation_action(app, model, action),
    }
}

fn execute_search_query_action(
    app: &mut FolioApp,
    model: &mut NaiveSearchModel,
    action: &SearchAction,
) {
    match action {
        SearchAction::OpenSearch { replace } => {
            let _ = app.update(Message::OpenSearchPanel { replace: *replace });
            model.left_panel_open = true;
            model.left_drawer = LeftDrawer::Search;
            model.mode = if *replace {
                SearchPanelMode::Replace
            } else {
                SearchPanelMode::Find
            };
            model.sync_focus_and_preview(model.focused_idx);
        }
        SearchAction::SetMode(mode) => {
            let _ = app.update(Message::SetSearchMode(*mode));
            model.mode = *mode;
            if *mode == SearchPanelMode::Replace
                && let Ok(matches) = model.recompute_matches()
                && let Some(idx) = model.focused_idx
                && let Some(m) = matches.get(idx)
            {
                model.preview_override = m.expected_replacement.clone();
            }
        }
        SearchAction::ApplyPreset(idx) => {
            let preset = SEARCH_PRESETS[*idx];
            if app.search.regex_mode != preset.regex_mode {
                let _ = app.update(Message::ToggleSearchRegex);
            }
            if app.search.exact_case {
                let _ = app.update(Message::ToggleSearchExactCase);
            }
            let _ = app.update(Message::SearchQueryChanged(preset.pattern.to_owned()));
            let _ = app.update(Message::SearchReplacementChanged(
                preset.replacement.to_owned(),
            ));
            model.preset_idx = Some(*idx);
            model.regex_mode = preset.regex_mode;
            model.exact_case = false;
            model.pattern = preset.pattern.to_owned();
            model.replacement = preset.replacement.to_owned();
            model.sync_focus_and_preview(Some(0));
        }
        SearchAction::ToggleRegex => {
            let _ = app.update(Message::ToggleSearchRegex);
            model.regex_mode = !model.regex_mode;
            model.sync_focus_and_preview(Some(0));
        }
        SearchAction::ToggleExactCase => {
            let _ = app.update(Message::ToggleSearchExactCase);
            model.exact_case = !model.exact_case;
            model.sync_focus_and_preview(Some(0));
        }
        SearchAction::StepMatch { forward } => {
            let _ = app.update(Message::StepSearchMatch { forward: *forward });
            if !model.left_panel_open || model.left_drawer != LeftDrawer::Search {
                model.left_panel_open = true;
                model.left_drawer = LeftDrawer::Search;
                if model.pattern.is_empty() {
                    model.mode = SearchPanelMode::Find;
                    model.sync_focus_and_preview(model.focused_idx);
                    return;
                }
                model.sync_focus_and_preview(model.focused_idx);
            }
            let matches = model.recompute_matches().unwrap_or_default();
            if matches.is_empty() {
                model.focused_idx = None;
            } else {
                let next = match model.focused_idx {
                    Some(cur) if cur < matches.len() => {
                        if *forward {
                            (cur + 1) % matches.len()
                        } else if cur == 0 {
                            matches.len() - 1
                        } else {
                            cur - 1
                        }
                    }
                    _ => {
                        if *forward {
                            0
                        } else {
                            matches.len() - 1
                        }
                    }
                };
                model.focused_idx = Some(next);
                model.preview_override = matches[next].expected_replacement.clone();
            }
        }
        SearchAction::FocusMatch(slot) => {
            let _ = app.update(Message::FocusSearchMatchAt(*slot));
            let matches = model.recompute_matches().unwrap_or_default();
            if matches.is_empty() {
                model.focused_idx = None;
                model.preview_override.clear();
            } else {
                let idx = (*slot).min(matches.len() - 1);
                model.focused_idx = Some(idx);
                model.preview_override = matches[idx].expected_replacement.clone();
            }
        }
        _ => {}
    }
}

fn execute_search_mutation_action(
    app: &mut FolioApp,
    model: &mut NaiveSearchModel,
    action: &SearchAction,
) {
    match action {
        SearchAction::EditPreview(slot) => {
            let text = PREVIEW_OVERRIDES[*slot];
            let _ = app.update(Message::SearchPreviewOverrideChanged(text.to_owned()));
            model.preview_override = text.to_owned();
        }
        SearchAction::ResetPreview => {
            let _ = app.update(Message::ResetSearchPreviewOverride);
            if let Ok(matches) = model.recompute_matches()
                && let Some(idx) = model.focused_idx
                && let Some(m) = matches.get(idx)
            {
                model.preview_override = m.expected_replacement.clone();
            }
        }
        SearchAction::ReplaceFocused => {
            let _ = app.update(Message::ReplaceFocusedSearchMatch);
            if model.mode != SearchPanelMode::Replace {
                return;
            }
            let matches = model.recompute_matches().unwrap_or_default();
            if matches.is_empty() {
                return;
            }
            let idx = model
                .focused_idx
                .filter(|&i| i < matches.len())
                .unwrap_or(0);
            let target = matches[idx].clone();
            let repl = model.preview_override.clone();
            let doc = &mut model.docs[model.active_doc];
            doc.undo_stack.push(doc.blocks.clone());
            doc.blocks[target.block_idx]
                .1
                .replace_range(target.raw_range.clone(), &repl);
            model.shift_ignores_for_edit(target.block_idx, target.raw_range, repl.len());
            model.sync_focus_and_preview(Some(idx));
        }
        SearchAction::ReplaceAll => {
            let _ = app.update(Message::ReplaceAllSearchMatches);
            if model.mode != SearchPanelMode::Replace {
                return;
            }
            let mut matches = model.recompute_matches().unwrap_or_default();
            if matches.is_empty() {
                return;
            }
            matches.sort_by(|a, b| {
                b.block_idx
                    .cmp(&a.block_idx)
                    .then_with(|| b.raw_range.start.cmp(&a.raw_range.start))
            });
            let doc = &mut model.docs[model.active_doc];
            doc.undo_stack.push(doc.blocks.clone());
            for m in &matches {
                doc.blocks[m.block_idx]
                    .1
                    .replace_range(m.raw_range.clone(), &m.expected_replacement);
            }
            for m in &matches {
                model.shift_ignores_for_edit(
                    m.block_idx,
                    m.raw_range.clone(),
                    m.expected_replacement.len(),
                );
            }
            model.sync_focus_and_preview(None);
        }
        SearchAction::IgnoreFocused => {
            let _ = app.update(Message::IgnoreFocusedSearchMatch);
            let matches = model.recompute_matches().unwrap_or_default();
            if matches.is_empty() {
                return;
            }
            let idx = model
                .focused_idx
                .filter(|&i| i < matches.len())
                .unwrap_or(0);
            let target = &matches[idx];
            let key = model.query_key();
            let entry = model.ignores.entry(key).or_default();
            if !entry.iter().any(|(b, r, t)| {
                *b == target.block_idx && *r == target.raw_range && *t == target.matched_text
            }) {
                entry.push((
                    target.block_idx,
                    target.raw_range.clone(),
                    target.matched_text.clone(),
                ));
            }
            model.sync_focus_and_preview(Some(idx));
        }
        SearchAction::ClearIgnored => {
            let _ = app.update(Message::ClearIgnoredSearchMatches);
            let key = model.query_key();
            model.ignores.remove(&key);
            model.sync_focus_and_preview(model.focused_idx);
        }
        SearchAction::UndoDoc => {
            let has_doc_ignores = model.ignores.keys().any(|k| k.doc_slot == model.active_doc);
            if has_doc_ignores {
                return;
            }
            let Some(prev) = model.docs[model.active_doc].undo_stack.pop() else {
                return;
            };
            let _ = app.update(Message::ContextUndo);
            model.docs[model.active_doc].blocks = prev;
            if (model.left_panel_open && model.left_drawer == LeftDrawer::Search)
                || !model.pattern.is_empty()
            {
                model.sync_focus_and_preview(model.focused_idx);
            }
        }
        SearchAction::SwitchTab(tab_idx) => {
            let root = app.workspace.focused_pane;
            let _ = app.update(Message::SelectTab(root, *tab_idx));
            model.active_doc = *tab_idx;
            if (model.left_panel_open && model.left_drawer == LeftDrawer::Search)
                || !model.pattern.is_empty()
            {
                model.sync_focus_and_preview(model.focused_idx);
            }
        }
        SearchAction::ToggleLeftPanel => {
            let _ = app.update(Message::ToggleOutline);
            model.left_panel_open = !model.left_panel_open;
            if model.left_panel_open
                && model.left_drawer == LeftDrawer::Search
                && model.focused_idx.is_none()
            {
                model.sync_focus_and_preview(None);
            }
        }
        SearchAction::SelectDrawer(drawer) => {
            let _ = app.update(Message::SelectLeftDrawer(*drawer));
            model.left_panel_open = true;
            model.left_drawer = *drawer;
            if *drawer == LeftDrawer::Search && model.focused_idx.is_none() {
                model.sync_focus_and_preview(None);
            }
        }
        _ => {}
    }
}

fn assert_search_matches_model(
    app: &FolioApp,
    model: &NaiveSearchModel,
    step: usize,
    action: &SearchAction,
) {
    app.check_internal_invariants();
    let snap = app.inspect_ui_state();

    assert_eq!(
        snap.active_doc_blocks, model.docs[model.active_doc].blocks,
        "step {step} ({action:?}): active DocumentBuffer blocks diverged from naive model"
    );
    assert_eq!(
        snap.panels.outline_open, model.left_panel_open,
        "step {step} ({action:?}): left_panel_open diverged"
    );
    assert_eq!(
        snap.left_drawer_tab, model.left_drawer,
        "step {step} ({action:?}): left_drawer_tab diverged"
    );
    assert_eq!(
        app.search.mode, model.mode,
        "step {step} ({action:?}): search mode diverged"
    );
    assert_eq!(
        app.search.ignored_count_for(snap.active_doc_id),
        model.ignored_count(),
        "step {step} ({action:?}): ignored match count diverged"
    );

    let expected_res = model.recompute_matches();
    match expected_res {
        Err(()) => {
            assert!(
                app.search.error.is_some(),
                "step {step} ({action:?}): invalid regex must surface an error message"
            );
            assert!(app.search.matches.is_empty());
            assert_eq!(app.search.focused_idx, None);
        }
        Ok(expected_matches) => {
            assert_eq!(
                app.search.error, None,
                "step {step} ({action:?}): valid query must have no regex error"
            );
            let active_doc_id = snap.active_doc_id.expect("active doc");
            let doc_guard = app.documents[&active_doc_id].doc.lock().expect("doc lock");
            let actual: Vec<NaiveMatch> = (0..app.search.matches.len())
                .map(|idx| {
                    let m = app
                        .search
                        .resolve_match_at(&doc_guard, idx)
                        .expect("resolvable match");
                    NaiveMatch {
                        block_idx: m.block_idx,
                        raw_range: m.raw_range,
                        matched_text: m.matched_text,
                        expected_replacement: m.expanded_replacement,
                    }
                })
                .collect();
            let block_count = doc_guard.block_count();
            drop(doc_guard);
            assert_eq!(
                actual, expected_matches,
                "step {step} ({action:?}): search matches diverged from independent naive oracle"
            );
            assert_eq!(
                app.search.focused_idx, model.focused_idx,
                "step {step} ({action:?}): focused_idx diverged"
            );
            assert_eq!(
                app.search.preview_override, model.preview_override,
                "step {step} ({action:?}): preview_override diverged"
            );
            let (indexed_total, _) =
                BlockMatchRun::range_summary(&app.search.block_runs, 0..block_count);
            assert_eq!(
                indexed_total,
                expected_matches.len(),
                "step {step} ({action:?}): sparse BlockMatchRun index diverged from active matches"
            );
        }
    }

    // Verify wgpu highlight overlay coherence: empty whenever Search panel is hidden or empty,
    // exact compact match spans + focused_idx whenever Search panel is visible with matches.
    let overlay: Arc<SearchHighlightOverlay> = app.services.search_highlights.load_full();
    let search_visible = model.left_panel_open && model.left_drawer == LeftDrawer::Search;
    if !search_visible || app.search.matches.is_empty() {
        assert!(
            overlay.is_empty(),
            "step {step} ({action:?}): stale wgpu search highlight overlay leaked when Search hidden/empty"
        );
    } else {
        assert_eq!(
            Some(overlay.doc_id),
            snap.active_doc_id.map(|d| d.0),
            "step {step} ({action:?}): highlight overlay doc_id must match active doc"
        );
        assert_eq!(overlay.len(), app.search.matches.len());
        assert_eq!(overlay.focused_idx, app.search.focused_idx);
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        max_shrink_iters: 300,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn stateful_model_checks_search_replace_ignores_overlays_and_atomic_undo(
        actions in prop::collection::vec(arb_search_action(), 15..42),
    ) {
        let (mut app, _dir) = boot_two_doc_app();
        let mut model = NaiveSearchModel::new();
        for (step, action) in actions.iter().enumerate() {
            execute_search_action(&mut app, &mut model, action);
            assert_search_matches_model(&app, &model, step, action);
        }
    }
}

// =========================================================================
// Layer 2: Real `iced_test::Simulator` Widget-Tree Clicks & View Invariants
// =========================================================================

#[derive(Debug, Clone)]
enum SearchViewOp {
    ClickSearchTab,
    ClickEditorCanvas,
    TypeInSearchQuery(usize),
    TypeInReplaceInput(usize),
    ClickMode(SearchPanelMode),
    ApplyPreset(usize),
    ClickToggleRegex,
    ClickToggleCase,
    EditPreview(usize),
    ClickResetPreviewIfVisible,
    ClickIgnoreIfVisible,
    ClickClearIgnoredIfVisible,
    ClickReplaceIfVisible,
    ClickReplaceAllIfVisible,
    SwitchToSpellingTab,
}

const TYPED_SNIPPETS: &[&str] = &["a", "cat", "z"];

fn arb_search_view_op() -> impl Strategy<Value = SearchViewOp> {
    prop_oneof![
        1 => Just(SearchViewOp::ClickSearchTab),
        2 => Just(SearchViewOp::ClickEditorCanvas),
        2 => (0usize..TYPED_SNIPPETS.len()).prop_map(SearchViewOp::TypeInSearchQuery),
        2 => (0usize..TYPED_SNIPPETS.len()).prop_map(SearchViewOp::TypeInReplaceInput),
        2 => prop_oneof![Just(SearchPanelMode::Find), Just(SearchPanelMode::Replace)]
            .prop_map(SearchViewOp::ClickMode),
        3 => (0usize..SEARCH_PRESETS.len()).prop_map(SearchViewOp::ApplyPreset),
        1 => Just(SearchViewOp::ClickToggleRegex),
        1 => Just(SearchViewOp::ClickToggleCase),
        2 => (0usize..PREVIEW_OVERRIDES.len()).prop_map(SearchViewOp::EditPreview),
        1 => Just(SearchViewOp::ClickResetPreviewIfVisible),
        2 => Just(SearchViewOp::ClickIgnoreIfVisible),
        1 => Just(SearchViewOp::ClickClearIgnoredIfVisible),
        2 => Just(SearchViewOp::ClickReplaceIfVisible),
        1 => Just(SearchViewOp::ClickReplaceAllIfVisible),
        1 => Just(SearchViewOp::SwitchToSpellingTab),
    ]
}

fn click_input_and_type(app: &mut FolioApp, id_str: &'static str, text: &str) {
    let msgs = {
        let mut sim = build_sim(app);
        let _ = sim.click(iced_test::selector::id(id_str));
        sim.typewrite(text);
        sim.into_messages().collect::<Vec<_>>()
    };
    for m in msgs {
        let _ = app.update(m);
    }
}

fn build_sim<'a>(app: &'a FolioApp) -> Simulator<'a, Message> {
    ensure_cpu_simulator_backend();
    Simulator::with_size(
        IcedSettings::default(),
        Size::new(1280.0, 800.0),
        app.view(),
    )
}

fn click_id(app: &mut FolioApp, id_str: &'static str) -> Result<Rectangle, String> {
    let (bounds, msgs) = {
        let mut sim = build_sim(app);
        let target = sim
            .find(iced_test::selector::id(id_str))
            .map_err(|e| format!("id {id_str:?} missing: {e:?}"))?;
        let bounds = target.bounds();
        sim.point_at(bounds.center());
        let _ = sim.simulate(iced_test::simulator::click());
        (bounds, sim.into_messages().collect::<Vec<_>>())
    };
    assert!(
        !msgs.is_empty(),
        "clicking {id_str:?} emitted zero Messages"
    );
    for m in msgs {
        let _ = app.update(m);
    }
    Ok(bounds)
}

fn assert_search_view_matches_state(app: &FolioApp, step: usize, op: &SearchViewOp) {
    let snap = app.inspect_ui_state();
    let mut sim = build_sim(app);
    let search_open = snap.panels.outline_open && snap.left_drawer_tab == LeftDrawer::Search;
    if !search_open {
        assert!(
            sim.find(iced_test::selector::id("search-query-input"))
                .is_err(),
            "step {step} ({op:?}): search input must not appear when Search tab is inactive"
        );
        return;
    }

    assert!(
        sim.find(iced_test::selector::id("search-query-input"))
            .is_ok()
    );
    let is_replace = app.search.mode == SearchPanelMode::Replace;
    assert_eq!(
        sim.find(iced_test::selector::id("search-replace-input"))
            .is_ok(),
        is_replace,
        "step {step} ({op:?}): replace input presence diverged from mode"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("search-replace-all"))
            .is_ok(),
        is_replace,
        "step {step} ({op:?}): Replace All button presence diverged from mode"
    );

    let expect_card = is_replace && !app.search.matches.is_empty();
    assert_eq!(
        sim.find(iced_test::selector::id("search-preview-input"))
            .is_ok(),
        expect_card,
        "step {step} ({op:?}): editable preview card presence diverged from state"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("search-ignore-focused"))
            .is_ok(),
        expect_card,
        "step {step} ({op:?}): Ignore button presence diverged from state"
    );
    assert_eq!(
        sim.find(iced_test::selector::id("search-card-replace"))
            .is_ok(),
        expect_card,
        "step {step} ({op:?}): Replace button presence diverged from state"
    );

    let expect_clear = app.search.ignored_count_for(snap.active_doc_id) > 0;
    assert_eq!(
        sim.find(iced_test::selector::id("search-clear-ignored"))
            .is_ok(),
        expect_clear,
        "step {step} ({op:?}): ignored reset pill presence diverged from ignored_count"
    );

    let expect_reset = expect_card
        && app
            .search
            .focused_match()
            .is_some_and(|m| app.search.preview_override != m.expanded_replacement);
    assert_eq!(
        sim.find(iced_test::selector::id("search-preview-reset"))
            .is_ok(),
        expect_reset,
        "step {step} ({op:?}): preview Reset button presence diverged from override diff"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 20,
        max_shrink_iters: 100,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn simulator_view_tree_pbt_verifies_search_and_replace_real_clicks(
        ops in prop::collection::vec(arb_search_view_op(), 8..20),
    ) {
        let (mut app, _dir) = boot_two_doc_app();
        let _ = app.update(Message::OpenSearchPanel { replace: false });

        for (step, op) in ops.iter().enumerate() {
            let search_open = app.inspect_ui_state().panels.outline_open
                && app.inspect_ui_state().left_drawer_tab == LeftDrawer::Search;
            match op {
                SearchViewOp::ClickSearchTab => {
                    click_id(&mut app, "inspector-tab-search").expect("click Search tab");
                }
                SearchViewOp::ClickEditorCanvas => {
                    let msgs = {
                        let mut sim = build_sim(&app);
                        let _ = sim.click(iced::Point::new(720.0, 140.0));
                        sim.into_messages().collect::<Vec<_>>()
                    };
                    for m in msgs {
                        let _ = app.update(m);
                    }
                }
                SearchViewOp::TypeInSearchQuery(slot) if search_open => {
                    let before_blocks = app.inspect_ui_state().active_doc_blocks;
                    click_input_and_type(&mut app, "search-query-input", TYPED_SNIPPETS[*slot]);
                    assert_eq!(
                        app.inspect_ui_state().active_doc_blocks,
                        before_blocks,
                        "step {step} ({op:?}): typing in search-query-input leaked into DocumentBuffer"
                    );
                }
                SearchViewOp::TypeInReplaceInput(slot)
                    if search_open && app.search.mode == SearchPanelMode::Replace =>
                {
                    let before_blocks = app.inspect_ui_state().active_doc_blocks;
                    click_input_and_type(&mut app, "search-replace-input", TYPED_SNIPPETS[*slot]);
                    assert_eq!(
                        app.inspect_ui_state().active_doc_blocks,
                        before_blocks,
                        "step {step} ({op:?}): typing in search-replace-input leaked into DocumentBuffer"
                    );
                }
                SearchViewOp::ClickMode(mode) if search_open => {
                    let id = match mode {
                        SearchPanelMode::Find => "search-mode-find",
                        SearchPanelMode::Replace => "search-mode-replace",
                    };
                    click_id(&mut app, id).expect("click search mode");
                }
                SearchViewOp::ApplyPreset(idx) => {
                    let preset = SEARCH_PRESETS[*idx];
                    let _ = app.update(Message::SearchQueryChanged(preset.pattern.to_owned()));
                    let _ = app.update(Message::SearchReplacementChanged(
                        preset.replacement.to_owned(),
                    ));
                }
                SearchViewOp::ClickToggleRegex if search_open => {
                    click_id(&mut app, "search-toggle-regex").expect("click regex toggle");
                }
                SearchViewOp::ClickToggleCase if search_open => {
                    click_id(&mut app, "search-toggle-case").expect("click case toggle");
                }
                SearchViewOp::EditPreview(slot) if search_open => {
                    let _ = app.update(Message::SearchPreviewOverrideChanged(
                        PREVIEW_OVERRIDES[*slot].to_owned(),
                    ));
                }
                SearchViewOp::ClickResetPreviewIfVisible if search_open => {
                    if app.search.mode == SearchPanelMode::Replace
                        && app
                            .search
                            .focused_match()
                            .is_some_and(|m| app.search.preview_override != m.expanded_replacement)
                    {
                        click_id(&mut app, "search-preview-reset").expect("click Reset preview");
                    }
                }
                SearchViewOp::ClickIgnoreIfVisible
                    if search_open
                        && app.search.mode == SearchPanelMode::Replace
                        && !app.search.matches.is_empty() =>
                {
                    click_id(&mut app, "search-ignore-focused").expect("click Ignore");
                }
                SearchViewOp::ClickClearIgnoredIfVisible
                    if search_open
                        && app
                            .search
                            .ignored_count_for(app.inspect_ui_state().active_doc_id)
                            > 0 =>
                {
                    click_id(&mut app, "search-clear-ignored").expect("click Clear ignored");
                }
                SearchViewOp::ClickReplaceIfVisible
                    if search_open
                        && app.search.mode == SearchPanelMode::Replace
                        && !app.search.matches.is_empty() =>
                {
                    click_id(&mut app, "search-card-replace").expect("click Replace");
                }
                SearchViewOp::ClickReplaceAllIfVisible
                    if search_open && app.search.mode == SearchPanelMode::Replace =>
                {
                    click_id(&mut app, "search-replace-all").expect("click Replace All");
                }
                SearchViewOp::SwitchToSpellingTab => {
                    click_id(&mut app, "inspector-tab-spelling").expect("click Spelling tab");
                }
                _ => {}
            }
            assert_search_view_matches_state(&app, step, op);
        }
    }
}
