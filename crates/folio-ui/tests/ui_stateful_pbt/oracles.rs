//! Derived differential recomputation oracles attached to the unified Layer 1 step loop:
//! 1. Pane layout + DocumentBuffer + managed bibliography reconciliation oracle
//! 2. Independent naive Search & Replace + BlockMatchRun + SearchHighlightOverlay oracle
//! 3. Independent Spellcheck + personal_dict + session_ignore + cited_authors oracle
//! 4. Independent CitationCache + library + BibliographyEntry + cited_authors oracle
//! 5. Independent Virtualized Document Map camera + collapsed-section oracle
//! 6. Multi-pane `UiBlockCache` cached vs fresh uncached render oracle
//! 7. Independent Command Palette durability, availability, and frecency ranking oracle

use crate::actions::{TypoMutation, UiAction};
use crate::executor_palette::expected_unavailable;
use crate::fixtures::shared_spell_dict;
use crate::model::{AutosaveModelKey, ModelBlock, PreCrashDocDurability, ReferenceUiModel};
use crate::search_model::NaiveMatch;
use crate::sub_driver::IcedSubscriptionDriver;
use folio_cite::BookmarkCitation;
use folio_core::{
    BlockData, BlockType, CRASH_LOSS_BOUND_MS, DOCUMENT_SIDECAR_SCHEMA_VERSION, DocumentBuffer,
    DocumentKey, DocumentSidecar, ScriptElementKind, TabSaveState,
    autosave_filename_for_path, autosave_meta_path, compute_entity_index_uncached,
    extract_document_citations, untitled_autosave_filename,
};
use folio_spell::{DocSpellIssue, SpellIssueKind, compute_script_lints_uncached};
use folio_typo::{
    ScreenplayPdfOptions, TypographyConfig, compute_screenplay_page_breaks, format_eighths_of_page,
    screenplay_page_body_height_px,
};
use folio_ui::app::{
    FileMenuSubmenu, FolioApp, FolioUiSnapshot, LeftDrawer, SearchScopeChoice,
};
use folio_ui::command_palette::PALETTE_COMMANDS;
use folio_ui::settings::{AppSettings, MAX_RECENT_FILES};
use folio_ui::{
    BlockMatchRun, DocumentMapBlockKind, DocumentMapItemVisual, DocumentMapViewport,
    PALETTE_MAX_RESULTS, PaletteUsageEntry, SearchHighlightOverlay, VIRTUAL_WINDOW_BLOCK_THRESHOLD,
    WordPillLru, build_document_map, command_unavailable_reason, compute_viewport_camera_frame,
    rank_palette_commands,
};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// Bidirectional per-document mapping between logical model block UIDs and live `Block::id`s.
#[derive(Debug, Default)]
pub struct DocBlockIdBijection {
    pub reload_epoch: u64,
    pub uid_to_id: HashMap<u64, u64>,
    pub id_to_uid: HashMap<u64, u64>,
}

pub struct StepCheckCtx<'a, 'rt> {
    pub settings_path: &'a Path,
    pub step_idx: usize,
    pub action: &'a UiAction,
    pub settled: bool,
    pub verify_render_cache: bool,
    pub block_id_oracle: &'a mut HashMap<folio_ui::workspace::DocId, DocBlockIdBijection>,
    pub sub_driver: &'a RefCell<IcedSubscriptionDriver<'rt>>,
}

const MANAGED_BIB_HEADINGS: &[&str] = &["Works Cited", "Bibliography", "Notes", "References"];

/// Stable reserved UID for each managed bibliography heading title so `ModelSearchState` keeps
/// ignores anchored to an unchanged managed heading and prunes them when the heading title
/// changes or the bibliography disappears.
fn managed_bib_heading_uid(heading_title: &str) -> u64 {
    match heading_title.trim() {
        "Works Cited" => u64::MAX - 1,
        "Bibliography" => u64::MAX - 2,
        "Notes" => u64::MAX - 3,
        "References" => u64::MAX - 4,
        _ => u64::MAX - 5,
    }
}

/// Strips any trailing managed bibliography section (`## Works Cited` + `BibliographyEntry`s)
/// from `blocks` so mid-flight checks can assert user blocks match `ReferenceUiModel` immediately.
pub fn strip_managed_bibliography_tail(blocks: &[(BlockType, String)]) -> &[(BlockType, String)] {
    let mut end = blocks.len();
    while end > 0 && blocks[end - 1].0 == BlockType::BibliographyEntry {
        end -= 1;
    }
    if end < blocks.len()
        && end > 0
        && blocks[end - 1].0 == BlockType::Heading2
        && MANAGED_BIB_HEADINGS
            .iter()
            .any(|h| *h == blocks[end - 1].1.trim())
    {
        end -= 1;
    }
    &blocks[..end]
}

/// Independently builds a temporary `DocumentBuffer` from `user_blocks` and computes the
/// expected reconciled full block sequence (user blocks + derived bibliography heading & entries)
/// plus expected cited author surname tokens.
pub fn expected_reconciled_blocks_and_authors(
    model: &ReferenceUiModel,
) -> (Vec<ModelBlock>, HashSet<String>) {
    let doc = model.active_doc();
    let mut full = doc.blocks.clone();
    let mut temp_buf = DocumentBuffer::from_markdown("");
    let mut raw_blocks = Vec::with_capacity(doc.blocks.len());
    for b in &doc.blocks {
        raw_blocks.push(model_block_to_block_data(b));
    }
    if !raw_blocks.is_empty() {
        temp_buf = DocumentBuffer::from_blocks(raw_blocks);
    }
    let occs = extract_document_citations(&temp_buf);
    if occs.is_empty() {
        return (full, HashSet::new());
    }
    let by_key: HashMap<String, BookmarkCitation> = occs
        .iter()
        .flat_map(|o| o.items.iter())
        .filter_map(|it| {
            model
                .citation_library
                .get(&it.key)
                .map(|c| (it.key.clone(), c.clone()))
        })
        .collect();
    let formatted =
        folio_cite::format_document_citations(&occs, &by_key, doc.citation_style, doc.placement);
    let specs = formatted.bibliography_specs();
    if !specs.is_empty() {
        let heading = formatted.heading_title.trim();
        full.push(ModelBlock::with_uid(
            managed_bib_heading_uid(heading),
            BlockType::Heading2,
            heading,
        ));
        for spec in specs {
            full.push(ModelBlock::with_uid(
                0,
                BlockType::BibliographyEntry,
                spec.formatted_markdown,
            ));
        }
    }
    let mut authors = HashSet::new();
    for cite in by_key.values() {
        for author in &cite.authors {
            for raw_tok in author.split(|c: char| !c.is_alphabetic() && c != '-') {
                let trimmed = raw_tok.trim_matches('-');
                if trimmed.chars().count() >= 2 {
                    authors.insert(trimmed.to_lowercase());
                }
            }
        }
    }
    (full, authors)
}

fn model_block_to_block_data(b: &ModelBlock) -> folio_core::BlockData {
    use folio_core::BlockData;
    match b.kind {
        BlockType::Text => BlockData::text(&b.text),
        BlockType::Heading1 => BlockData::heading(1, &b.text),
        BlockType::Heading2 => BlockData::heading(2, &b.text),
        BlockType::Heading3 => BlockData::heading(3, &b.text),
        BlockType::Heading4 => BlockData::heading(4, &b.text),
        BlockType::Heading5 => BlockData::heading(5, &b.text),
        BlockType::Heading6 => BlockData::heading(6, &b.text),
        BlockType::BulletItem => BlockData::bullet_item(&b.text),
        BlockType::NumberedItem => BlockData::numbered_item(&b.text),
        BlockType::Quote => BlockData::quote(&b.text),
        BlockType::CalloutNote => BlockData::callout(folio_core::CalloutKind::Note, &b.text),
        BlockType::CalloutTip => BlockData::callout(folio_core::CalloutKind::Tip, &b.text),
        BlockType::CalloutImportant => {
            BlockData::callout(folio_core::CalloutKind::Important, &b.text)
        }
        BlockType::CalloutWarning => BlockData::callout(folio_core::CalloutKind::Warning, &b.text),
        BlockType::CalloutCaution => BlockData::callout(folio_core::CalloutKind::Caution, &b.text),
        BlockType::Code => BlockData::code("", &b.text),
        BlockType::Latex => BlockData::latex(&b.text),
        BlockType::Divider => BlockData::Divider,
        BlockType::DocumentMetadata => {
            BlockData::document_metadata(b.metadata.clone().unwrap_or_default())
        }
        BlockType::Image => BlockData::Image {
            alt: String::new(),
            path: String::new(),
            raw_edit: Some(folio_core::BlockText::from(b.text.as_str())),
        },
        BlockType::Video => BlockData::Video {
            caption: String::new(),
            path: String::new(),
            raw_edit: Some(folio_core::BlockText::from(b.text.as_str())),
        },
        BlockType::Transclusion => {
            let target = folio_core::parse_transclusion_markdown(&b.text).unwrap_or_default();
            BlockData::Transclusion { target }
        }
        BlockType::Table => BlockData::Table {
            headers: Vec::new(),
            rows: Vec::new(),
            raw_edit: Some(folio_core::BlockText::from(b.text.as_str())),
        },
        BlockType::BibliographyEntry => BlockData::bibliography_entry("", &b.text),
        BlockType::SceneHeading
        | BlockType::Action
        | BlockType::Character
        | BlockType::Parenthetical
        | BlockType::Dialogue
        | BlockType::Transition
        | BlockType::Shot => BlockData::Script {
            kind: b.kind.script_kind().expect("script kind"),
            text: folio_core::BlockText::from(b.text.as_str()),
            dual: b.dual && b.kind == BlockType::Character,
        },
    }
}

pub fn assert_app_matches_model(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    ctx: &mut StepCheckCtx<'_, '_>,
) {
    app.check_internal_invariants();
    if ctx.settled {
        ctx.sub_driver.borrow_mut().settle_workers(app);
    }
    app.check_all_tab_session_invariants();
    let snap = app.inspect_ui_state();
    let (expected_full_blocks, expected_authors) = expected_reconciled_blocks_and_authors(model);
    let (expected_materialized_blocks, expected_transclusions) =
        model.expected_active_doc_materialized(&expected_full_blocks);

    assert_panes_and_doc_match(&snap, model, &expected_materialized_blocks, ctx);
    assert_autosave_state_and_timer_oracle(app, &snap, model, ctx);
    assert_app_update_and_session_timer_oracle(app, model, ctx);
    assert_document_sidecar_oracle(app, model, ctx);
    assert_chrome_and_overlays_match(app, &snap, model, &expected_full_blocks, ctx);
    assert_screenplay_invariants_and_zero_prose_chrome(app, &snap, model, ctx);
    assert_command_palette_oracle_matches(app, model, ctx);
    assert_typewriter_suspension_invariant(app, ctx);
    assert_platform_ime_and_back_invariants(app, &snap, ctx);
    assert_window_size_invariants(app, ctx);
    assert_safe_insets_invariants(app, ctx);
    assert_touch_scale_invariants(app, ctx);

    if ctx.settled {
        assert_transclusion_oracle_matches(&snap, &expected_transclusions, model, ctx);
        assert_external_disk_conflicts_match(app, model, ctx);
        assert_search_oracle_matches(app, &snap, model, &expected_materialized_blocks, ctx);
        assert_spell_oracle_matches(app, &snap, model, &expected_authors, ctx);
        assert_citation_cache_oracle_matches(app, &snap, model, &expected_authors, ctx);
        assert_script_index_and_timing_oracles(app, &snap, model, ctx);
        assert_doc_map_oracle_matches(app, &snap, model, &expected_materialized_blocks, ctx);
    }

    if ctx.verify_render_cache {
        assert_render_cache_matches(app, &snap, ctx);
    }
}

/// Typewriter suspension is ephemeral UI state, so it lives outside `ReferenceUiModel`. Its
/// only safety rule: no tab stays suspended while the typewriter preference is off.
fn assert_typewriter_suspension_invariant(app: &FolioApp, ctx: &StepCheckCtx<'_, '_>) {
    if !app.settings.typewriter_scroll {
        assert!(
            app.tab_models.values().all(|t| !t.typewriter_suspended),
            "step {} ({:?}): a tab is typewriter_suspended while settings.typewriter_scroll is false",
            ctx.step_idx,
            ctx.action
        );
    }
}

/// Platform surrounding-text IME and Back-target safety invariants derived from live app state.
fn assert_window_size_invariants(app: &FolioApp, ctx: &StepCheckCtx<'_, '_>) {
    let sz = app.window_size();
    assert!(
        sz.width.is_finite() && sz.height.is_finite() && sz.width >= 280.0 && sz.height >= 220.0,
        "step {} ({:?}): app.window_size() {sz:?} violated finite floor bounds",
        ctx.step_idx,
        ctx.action
    );
}

fn assert_safe_insets_invariants(app: &FolioApp, ctx: &StepCheckCtx<'_, '_>) {
    let insets = app.safe_insets();
    for (name, val) in [
        ("top", insets.top),
        ("right", insets.right),
        ("bottom", insets.bottom),
        ("left", insets.left),
        ("ime_bottom", insets.ime_bottom),
    ] {
        assert!(
            val.is_finite() && val >= 0.0,
            "step {} ({:?}): app.safe_insets().{name} ({val}) must be finite and >= 0.0",
            ctx.step_idx,
            ctx.action
        );
    }
}

/// Independent oracle checking Android 48 dp touch-density projection and bar height.
fn assert_touch_scale_invariants(app: &FolioApp, ctx: &StepCheckCtx<'_, '_>) {
    let scale = app.display_scale_factor();
    assert!(
        scale.is_finite() && (0.5..=4.0).contains(&scale),
        "step {} ({:?}): display_scale_factor {scale} out of [0.5, 4.0]",
        ctx.step_idx,
        ctx.action
    );
    let safe = app.safe_insets();
    let sz = app.window_size();
    let eff_w = (sz.width - safe.horizontal_total()).max(280.0);
    let eff_h = (sz.height - safe.vertical_total()).max(220.0);
    let is_phone = eff_w < 480.0 || eff_h < 520.0;
    let is_touch_chrome = is_phone || app.is_touch_input_active();
    let expected_density = if is_touch_chrome {
        folio_ui::ChromeTouchDensity::Touch {
            min_target_dp: 48.0,
            dense_slot_w_dp: if eff_w < 360.0 { 44.0 } else { 48.0 },
        }
    } else {
        folio_ui::ChromeTouchDensity::Desktop
    };
    let resp = app.responsive_metrics();
    assert_eq!(
        resp.touch_density, expected_density,
        "step {} ({:?}): responsive_metrics().touch_density != expected (eff={eff_w}x{eff_h}, touch={})",
        ctx.step_idx,
        ctx.action,
        app.is_touch_input_active()
    );
    let expected_bar_h = if is_touch_chrome {
        56.0
    } else if eff_w < 680.0 {
        44.0
    } else {
        40.0
    };
    assert!(
        (resp.titlebar_height() - expected_bar_h).abs() < 0.01,
        "step {} ({:?}): titlebar_height()={} != expected {expected_bar_h}",
        ctx.step_idx,
        ctx.action,
        resp.titlebar_height()
    );
}

fn assert_platform_ime_and_back_invariants(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let modal_open = snap.overlays.settings_open
        || snap.overlays.file_menu_open
        || app.is_confirm_convert_to_metadata_open();
    if modal_open {
        assert!(
            app.platform_surrounding_text().is_none(),
            "step {} ({:?}): platform_surrounding_text must be None while a modal/menu blocks editor keyboard",
            ctx.step_idx,
            ctx.action
        );
    }
    if modal_open || snap.panels.outline_open || snap.panels.right_panel_open {
        assert!(
            app.has_platform_back_target(),
            "step {} ({:?}): has_platform_back_target must be true while an overlay or sidebar drawer is open",
            ctx.step_idx,
            ctx.action
        );
    }
}

fn assert_external_disk_conflicts_match(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let mut actual: Vec<std::path::PathBuf> = app
        .external_disk_conflicts()
        .into_iter()
        .map(|p| folio_core::canonical_transclusion_key(&p))
        .collect();
    actual.sort();
    let expected = model.expected_disk_conflict_keys();
    assert_eq!(
        actual, expected,
        "step {step_idx} ({action:?}): active external disk conflict set diverged from model"
    );
}

fn assert_transclusion_oracle_matches(
    snap: &FolioUiSnapshot,
    expected: &[(usize, folio_ui::app::TransclusionExpansionSnapshot)],
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        snap.active_doc_transclusions.len(),
        expected.len(),
        "step {step_idx} ({action:?}): active doc transclusion count diverged from model"
    );
    let full_scan_guaranteed = model.active_doc().blocks.len() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD;
    for ((actual_idx, actual_opt), (exp_idx, exp_res)) in snap
        .active_doc_transclusions
        .iter()
        .zip(expected.iter())
    {
        assert_eq!(
            actual_idx, exp_idx,
            "step {step_idx} ({action:?}): transclusion block index diverged from model"
        );
        if full_scan_guaranteed {
            assert!(
                actual_opt.is_some(),
                "step {step_idx} ({action:?}): settled transclusion at block {actual_idx} was not delivered by TreeWriteback"
            );
        }
        let Some(actual_res) = actual_opt else {
            continue;
        };
        match (actual_res, exp_res) {
            (Ok(actual_blocks), Ok(exp_blocks)) => {
                assert_eq!(
                    actual_blocks.as_slice(),
                    exp_blocks.as_slice(),
                    "step {step_idx} ({action:?}): expanded transclusion blocks at block {actual_idx} diverged from model"
                );
            }
            (Err(actual_status), Err(exp_status)) => {
                assert_eq!(
                    actual_status, exp_status,
                    "step {step_idx} ({action:?}): transclusion rejection/missing status at block {actual_idx} diverged from model"
                );
            }
            (actual, exp) => {
                panic!(
                    "step {step_idx} ({action:?}): transclusion outcome mismatch at block {actual_idx}: actual {actual:?} != model {exp:?}"
                );
            }
        }
    }
}

fn assert_pane_layouts_match(
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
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
        let actual_save_states: Vec<TabSaveState> =
            actual.tab_save_states.iter().map(|(_, s)| *s).collect();
        assert_eq!(
            actual_save_states, expected.tab_save_states,
            "step {step_idx} ({action:?}): pane {idx} tab_save_states diverged"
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
}

fn verify_block_id_bijection(
    snap: &FolioUiSnapshot,
    active_model_blocks: &[ModelBlock],
    active_reload_epoch: u64,
    ctx: &mut StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let mut seen_live_ids = HashSet::with_capacity(snap.active_doc_block_ids.len());
    for (idx, &actual_id) in snap.active_doc_block_ids.iter().enumerate() {
        assert_ne!(
            actual_id, 0,
            "step {step_idx} ({action:?}): block {idx} has invalid zero BlockId"
        );
        assert!(
            seen_live_ids.insert(actual_id),
            "step {step_idx} ({action:?}): duplicate live BlockId {actual_id} at block {idx}"
        );
    }
    let Some(doc_id) = snap.active_doc_id else {
        return;
    };
    let bij = ctx.block_id_oracle.entry(doc_id).or_default();
    if bij.reload_epoch != active_reload_epoch {
        bij.reload_epoch = active_reload_epoch;
        bij.uid_to_id.clear();
        bij.id_to_uid.clear();
    }
    for (blk, &actual_id) in active_model_blocks
        .iter()
        .zip(snap.active_doc_block_ids.iter())
    {
        if blk.uid == 0 || blk.uid >= u64::MAX - 1_000_000 {
            continue;
        }
        if let Some(&expected_id) = bij.uid_to_id.get(&blk.uid) {
            assert_eq!(
                actual_id, expected_id,
                "step {step_idx} ({action:?}): durable BlockId changed for model uid {} (expected {expected_id}, got {actual_id})",
                blk.uid
            );
        } else {
            if let Some(&existing_uid) = bij.id_to_uid.get(&actual_id) {
                assert_eq!(
                    existing_uid, blk.uid,
                    "step {step_idx} ({action:?}): BlockId {actual_id} aliased or recycled across distinct model uids ({existing_uid} vs {})",
                    blk.uid
                );
            }
            bij.uid_to_id.insert(blk.uid, actual_id);
            bij.id_to_uid.insert(actual_id, blk.uid);
        }
    }
}

fn assert_panes_and_doc_match(
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    expected_full_blocks: &[ModelBlock],
    ctx: &mut StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_pane_layouts_match(snap, model, ctx);

    let active_model = model.active_doc();
    if ctx.settled {
        let full_view: Vec<(BlockType, String)> = expected_full_blocks
            .iter()
            .map(|b| (b.kind, b.text.clone()))
            .collect();
        assert_eq!(
            snap.active_doc_blocks, full_view,
            "step {step_idx} ({action:?}): settled DocumentBuffer blocks diverged from unified model + bibliography oracle"
        );
        let full_ann: Vec<folio_core::BlockAnnotations> = expected_full_blocks
            .iter()
            .map(|b| b.annotations.clone())
            .collect();
        assert_eq!(
            snap.active_doc_block_annotations, full_ann,
            "step {step_idx} ({action:?}): settled block annotations (flags/comments) diverged from model"
        );
        verify_block_id_bijection(snap, expected_full_blocks, active_model.reload_epoch, ctx);
        let expected_words: usize = expected_full_blocks
            .iter()
            .map(ModelBlock::word_count)
            .sum();
        let expected_paras: usize = expected_full_blocks
            .iter()
            .filter(|b| b.is_non_empty())
            .count();
        assert_eq!(
            snap.active_doc_word_count, expected_words,
            "step {step_idx} ({action:?}): live word_count diverged from model"
        );
        assert_eq!(
            snap.active_doc_paragraph_count, expected_paras,
            "step {step_idx} ({action:?}): live paragraph_count diverged from model"
        );
    } else if !active_model
        .blocks
        .iter()
        .any(|b| b.kind == BlockType::Transclusion)
    {
        let user_actual = strip_managed_bibliography_tail(&snap.active_doc_blocks);
        let user_expected = active_model.blocks_view();
        assert_eq!(
            user_actual,
            user_expected.as_slice(),
            "step {step_idx} ({action:?}): mid-flight user blocks diverged (dropped keystroke or writeback corruption)"
        );
        let user_ann_actual = &snap.active_doc_block_annotations[..user_actual.len()];
        let user_ann_expected = active_model.blocks_annotations();
        assert_eq!(
            user_ann_actual,
            user_ann_expected.as_slice(),
            "step {step_idx} ({action:?}): mid-flight user block annotations diverged"
        );
        verify_block_id_bijection(snap, &active_model.blocks, active_model.reload_epoch, ctx);
    }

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

fn assert_autosave_state_and_timer_oracle(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        app.monotonic_clock_ms(),
        model.clock_ms,
        "step {step_idx} ({action:?}): FolioApp monotonic Tokio virtual clock diverged from model"
    );
    assert_eq!(
        snap.active_doc_save_state,
        model.active_doc().save_state,
        "step {step_idx} ({action:?}): active_doc_save_state diverged"
    );
    assert_eq!(
        app.earliest_autosave_deadline_ms(),
        model.earliest_autosave_deadline_ms(),
        "step {step_idx} ({action:?}): earliest one-shot autosave deadline diverged from model"
    );
    let expected_armed = model.settings.writing.autosave_enabled && model.has_pending_autosave();
    assert_eq!(
        app.has_autosave_timer_armed(),
        expected_armed,
        "step {step_idx} ({action:?}): autosave timer armed state diverged (must be 0% idle CPU when clean/autosaved/disabled)"
    );
    let expected_fx_timer = model.is_firefox_sync_timer_active();
    let expected_session_timer = model.session_timer.is_ticking();
    let expected_motion_frame = app.motion_clock().has_active();
    let expected_focus_veil_timer = app.motion_clock().focus_veil_armed_epoch().is_some();
    let expected_focus_veil_wake = app.motion_clock().focus_veil_needs_pointer_wake();
    let expected_video_tick = app.has_active_video_work_for_tests();
    let expected_update_auto = model.app_update.should_auto_check(&model.settings);
    let expected_tab_drag = snap.overlays.is_dragging_tab;
    assert_eq!(
        app.session_timer_is_ticking(),
        expected_session_timer,
        "step {step_idx} ({action:?}): session_timer_is_ticking diverged from model"
    );
    assert_eq!(
        app.should_auto_check_updates(),
        expected_update_auto,
        "step {step_idx} ({action:?}): should_auto_check_updates diverged from model"
    );
    if model.motion_instant_mode {
        assert!(
            !expected_motion_frame && !expected_focus_veil_timer && !expected_focus_veil_wake,
            "step {step_idx} ({action:?}): instant motion mode must emit 0 animation/veil subscriptions"
        );
    }
    let expected_live_subs = 4
        + usize::from(expected_armed)
        + usize::from(expected_fx_timer)
        + usize::from(expected_session_timer)
        + usize::from(expected_motion_frame)
        + usize::from(expected_focus_veil_timer)
        + usize::from(expected_focus_veil_wake)
        + usize::from(expected_video_tick)
        + usize::from(expected_update_auto)
        + usize::from(expected_tab_drag);
    assert_eq!(
        ctx.sub_driver.borrow().active_subscription_count(),
        expected_live_subs,
        "step {step_idx} ({action:?}): live Iced subscription count diverged (base=4, autosave={expected_armed}, fx={expected_fx_timer}, timer={expected_session_timer}, motion={expected_motion_frame}, veil_timer={expected_focus_veil_timer}, veil_wake={expected_focus_veil_wake}, video={expected_video_tick}, update={expected_update_auto}, tab_drag={expected_tab_drag})"
    );

    let autosave_dir = app.autosave_dir();
    let mut expected_files = BTreeSet::new();
    for key in model.autosave_files.keys() {
        let md_name = match key {
            AutosaveModelKey::Path(p) => autosave_filename_for_path(p),
            AutosaveModelKey::Untitled(slot) => untitled_autosave_filename(slot),
        };
        if matches!(key, AutosaveModelKey::Path(_)) {
            let meta_name = autosave_meta_path(&autosave_dir.join(&md_name))
                .file_name()
                .expect("meta file name")
                .to_string_lossy()
                .into_owned();
            expected_files.insert(meta_name);
        }
        expected_files.insert(md_name);
    }
    let actual_files: BTreeSet<String> = if autosave_dir.is_dir() {
        std::fs::read_dir(autosave_dir)
            .expect("read autosave dir")
            .map(|e| e.expect("dir entry").file_name().to_string_lossy().into_owned())
            .collect()
    } else {
        BTreeSet::new()
    };
    assert_eq!(
        actual_files, expected_files,
        "step {step_idx} ({action:?}): autosave cache directory contents diverged from model (missing, stale, or .tmp orphan file)"
    );

    if matches!(
        action,
        UiAction::AdvanceClockMs(_)
            | UiAction::MutateSetting(TypoMutation::Autosave(_))
            | UiAction::Relaunch { .. }
            | UiAction::ExternalDiskModify { .. }
    ) {
        assert_autosave_file_contents_match_model(autosave_dir, model, step_idx, action);
    }
}

fn assert_app_update_and_session_timer_oracle(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        app.is_appimage_updater_configured(),
        model.app_update.configured,
        "step {step_idx} ({action:?}): AppUpdate configured state diverged"
    );
    assert_eq!(
        app.app_update_phase_name(),
        model.app_update.phase_name(),
        "step {step_idx} ({action:?}): AppUpdate phase diverged"
    );
    assert_eq!(
        app.should_show_status_update_indicator(),
        model.app_update.should_show_indicator(&model.settings),
        "step {step_idx} ({action:?}): AppUpdate status indicator visibility diverged"
    );
    assert_eq!(
        app.is_update_ready_to_restart(),
        model.app_update.is_ready_to_restart(),
        "step {step_idx} ({action:?}): AppUpdate ready_to_restart diverged"
    );
    assert_eq!(
        app.app_update_check_seq(),
        model.app_update.check_seq,
        "step {step_idx} ({action:?}): AppUpdate check_seq diverged"
    );
    assert_eq!(
        app.app_update_install_seq(),
        model.app_update.install_seq,
        "step {step_idx} ({action:?}): AppUpdate install_seq diverged"
    );
    assert_eq!(
        app.settings.integrations.updates.skipped_update_version,
        model.settings.integrations.updates.skipped_update_version,
        "step {step_idx} ({action:?}): skipped_update_version diverged"
    );

    let timer_snap = app.session_timer_snapshot();
    assert_eq!(
        timer_snap.elapsed_secs, model.session_timer.elapsed_secs,
        "step {step_idx} ({action:?}): SessionTimer elapsed_secs diverged"
    );
    assert_eq!(
        timer_snap.remaining_secs,
        model.session_timer.remaining_secs(),
        "step {step_idx} ({action:?}): SessionTimer remaining_secs diverged"
    );
    assert_eq!(
        timer_snap.target, model.session_timer.target,
        "step {step_idx} ({action:?}): SessionTimer target diverged"
    );
    assert_eq!(
        timer_snap.is_ticking,
        model.session_timer.is_ticking(),
        "step {step_idx} ({action:?}): SessionTimer is_ticking diverged"
    );
    assert_eq!(
        timer_snap.net_words_added, model.session_timer.net_words_added,
        "step {step_idx} ({action:?}): SessionTimer net_words_added diverged"
    );
}

fn assert_document_sidecar_oracle(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        app.active_doc_published_posts(),
        model.active_doc().published_posts,
        "step {step_idx} ({action:?}): active_doc_published_posts diverged from model"
    );
    assert_eq!(
        app.active_doc_substack_drafts(),
        model.active_doc().substack_drafts,
        "step {step_idx} ({action:?}): active_doc_substack_drafts diverged from model"
    );

    let sidecar_dir = app.sidecar_dir();
    let mut expected_files: BTreeMap<String, &crate::model::ModelSidecar> = BTreeMap::new();
    for (model_key, sidecar) in &model.sidecar_files {
        if sidecar.is_empty() {
            continue;
        }
        let doc_key = match model_key {
            AutosaveModelKey::Path(p) => DocumentKey::for_path(p),
            AutosaveModelKey::Untitled(slot) => DocumentKey::untitled(slot.as_str()),
        };
        expected_files.insert(doc_key.sidecar_filename(), sidecar);
    }
    let actual_names: BTreeSet<String> = if sidecar_dir.is_dir() {
        std::fs::read_dir(sidecar_dir)
            .expect("read sidecar dir")
            .map(|e| e.expect("dir entry").file_name().to_string_lossy().into_owned())
            .collect()
    } else {
        BTreeSet::new()
    };
    let expected_names: BTreeSet<String> = expected_files.keys().cloned().collect();
    assert_eq!(
        actual_names, expected_names,
        "step {step_idx} ({action:?}): sidecar directory contents diverged from model (missing, stale, or .tmp orphan file)"
    );
    for (filename, expected_sidecar) in expected_files {
        let file_path = sidecar_dir.join(&filename);
        let bytes = std::fs::read(&file_path).unwrap_or_else(|e| {
            panic!(
                "step {step_idx} ({action:?}): failed to read sidecar {}: {e}",
                file_path.display()
            )
        });
        let parsed: DocumentSidecar = serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "step {step_idx} ({action:?}): corrupt sidecar JSON {}: {e}",
                file_path.display()
            )
        });
        assert_eq!(
            parsed.version, DOCUMENT_SIDECAR_SCHEMA_VERSION,
            "step {step_idx} ({action:?}): sidecar schema version mismatch in {filename}"
        );
        assert_eq!(
            &parsed.published_posts, &expected_sidecar.published_posts,
            "step {step_idx} ({action:?}): sidecar JSON published_posts diverged in {filename}"
        );
        assert_eq!(
            &parsed.substack_drafts, &expected_sidecar.substack_drafts,
            "step {step_idx} ({action:?}): sidecar JSON substack_drafts diverged in {filename}"
        );
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BlockFidelityRow {
    kind: BlockType,
    text: String,
    dual: bool,
    annotations: folio_core::BlockAnnotations,
    metadata: Option<folio_core::DocumentMetadata>,
}

fn extract_user_block_fidelity(parsed: &DocumentBuffer) -> Vec<BlockFidelityRow> {
    let raw_pairs: Vec<(BlockType, String)> = (0..parsed.block_count())
        .map(|i| {
            let b = parsed.block(i);
            (b.data.block_type(), b.data.editable_text().into_owned())
        })
        .collect();
    let user_len = strip_managed_bibliography_tail(&raw_pairs).len();
    (0..user_len)
        .map(|i| {
            let b = parsed.block(i);
            let dual = matches!(b.data, BlockData::Script { dual: true, .. });
            let metadata = match &b.data {
                BlockData::DocumentMetadata(m) => Some((**m).clone()),
                _ => None,
            };
            BlockFidelityRow {
                kind: b.data.block_type(),
                text: b.data.editable_text().into_owned(),
                dual,
                annotations: parsed.block_annotations_at(i).clone(),
                metadata,
            }
        })
        .collect()
}

fn model_block_fidelity(blocks: &[ModelBlock]) -> Vec<BlockFidelityRow> {
    blocks
        .iter()
        .map(|b| BlockFidelityRow {
            kind: b.kind,
            text: b.text.clone(),
            dual: b.dual && b.kind == BlockType::Character,
            annotations: b.annotations.clone(),
            metadata: b.metadata.clone(),
        })
        .collect()
}

fn assert_autosave_file_contents_match_model(
    autosave_dir: &Path,
    model: &ReferenceUiModel,
    step_idx: usize,
    action: &UiAction,
) {
    for (key, entry) in &model.autosave_files {
        let path = match key {
            AutosaveModelKey::Path(p) => autosave_dir.join(autosave_filename_for_path(p)),
            AutosaveModelKey::Untitled(slot) => autosave_dir.join(untitled_autosave_filename(slot)),
        };
        let bytes = std::fs::read(&path).unwrap_or_else(|e| {
            panic!(
                "step {step_idx} ({action:?}): failed to read autosave {}: {e}",
                path.display()
            )
        });
        let parsed = DocumentBuffer::from_markdown(&String::from_utf8_lossy(&bytes));
        let actual_user = extract_user_block_fidelity(&parsed);
        let expected_user = model_block_fidelity(&entry.blocks);
        assert_eq!(
            actual_user, expected_user,
            "step {step_idx} ({action:?}): flushed autosave file content/annotations/metadata diverged for {key:?}"
        );
    }
}

/// Formal crash-durability oracle: proves that at any sudden crash time `crash_ms`,
/// for every open document (path-backed or untitled) where autosave stayed enabled,
/// zero committed edits from `t <= crash_ms - CRASH_LOSS_BOUND_MS` (1,000 ms) are lost.
pub fn verify_crash_durability_oracle(
    app: &FolioApp,
    model: &ReferenceUiModel,
    pre_crash: &[PreCrashDocDurability],
    crash_ms: u64,
    autosave_enabled: bool,
) {
    if !autosave_enabled {
        return;
    }
    let Some(cutoff_ms) = crash_ms.checked_sub(CRASH_LOSS_BOUND_MS) else {
        return;
    };
    let autosave_dir = app.autosave_dir();

    for doc in pre_crash {
        if !doc.autosave_always_on_since_dirty {
            continue;
        }
        let Some(latest_due_idx) = doc
            .committed_history
            .iter()
            .rposition(|(ts, _)| *ts <= cutoff_ms)
        else {
            continue;
        };
        assert!(
            doc.oldest_unautosaved_ms.is_none_or(|t| t > cutoff_ms),
            "crash at {crash_ms}ms found un-autosaved edit older than 1s (oldest={:?}) for {:?}",
            doc.oldest_unautosaved_ms,
            doc.key
        );

        // If a path-backed file was externally modified after the autosave branched, reopening
        // intentionally discards the stale autosave; check only surviving autosaves.
        if !model.autosave_files.contains_key(&doc.key) {
            continue;
        }

        let cache_path = match &doc.key {
            AutosaveModelKey::Path(p) => autosave_dir.join(autosave_filename_for_path(p)),
            AutosaveModelKey::Untitled(slot) => autosave_dir.join(untitled_autosave_filename(slot)),
        };
        let bytes = std::fs::read(&cache_path).unwrap_or_else(|e| {
            panic!(
                "crash durability failure at {crash_ms}ms: missing autosave {} for {:?}: {e}",
                cache_path.display(),
                doc.key
            )
        });
        let recovered = DocumentBuffer::from_markdown(&String::from_utf8_lossy(&bytes));
        let recovered_user = extract_user_block_fidelity(&recovered);

        // Must match an atomic committed snapshot (including annotations, dual-dialogue, and
        // DocumentMetadata) at or after `latest_due_idx` (`t >= latest_due_ms`).
        let valid_match = doc.committed_history[latest_due_idx..]
            .iter()
            .any(|(_, hist)| recovered_user == model_block_fidelity(hist));
        assert!(
            valid_match,
            "crash durability failure at {crash_ms}ms for {:?}: recovered autosave blocks/annotations/metadata {:?} do not match any committed snapshot from t >= {}ms",
            doc.key,
            recovered_user,
            doc.committed_history[latest_due_idx].0
        );

        // For untitled drafts, verify Folio ALSO auto-restored the live tab on boot!
        if let Some(ref slot) = doc.untitled_slot {
            let live_untitled = app
                .documents
                .values()
                .any(|open| open.untitled_slot.as_deref() == Some(slot.as_str()));
            assert!(
                live_untitled,
                "crash recovery at {crash_ms}ms must auto-restore untitled tab for slot {slot}"
            );
        }
    }
}

fn assert_chrome_and_overlays_match(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    expected_full_blocks: &[ModelBlock],
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        snap.panels.outline_open, model.settings.panels.outline_open,
        "step {step_idx} ({action:?}): outline_open"
    );
    assert_eq!(
        snap.left_drawer_tab, model.settings.left_drawer_tab,
        "step {step_idx} ({action:?}): left_drawer_tab"
    );
    assert_eq!(
        snap.panels.right_panel_open, model.settings.panels.right_panel_open,
        "step {step_idx} ({action:?}): right_panel_open"
    );
    assert_eq!(
        snap.right_drawer_tab, model.settings.right_drawer_tab,
        "step {step_idx} ({action:?}): right_drawer_tab"
    );

    // Stateless overlay mutual-exclusion, focus, and trigger-validity invariants
    // (replaces brittle ephemeral `ModelOverlays` and `ModelTabState` mirroring).
    let open_modals = usize::from(snap.overlays.settings_open)
        + usize::from(snap.overlays.file_menu_open)
        + usize::from(app.is_citation_editor_open())
        + usize::from(app.is_edit_entity_modal_open())
        + usize::from(app.is_session_timer_popover_open())
        + usize::from(app.is_kill_ring_picker_open())
        + usize::from(app.is_command_palette_open())
        + usize::from(app.is_confirm_convert_to_metadata_open())
        + usize::from(app.is_delete_blocks_confirm_open())
        + usize::from(app.is_unsaved_changes_dialog_open())
        + usize::from(app.is_publish_dialog_open())
        + usize::from(app.is_update_popover_open())
        + usize::from(app.is_substack_wizard_open())
        + usize::from(app.is_block_export_menu_open());
    assert!(
        open_modals <= 1,
        "step {step_idx} ({action:?}): multiple chrome modals/popovers open simultaneously (settings={}, file_menu={}, citation_editor={}, edit_entity={}, session_timer={}, kill_ring={}, command_palette={}, confirm_convert_metadata={}, confirm_delete_blocks={}, unsaved={}, publish={}, update_popover={}, substack_wizard={}, block_export={})",
        snap.overlays.settings_open,
        snap.overlays.file_menu_open,
        app.is_citation_editor_open(),
        app.is_edit_entity_modal_open(),
        app.is_session_timer_popover_open(),
        app.is_kill_ring_picker_open(),
        app.is_command_palette_open(),
        app.is_confirm_convert_to_metadata_open(),
        app.is_delete_blocks_confirm_open(),
        app.is_unsaved_changes_dialog_open(),
        app.is_publish_dialog_open(),
        app.is_update_popover_open(),
        app.is_substack_wizard_open(),
        app.is_block_export_menu_open(),
    );
    assert_integrations_state_matches_model(app, model, ctx);
    if !snap.overlays.file_menu_open {
        assert_eq!(
            snap.file_menu_sub,
            FileMenuSubmenu::None,
            "step {step_idx} ({action:?}): file submenu leaked while File menu is closed"
        );
    }
    if open_modals > 0 || !app.is_editor_focused() {
        assert!(
            app.active_autocomplete_snapshot().is_none(),
            "step {step_idx} ({action:?}): citation autocomplete must stay closed when a modal or chrome input is active"
        );
    }
    if open_modals > 0 || app.is_context_menu_open() {
        assert!(
            app.hovered_link().is_none(),
            "step {step_idx} ({action:?}): hovered link preview must stay cleared when a modal or context menu is open"
        );
    }
    if app.active_autocomplete_snapshot().is_some() {
        assert!(
            app.active_cursor_has_valid_autocomplete_trigger(),
            "step {step_idx} ({action:?}): autocomplete is open without a valid trigger at cursor"
        );
    }
    if let Some((block_text, range)) = app.active_slash_trigger_text() {
        assert!(
            range.start == 0
                && block_text
                    .get(range.clone())
                    .is_some_and(|t| t.starts_with('/')),
            "step {step_idx} ({action:?}): slash popup is open but {range:?} of {block_text:?} is not a leading /query"
        );
    }
    assert_eq!(
        app.active_tab_pending_prefix(),
        None,
        "step {step_idx} ({action:?}): stale pending Emacs key prefix left after completed action"
    );
    assert_no_leaked_ephemeral_modals(app, step_idx, action);
    assert_eq!(
        snap.recent_files, model.settings.recent_files,
        "step {step_idx} ({action:?}): recent_files"
    );
    assert!(snap.recent_files.len() <= MAX_RECENT_FILES);
    assert!(!snap.overlays.is_dragging_tab);
    assert_theme_matches(app, model, ctx);

    assert_outline_headings_match(snap, expected_full_blocks, ctx);

    if ctx.settings_path.exists() {
        let on_disk = AppSettings::load_from_path(ctx.settings_path);
        assert_eq!(
            on_disk,
            model.settings.clone().sanitized(),
            "step {step_idx} ({action:?}): settings.json on disk diverged from model"
        );
    }

    assert_heading_and_metadata_match(app, model, ctx);
}

fn assert_no_leaked_ephemeral_modals(app: &FolioApp, step_idx: usize, action: &UiAction) {
    assert!(
        !app.is_citation_editor_open(),
        "step {step_idx} ({action:?}): CitationEditor modal leaked open across actions"
    );
    assert!(
        !app.is_edit_entity_modal_open(),
        "step {step_idx} ({action:?}): EditEntity modal leaked open across actions"
    );
    assert!(
        !app.is_confirm_convert_to_metadata_open(),
        "step {step_idx} ({action:?}): ConfirmConvertToMetadata popup leaked open across actions"
    );
    assert!(
        !app.is_delete_blocks_confirm_open(),
        "step {step_idx} ({action:?}): ConfirmDeleteBlocks modal leaked open across actions"
    );
}

fn expected_active_theme(
    pref: folio_ui::ThemePreference,
    appearance: folio_ui::SystemAppearance,
) -> folio_ui::PaperTheme {
    use folio_ui::{PaperTheme, SystemAppearance, ThemePreference};
    match (pref, appearance) {
        (ThemePreference::SystemDark, SystemAppearance::Light) => PaperTheme::PaperLight,
        (ThemePreference::SystemDark, SystemAppearance::Dark) => PaperTheme::DarkInk,
        (ThemePreference::SystemOled, SystemAppearance::Light) => PaperTheme::PaperLight,
        (ThemePreference::SystemOled, SystemAppearance::Dark) => PaperTheme::OledBlack,
        (ThemePreference::PaperLight, _) => PaperTheme::PaperLight,
        (ThemePreference::WarmSepia, _) => PaperTheme::WarmSepia,
        (ThemePreference::DarkInk, _) => PaperTheme::DarkInk,
        (ThemePreference::OledBlack, _) => PaperTheme::OledBlack,
    }
}

fn assert_theme_matches(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        app.settings.theme, model.settings.theme,
        "step {step_idx} ({action:?}): persisted settings.theme diverged from model"
    );
    assert_eq!(
        app.system_appearance(),
        model.system_appearance,
        "step {step_idx} ({action:?}): system_appearance diverged from model"
    );
    assert_eq!(
        app.active_theme(),
        expected_active_theme(model.settings.theme, model.system_appearance),
        "step {step_idx} ({action:?}): active_theme() diverged from independent resolution table"
    );
    assert_eq!(
        app.active_theme(),
        model.settings.theme.resolve(app.system_appearance()),
        "step {step_idx} ({action:?}): active_theme() diverged from ThemePreference::resolve"
    );
}

fn assert_outline_headings_match(
    snap: &FolioUiSnapshot,
    expected_full_blocks: &[ModelBlock],
    ctx: &StepCheckCtx<'_, '_>,
) {
    if !ctx.settled || !snap.panels.outline_open {
        return;
    }
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    if expected_full_blocks.len() <= VIRTUAL_WINDOW_BLOCK_THRESHOLD {
        let expected_headings: Vec<(u8, String)> = expected_full_blocks
            .iter()
            .filter_map(|b| b.heading_level().map(|lvl| (lvl, b.text.trim().to_owned())))
            .collect();
        assert_eq!(
            snap.active_doc_headings, expected_headings,
            "step {step_idx} ({action:?}): cached Outline headings diverged from model"
        );
    } else {
        assert!(
            snap.active_doc_headings.is_empty(),
            "step {step_idx} ({action:?}): Outline headings must stay empty above VIRTUAL_WINDOW_BLOCK_THRESHOLD ({} blocks)",
            expected_full_blocks.len()
        );
    }
}

fn assert_integrations_state_matches_model(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert!(
        !app.is_publish_dialog_open() || app.is_publish_available(),
        "step {step_idx} ({action:?}): Publish modal must never be open when publishing is unavailable"
    );
    assert_eq!(
        app.is_publish_available(),
        model.is_publish_available(),
        "step {step_idx} ({action:?}): is_publish_available diverged from model"
    );
    assert_eq!(
        app.is_atproto_publish_available(),
        model.is_atproto_publish_available(),
        "step {step_idx} ({action:?}): is_atproto_publish_available diverged from model"
    );
    assert_eq!(
        app.is_substack_publish_available(),
        model.is_substack_publish_available(),
        "step {step_idx} ({action:?}): is_substack_publish_available diverged from model"
    );
    assert_eq!(
        app.substack_config().publications,
        model.substack_publications,
        "step {step_idx} ({action:?}): Substack publications diverged from model"
    );
    assert_eq!(
        app.is_firefox_sync_signed_in(),
        model.firefox_sync_signed_in,
        "step {step_idx} ({action:?}): firefox_sync_signed_in diverged from model"
    );
    assert_eq!(
        app.settings.integrations, model.settings.integrations,
        "step {step_idx} ({action:?}): settings.integrations diverged from model"
    );
    let actual_atproto = app.atproto_session().map(|s| {
        (
            s.did.clone(),
            s.handle.clone(),
            s.publications
                .iter()
                .map(|p| {
                    (
                        p.at_uri.clone(),
                        p.detected_format,
                        p.format_inferred_by_fallback,
                        p.format_override,
                    )
                })
                .collect::<Vec<_>>(),
        )
    });
    let expected_atproto = model.atproto_session.as_ref().map(|s| {
        (
            s.did.clone(),
            s.handle.clone(),
            s.publications
                .iter()
                .map(|p| {
                    (
                        p.at_uri.clone(),
                        p.detected_format,
                        p.format_inferred_by_fallback,
                        p.format_override,
                    )
                })
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(
        actual_atproto, expected_atproto,
        "step {step_idx} ({action:?}): ATProto session/publications diverged from model"
    );
}

fn assert_heading_and_metadata_match(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    // Headings must always use `heading_alignment` (Left or Centered) and never Justified.
    assert_eq!(
        app.typo.heading_alignment, model.settings.heading_alignment,
        "step {step_idx} ({action:?}): heading_alignment diverged"
    );
    let sample_h = folio_core::BlockData::heading(1, "Sample");
    let eff = folio_typo::effective_block_typography(&sample_h, &app.typo)
        .expect("heading must have prose typography");
    assert_eq!(
        eff.alignment,
        model.settings.heading_alignment.alignment_mode(),
        "step {step_idx} ({action:?}): effective heading alignment must never be Justified"
    );

    // Singleton DocumentMetadata payload & Command Palette availability must match model exactly.
    let actual_meta = app
        .active_doc_metadata_snapshot()
        .map(|(idx, _id, meta)| (idx, meta));
    if let Some((idx, _)) = &actual_meta {
        assert_eq!(
            *idx, 0,
            "step {step_idx} ({action:?}): singleton DocumentMetadata must be locked at index 0"
        );
    }
    let expected_meta = model.active_doc().metadata_snapshot();
    assert_eq!(
        actual_meta, expected_meta,
        "step {step_idx} ({action:?}): active DocumentMetadata diverged from model"
    );
    assert_eq!(
        app.command_palette_context_snapshot().metadata_block_count,
        usize::from(expected_meta.is_some()),
        "step {step_idx} ({action:?}): PaletteContext.metadata_block_count diverged"
    );
}

fn independent_frecency_bonus(
    usage: &BTreeMap<String, PaletteUsageEntry>,
    key: &str,
    now_secs: u64,
) -> i64 {
    let Some(entry) = usage.get(key).filter(|e| e.count > 0) else {
        return 0;
    };
    let age_hours = now_secs.saturating_sub(entry.last_used_secs) as f64 / 3600.0;
    let decay = 1.0 / (1.0 + age_hours / 48.0);
    (f64::from(entry.count) * decay * 120.0).min(2400.0) as i64
}

fn assert_palette_and_settings_context(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) -> folio_ui::PaletteContext {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        app.active_library_filter(),
        model.library_filter,
        "step {step_idx} ({action:?}): library_filter diverged from model"
    );
    assert_eq!(
        app.settings.show_status_bar, model.settings.show_status_bar,
        "step {step_idx} ({action:?}): show_status_bar diverged from model"
    );
    assert_eq!(
        app.settings.focus_chrome.hide_status_bar_in_focus, model.settings.focus_chrome.hide_status_bar_in_focus,
        "step {step_idx} ({action:?}): hide_status_bar_in_focus diverged from model"
    );
    assert_eq!(
        app.settings.writing, model.settings.writing,
        "step {step_idx} ({action:?}): writing settings diverged from model"
    );
    assert_eq!(
        app.saved_workbench_panels(),
        model.saved_workbench_panels,
        "step {step_idx} ({action:?}): saved_workbench_panels diverged from model"
    );
    app.motion_clock().check_invariants();
    if app.motion_clock().is_instant_mode() {
        assert!(
            !app.motion_clock().has_active(),
            "step {step_idx} ({action:?}): instant-mode MotionClock must never leave active animations"
        );
    }
    assert_eq!(
        app.command_palette_usage_snapshot(),
        model.settings.command_palette_usage,
        "step {step_idx} ({action:?}): persisted command_palette_usage diverged from model"
    );
    let pctx = app.command_palette_context_snapshot();
    assert_eq!(
        pctx.keymap_mode, model.settings.keymap_mode,
        "step {step_idx} ({action:?}): PaletteContext keymap_mode diverged"
    );
    assert_eq!(
        pctx.pane_count,
        model.layout.leaf_count(),
        "step {step_idx} ({action:?}): PaletteContext pane_count diverged"
    );
    assert_eq!(
        pctx.focused_pane_tab_count,
        model.focused_pane_tab_count(),
        "step {step_idx} ({action:?}): PaletteContext focused_pane_tab_count diverged"
    );
    pctx
}

fn assert_command_palette_oracle_matches(
    app: &FolioApp,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let pctx = assert_palette_and_settings_context(app, model, ctx);
    assert_eq!(
        pctx.recent_files_len,
        model.settings.recent_files.len(),
        "step {step_idx} ({action:?}): PaletteContext recent_files_len diverged"
    );
    assert_eq!(
        pctx.show_status_bar, model.settings.show_status_bar,
        "step {step_idx} ({action:?}): PaletteContext show_status_bar diverged"
    );
    assert_eq!(
        pctx.spellcheck_enabled, model.settings.spellcheck_enabled,
        "step {step_idx} ({action:?}): PaletteContext spellcheck_enabled diverged"
    );
    let expected_pub_avail = if model.is_publish_available() {
        folio_ui::PublishAvailability::Available
    } else {
        folio_ui::PublishAvailability::Unavailable
    };
    assert_eq!(
        pctx.atproto_publish, expected_pub_avail,
        "step {step_idx} ({action:?}): PaletteContext atproto_publish diverged"
    );
    let expected_split_policy = if crate::executor::effective_allows_pane_splitting(app) {
        folio_ui::command_palette::PaneSplitPolicy::Allowed
    } else {
        folio_ui::command_palette::PaneSplitPolicy::DisabledOnPhone
    };
    assert_eq!(
        pctx.pane_split_policy, expected_split_policy,
        "step {step_idx} ({action:?}): PaletteContext pane_split_policy diverged"
    );

    // Exhaustive availability check across every catalog entry against model + live context.
    for spec in PALETTE_COMMANDS {
        let actual_unavail = command_unavailable_reason(spec.id, &pctx).is_some();
        let model_unavail = expected_unavailable(spec.id, model, &pctx);
        assert_eq!(
            actual_unavail, model_unavail,
            "step {step_idx} ({action:?}): availability mismatch for {:?}",
            spec.id
        );
    }

    // Independent empty-query frecency + default-rank top-5 oracle.
    let mut expected_empty: Vec<_> = PALETTE_COMMANDS
        .iter()
        .filter(|spec| !expected_unavailable(spec.id, model, &pctx))
        .map(|spec| {
            let score = independent_frecency_bonus(
                &model.settings.command_palette_usage,
                spec.key,
                model.palette_clock_secs,
            );
            (spec.id, score, spec.default_rank)
        })
        .collect();
    expected_empty.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.2.cmp(&b.2)));
    expected_empty.truncate(PALETTE_MAX_RESULTS);

    let actual_empty = rank_palette_commands(
        "",
        &pctx,
        &model.settings.command_palette_usage,
        model.palette_clock_secs,
    );
    let actual_summary: Vec<_> = actual_empty
        .iter()
        .map(|m| {
            assert!(
                m.unavailable_reason.is_none(),
                "step {step_idx} ({action:?}): empty palette query surfaced unavailable {:?}",
                m.spec.id
            );
            (m.spec.id, m.score, m.spec.default_rank)
        })
        .collect();
    assert_eq!(
        actual_summary, expected_empty,
        "step {step_idx} ({action:?}): empty-query frecency top-5 ranking diverged"
    );

    // Metamorphic non-empty query frecency oracle: for a runnable used command, querying its exact
    // label must shift its score by exactly `+independent_frecency_bonus` over a zero-usage map.
    if let Some((spec, expected_bonus)) = PALETTE_COMMANDS.iter().find_map(|spec| {
        if expected_unavailable(spec.id, model, &pctx) {
            return None;
        }
        let bonus = independent_frecency_bonus(
            &model.settings.command_palette_usage,
            spec.key,
            model.palette_clock_secs,
        );
        (bonus > 0).then_some((spec, bonus))
    }) {
        let empty_usage = BTreeMap::new();
        let with_usage = rank_palette_commands(
            spec.label,
            &pctx,
            &model.settings.command_palette_usage,
            model.palette_clock_secs,
        );
        let without_usage =
            rank_palette_commands(spec.label, &pctx, &empty_usage, model.palette_clock_secs);
        let score_with = with_usage
            .iter()
            .find(|m| m.spec.id == spec.id)
            .expect("used command present in non-empty query")
            .score;
        let score_without = without_usage
            .iter()
            .find(|m| m.spec.id == spec.id)
            .expect("baseline command present in non-empty query")
            .score;
        assert_eq!(
            score_with - score_without,
            expected_bonus,
            "step {step_idx} ({action:?}): non-empty query frecency delta diverged for {:?}",
            spec.id
        );
    }

    // Live open-palette snapshot check.
    if let Some((query, selected, live_matches)) = app.active_command_palette_snapshot() {
        assert!(live_matches.len() <= PALETTE_MAX_RESULTS);
        if live_matches.is_empty() {
            assert_eq!(selected, 0);
        } else {
            assert!(selected < live_matches.len());
        }
        let unique_ids: HashSet<_> = live_matches.iter().map(|m| m.spec.id).collect();
        assert_eq!(
            unique_ids.len(),
            live_matches.len(),
            "step {step_idx} ({action:?}): duplicate Command Palette rows rendered"
        );
        let recomputed = rank_palette_commands(
            &query,
            &pctx,
            &model.settings.command_palette_usage,
            model.palette_clock_secs,
        );
        assert_eq!(
            live_matches, recomputed,
            "step {step_idx} ({action:?}): live open palette matches diverged from fresh ranking"
        );
    }
}

fn assert_search_oracle_matches(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    expected_full_blocks: &[ModelBlock],
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let active_model_doc_id = model.active_doc_id();

    assert_eq!(
        app.search.mode, model.search.mode,
        "step {step_idx} ({action:?}): search mode diverged"
    );
    assert_eq!(
        app.search.query, model.search.pattern,
        "step {step_idx} ({action:?}): search query diverged"
    );
    assert_eq!(
        app.search.block_kind_mask, model.search.block_kind_mask,
        "step {step_idx} ({action:?}): search block_kind_mask diverged"
    );
    assert_eq!(
        app.search.ignored_count_for(snap.active_doc_id),
        model.search.ignored_count(active_model_doc_id),
        "step {step_idx} ({action:?}): ignored match count diverged"
    );

    let expected_res = model
        .search
        .recompute_matches_on_blocks(active_model_doc_id, expected_full_blocks);
    match expected_res {
        Err(()) => {
            assert!(
                app.search.error.is_some(),
                "step {step_idx} ({action:?}): invalid regex must surface an error message"
            );
            assert!(app.search.matches.is_empty());
            assert_eq!(app.search.focused_idx, None);
            assert!(
                app.search.preview_override.is_empty(),
                "step {step_idx} ({action:?}): preview_override must clear on invalid regex"
            );
        }
        Ok(expected_matches) => {
            assert_eq!(
                app.search.error, None,
                "step {step_idx} ({action:?}): valid query must have no regex error"
            );
            let active_doc_id = snap.active_doc_id.expect("active doc");
            let (actual, block_count) = app.documents[&active_doc_id].doc.read(|doc_guard| {
                let actual: Vec<NaiveMatch> = (0..app.search.matches.len())
                    .map(|idx| {
                        let m = app
                            .search
                            .resolve_match_at(doc_guard, idx)
                            .expect("resolvable match");
                        NaiveMatch {
                            block_idx: m.block_idx,
                            block_uid: expected_full_blocks.get(m.block_idx).map_or(0, |b| b.uid),
                            raw_range: m.raw_range,
                            matched_text: m.matched_text,
                            expected_replacement: m.expanded_replacement,
                        }
                    })
                    .collect();
                (actual, doc_guard.block_count())
            });
            assert_eq!(
                actual, expected_matches,
                "step {step_idx} ({action:?}): search matches diverged from independent naive oracle"
            );
            assert_eq!(
                app.search.focused_idx, model.search.focused_idx,
                "step {step_idx} ({action:?}): search focused_idx diverged"
            );
            let (indexed_total, _) =
                BlockMatchRun::range_summary(&app.search.block_runs, 0..block_count);
            assert_eq!(
                indexed_total,
                expected_matches.len(),
                "step {step_idx} ({action:?}): sparse BlockMatchRun index diverged from active matches"
            );
        }
    }

    let overlay: Arc<SearchHighlightOverlay> = app.services.search_highlights.load_full();
    let search_visible =
        model.settings.panels.outline_open && model.settings.left_drawer_tab == LeftDrawer::Search;
    if !search_visible || app.search.matches.is_empty() {
        assert!(
            overlay.is_empty(),
            "step {step_idx} ({action:?}): stale wgpu search highlight overlay leaked when Search hidden/empty"
        );
    } else {
        assert_eq!(
            Some(overlay.doc_id),
            snap.active_doc_id.map(|d| d.0),
            "step {step_idx} ({action:?}): highlight overlay doc_id must match active doc"
        );
        let search_meta = app.services.search_cache.snapshot().meta;
        assert_eq!(
            overlay.doc_version, search_meta.doc_version,
            "step {step_idx} ({action:?}): highlight overlay doc_version must match SearchSnapshotMeta::doc_version"
        );
        assert_eq!(overlay.len(), app.search.matches.len());
        assert_eq!(overlay.focused_idx, app.search.focused_idx);
    }
}

fn assert_spell_oracle_matches(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    expected_authors: &HashSet<String>,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        app.active_personal_words(),
        model.personal_words,
        "step {step_idx} ({action:?}): SpellWorker personal dictionary diverged from model"
    );
    assert_eq!(
        app.active_session_ignored_words(),
        model.session_ignored,
        "step {step_idx} ({action:?}): SpellWorker session_ignore diverged from model"
    );
    assert_eq!(
        app.active_cited_authors(),
        *expected_authors,
        "step {step_idx} ({action:?}): SpellWorker cited_authors diverged from cited entries"
    );
    if !shared_spell_dict().is_empty() || model.active_doc().has_script_blocks() {
        let fresh_issues = app.recompute_active_spell_issues_with(
            &model.personal_words,
            &model.session_ignored,
            expected_authors,
        );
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
    if model.settings.spellcheck_enabled
        && let Some(active_doc_id) = snap.active_doc_id
        && let Some(open) = app.documents.get(&active_doc_id)
    {
        let doc_snap = open.doc.snapshot();
        let expected_lints = compute_script_lints_uncached(&doc_snap);
        let actual_lints: Vec<DocSpellIssue> = app
            .services
            .spell_cache
            .doc_issues()
            .iter()
            .filter(|i| matches!(i.kind, SpellIssueKind::ScriptLint(_)))
            .cloned()
            .collect();
        assert_eq!(
            actual_lints, expected_lints,
            "step {step_idx} ({action:?}): SpellWorker ScriptLint issues diverged from compute_script_lints_uncached"
        );
        if model.active_doc().script_block_count() == 0 {
            assert!(
                actual_lints.is_empty(),
                "step {step_idx} ({action:?}): pure prose document must emit zero ScriptLint issues"
            );
        }
    }
}

/// Verifies BlockSummary counters, `dual` invariants, `show_page_breaks` parity,
/// and pure-prose zero-script-chrome invariants on every step.
fn assert_screenplay_invariants_and_zero_prose_chrome(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let active_model = model.active_doc();

    assert_eq!(
        app.settings.canvas_guides.show_page_breaks,
        model.settings.canvas_guides.show_page_breaks,
        "step {step_idx} ({action:?}): show_page_breaks diverged from model"
    );
    assert_eq!(
        app.settings.canvas_guides.show_script_page_breaks,
        model.settings.canvas_guides.show_script_page_breaks,
        "step {step_idx} ({action:?}): show_script_page_breaks diverged from model"
    );

    for (idx, blk) in active_model.blocks.iter().enumerate() {
        if blk.kind != BlockType::Character {
            assert!(
                !blk.dual,
                "step {step_idx} ({action:?}): model block {idx} ({:?}) violated dual == false",
                blk.kind
            );
        }
    }

    if let Some(active_doc_id) = snap.active_doc_id
        && let Some(open) = app.documents.get(&active_doc_id)
    {
        open.doc.read(|buf| {
            assert_eq!(
                buf.script_block_count(),
                active_model.script_block_count(),
                "step {step_idx} ({action:?}): BlockSummary::script_block_count diverged from model"
            );
            assert_eq!(
                buf.scene_heading_count(),
                active_model.scene_heading_count(),
                "step {step_idx} ({action:?}): BlockSummary::scene_heading_count diverged from model"
            );
            // EF1 oracle: BlockSummary::entity_tag_block_count must equal both the naive model
            // count and a fresh linear scan of parent-owned live blocks across edits, conversions,
            // undo, redo (materialized transclusion blocks belong to the target document).
            let fresh_entity_tag_blocks = (0..buf.block_count())
                .filter(|&i| {
                    let blk = buf.block(i);
                    blk.transclusion_id.is_none() && blk.data.contains_entity_tag_start()
                })
                .count();
            assert_eq!(
                buf.entity_tag_block_count() as usize,
                fresh_entity_tag_blocks,
                "step {step_idx} ({action:?}): EF1 BlockSummary::entity_tag_block_count diverged from linear scan"
            );
            assert_eq!(
                buf.entity_tag_block_count() as usize,
                active_model.entity_tag_block_count(),
                "step {step_idx} ({action:?}): EF1 BlockSummary::entity_tag_block_count diverged from model"
            );
            let fresh_omitted: f64 = (0..buf.block_count())
                .filter(|&i| buf.block(i).omitted)
                .map(|i| f64::from(buf.block(i).height()))
                .sum();
            assert!(
                (buf.omitted_height_px() - fresh_omitted).abs() < 1e-3,
                "step {step_idx} ({action:?}): BlockSummary::omitted_height_px ({}) diverged from fresh linear sum ({fresh_omitted})",
                buf.omitted_height_px()
            );
            for i in 0..buf.block_count() {
                if let BlockData::Script { kind, dual, .. } = &buf.block(i).data
                    && *kind != ScriptElementKind::Character
                {
                    assert!(
                        !*dual,
                        "step {step_idx} ({action:?}): DocumentBuffer block {i} ({kind:?}) has illegal dual == true"
                    );
                }
            }
            let mut logical_i = 0usize;
            for i in 0..buf.block_count() {
                let blk = buf.block(i);
                if blk.transclusion_id.is_some_and(|tid| blk.id != tid) {
                    continue;
                }
                let actual_dual = blk.transclusion_id.is_none() && blk.data.is_dual_character();
                if let Some(m_blk) = active_model.blocks.get(logical_i) {
                    assert_eq!(
                        actual_dual,
                        m_blk.dual,
                        "step {step_idx} ({action:?}): dual dialogue parity diverged at logical block {logical_i} (tree {i})"
                    );
                }
                logical_i += 1;
            }
        });
    }

    // Pure-prose zero-script-search-scope invariant:
    if active_model.script_block_count() == 0 {
        assert!(
            !SearchScopeChoice::is_script_only_mask(app.search.block_kind_mask),
            "step {step_idx} ({action:?}): pure prose doc left SearchPanelState stuck on script-only mask {:?}",
            app.search.block_kind_mask
        );
        assert!(
            !SearchScopeChoice::is_script_only_mask(model.search.block_kind_mask),
            "step {step_idx} ({action:?}): model search left stuck on script-only mask {:?}",
            model.search.block_kind_mask
        );
    }
}

/// Differential oracles for `ScriptIndexWorker` and Outline `SceneHeading` eighths-of-a-page timing.
fn assert_script_index_and_timing_oracles(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let Some(active_doc_id) = snap.active_doc_id else {
        return;
    };
    let Some(open) = app.documents.get(&active_doc_id) else {
        return;
    };

    // 1. EntityIndex differential oracle.
    let doc_snap = open.doc.snapshot();
    let expected_idx = compute_entity_index_uncached(active_doc_id.0, &doc_snap);
    let cached_idx = app.services.entity_cache.snapshot();
    if expected_idx.is_empty() {
        assert!(
            cached_idx.is_empty(),
            "step {step_idx} ({action:?}): EntityIndex cache must be empty on pure prose doc"
        );
    } else {
        assert_eq!(
            cached_idx.doc_id, active_doc_id.0,
            "step {step_idx} ({action:?}): EntityIndex cache doc_id lagged active doc"
        );
        assert_eq!(
            cached_idx.dictionary_fingerprint, expected_idx.dictionary_fingerprint,
            "step {step_idx} ({action:?}): EntityIndex fingerprint diverged from uncached oracle"
        );
        assert_eq!(
            cached_idx.entities, expected_idx.entities,
            "step {step_idx} ({action:?}): EntityIndex entities diverged from uncached oracle"
        );
        assert_eq!(
            cached_idx.characters, expected_idx.characters,
            "step {step_idx} ({action:?}): EntityIndex cached characters diverged from uncached oracle"
        );
        assert_eq!(
            cached_idx.locations, expected_idx.locations,
            "step {step_idx} ({action:?}): EntityIndex cached locations diverged from uncached oracle"
        );
    }

    // 1b. ScreenplayPageBreakMap differential recomputation oracle + exact status bar page count.
    let expected_breaks =
        compute_screenplay_page_breaks(&doc_snap, &ScreenplayPdfOptions::default());
    if expected_breaks.runs.is_empty() && expected_breaks.anchors.is_empty() {
        if let Some((_, cached_breaks)) = open.screenplay_page_breaks.as_ref() {
            assert_eq!(
                **cached_breaks, expected_breaks,
                "step {step_idx} ({action:?}): cached ScreenplayPageBreakMap diverged from fresh uncached compute_screenplay_page_breaks"
            );
        }
    } else {
        let (cached_ver, cached_breaks) = open
            .screenplay_page_breaks
            .as_ref()
            .unwrap_or_else(|| {
                panic!(
                    "step {step_idx} ({action:?}): settled active doc missing ScreenplayPageBreakMap"
                )
            });
        assert!(
            *cached_ver <= doc_snap.version,
            "step {step_idx} ({action:?}): cached ScreenplayPageBreakMap version exceeded active snapshot"
        );
        assert_eq!(
            **cached_breaks, expected_breaks,
            "step {step_idx} ({action:?}): cached ScreenplayPageBreakMap diverged from fresh uncached compute_screenplay_page_breaks"
        );
    }
    let expected_status_pages = if model.active_doc().script_block_count() > 0 {
        expected_breaks.total_body_pages
    } else if open.word_count == 0 {
        0
    } else {
        open.word_count.div_ceil(250)
    };
    assert_eq!(
        app.active_status_bar_page_count(open.word_count),
        expected_status_pages,
        "step {step_idx} ({action:?}): status bar page count diverged from exact PDF body page count"
    );

    // EF2 oracle: zero double-counting of `[[...]]` tags or screenplay `Character`/`SceneHeading`
    // cues as plain-prose Aho-Corasick hits.
    for entity in &cached_idx.entities {
        for hit in &entity.prose_hits {
            assert!(
                hit.block_idx < doc_snap.block_count(),
                "step {step_idx} ({action:?}): prose hit block_idx out of bounds"
            );
            let kind = doc_snap.block(hit.block_idx).data.script_kind();
            assert!(
                !matches!(
                    kind,
                    Some(ScriptElementKind::Character | ScriptElementKind::SceneHeading)
                ),
                "step {step_idx} ({action:?}): EF2 prose hit landed on screenplay {kind:?} block {}",
                hit.block_idx
            );
            let raw = doc_snap.block(hit.block_idx).data.editable_text();
            for tag in folio_core::parse_entity_tags(&raw) {
                let overlaps = hit.range.start < tag.raw_range.end
                    && tag.raw_range.start < hit.range.end;
                assert!(
                    !overlaps,
                    "step {step_idx} ({action:?}): EF2 prose hit {:?} overlapped entity tag {:?} on block {}",
                    hit.range, tag.raw_range, hit.block_idx
                );
            }
        }
    }

    // 2. Outline SceneHeading timing differential oracle.
    if model.active_doc().scene_heading_count() == 0 {
        return;
    }
    let app_page_h = f64::from(screenplay_page_body_height_px(&app.typo));
    let default_page_h = f64::from(screenplay_page_body_height_px(&TypographyConfig::default()));
    open.doc.read(|buf| {
        let total = buf.block_count();
        let map_data = (total <= VIRTUAL_WINDOW_BLOCK_THRESHOLD)
            .then(|| build_document_map(buf, &[], &HashMap::new()));
        for scene_start in 0..total {
            if buf.block(scene_start).transclusion_id.is_some()
                || buf.block(scene_start).data.script_kind() != Some(ScriptElementKind::SceneHeading)
            {
                continue;
            }
            let scene_end = linear_scene_section_end(buf, scene_start);
            let fresh_non_omitted: f64 = (scene_start..scene_end)
                .filter(|&i| !buf.block(i).omitted)
                .map(|i| f64::from(buf.block(i).height()))
                .sum();
            let tree_non_omitted = buf.non_omitted_height_between(scene_start, scene_end);
            assert!(
                (tree_non_omitted - fresh_non_omitted).abs() < 1e-3,
                "step {step_idx} ({action:?}): non_omitted_height_between({scene_start}, {scene_end}) = {tree_non_omitted} != linear {fresh_non_omitted}"
            );
            assert_eq!(
                format_eighths_of_page(tree_non_omitted, app_page_h),
                format_eighths_of_page(fresh_non_omitted, app_page_h),
                "step {step_idx} ({action:?}): scene {scene_start} eighths-of-a-page timing diverged"
            );
            if let Some(ref data) = map_data {
                let expected_label = format_eighths_of_page(fresh_non_omitted, default_page_h);
                match &data.blocks[scene_start].kind {
                    DocumentMapBlockKind::SceneHeading { timing_label, .. } => {
                        assert_eq!(
                            timing_label, &expected_label,
                            "step {step_idx} ({action:?}): DocumentMapData SceneHeading[{scene_start}] timing_label diverged"
                        );
                    }
                    other => panic!(
                        "step {step_idx} ({action:?}): DocumentMapData block {scene_start} expected SceneHeading, got {other:?}"
                    ),
                }
            }
        }
    });
}

fn linear_scene_section_end(buf: &DocumentBuffer, scene_start: usize) -> usize {
    let total = buf.block_count();
    let mut i = scene_start + 1;
    while i < total {
        let b = buf.block(i);
        if b.transclusion_id.is_none() {
            match &b.data {
                BlockData::Heading { .. } => break,
                BlockData::Script {
                    kind: ScriptElementKind::SceneHeading,
                    ..
                } => break,
                _ => {}
            }
        }
        i += 1;
    }
    i
}

fn assert_citation_cache_oracle_matches(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    expected_authors: &HashSet<String>,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let Some(active_doc_id) = snap.active_doc_id else {
        return;
    };
    let Some(open) = app.documents.get(&active_doc_id) else {
        return;
    };

    #[derive(Debug, PartialEq, Eq)]
    struct CitationLibProjection {
        title: String,
        authors: Vec<String>,
        entry_type: folio_cite::CitationKind,
        url: String,
        doi: Option<String>,
        date: Option<String>,
        publisher: Option<String>,
    }
    let project_cite = |c: &BookmarkCitation| CitationLibProjection {
        title: c.title.clone(),
        authors: c.authors.clone(),
        entry_type: c.entry_type,
        url: c.url.clone(),
        doi: c.doi.clone(),
        date: c.date.clone(),
        publisher: c.publisher.clone(),
    };
    // Verify CitationSearchIndex full metadata fields match model's library (after SaveCitationEditor / Forget*).
    let index_snap = app.citations_ui.search_index.load();
    let actual_lib_entries: BTreeMap<String, CitationLibProjection> = index_snap
        .entries()
        .iter()
        .map(|c| (c.cite_key.clone(), project_cite(c)))
        .collect();
    let expected_lib_entries: BTreeMap<String, CitationLibProjection> = model
        .citation_library
        .iter()
        .map(|(k, c)| (k.clone(), project_cite(c)))
        .collect();
    assert_eq!(
        actual_lib_entries, expected_lib_entries,
        "step {step_idx} ({action:?}): CitationSearchIndex library entries diverged from model"
    );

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
    let by_key: HashMap<String, BookmarkCitation> = fresh_occs
        .iter()
        .flat_map(|o| o.items.iter())
        .filter_map(|it| {
            model
                .citation_library
                .get(&it.key)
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
        "step {step_idx} ({action:?}): SharedCitationCache occurrences diverged"
    );
    assert_eq!(
        cached.formatted.heading_title, fresh_formatted.heading_title,
        "step {step_idx} ({action:?}): SharedCitationCache heading_title diverged"
    );
    assert_eq!(
        cached.formatted.inline_labels, fresh_formatted.inline_labels,
        "step {step_idx} ({action:?}): SharedCitationCache inline_labels diverged"
    );
    assert_eq!(
        cached.formatted.entries, fresh_formatted.entries,
        "step {step_idx} ({action:?}): SharedCitationCache formatted entries diverged"
    );
    assert_eq!(
        *cached.cited_authors, *expected_authors,
        "step {step_idx} ({action:?}): SharedCitationCache cited_authors diverged from model"
    );

    let cited_block_indices: HashSet<usize> = fresh_occs.iter().map(|o| o.block_idx).collect();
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
            "step {step_idx} ({action:?}): sparse block_has_citations diverged"
        );
    }
}

fn dual_column_info(
    visual: &DocumentMapItemVisual,
) -> Option<(folio_ui::doc_map::DualDialogueSide, f32, f32)> {
    match *visual {
        DocumentMapItemVisual::ScriptCharacter {
            x,
            width,
            dual: Some(s),
        }
        | DocumentMapItemVisual::ScriptParenthetical {
            x,
            width,
            dual: Some(s),
        }
        | DocumentMapItemVisual::ScriptDialogue {
            x,
            width,
            dual: Some(s),
        } => Some((s, x, x + width)),
        _ => None,
    }
}

fn assert_doc_map_item_geometry(
    items: &[folio_ui::doc_map::DocumentMapItem],
    ctx: &StepCheckCtx<'_, '_>,
) {
    use folio_ui::doc_map::DualDialogueSide;

    let (step_idx, action) = (ctx.step_idx, ctx.action);
    let mut prev_block_idx: Option<usize> = None;
    let mut prev_y_bot: Option<f32> = None;
    let mut prev_dual: Option<(DualDialogueSide, f32, f32)> = None;
    let mut pair_top: Option<f32> = None;
    let mut pair_max_bot = 0.0_f32;

    for item in items {
        assert!(
            item.y_top <= item.y_bot + 1e-3,
            "step {step_idx} ({action:?}): DocumentMap item {} inverted height ({}..{})",
            item.block_idx,
            item.y_top,
            item.y_bot
        );
        if let Some(pb) = prev_block_idx {
            assert!(
                item.block_idx > pb,
                "step {step_idx} ({action:?}): DocumentMap items not strictly increasing ({pb} -> {})",
                item.block_idx
            );
        }
        let cur_dual = dual_column_info(&item.visual);
        match (prev_dual, cur_dual) {
            (
                Some((DualDialogueSide::Left, _, left_max_x)),
                Some((DualDialogueSide::Right, right_min_x, _)),
            ) => {
                assert!(
                    left_max_x + 4.0 <= right_min_x,
                    "step {step_idx} ({action:?}): Dual Dialogue columns overlapped horizontally ({left_max_x} vs {right_min_x})"
                );
                if let Some(top) = pair_top {
                    assert!(
                        (item.y_top - top).abs() < 0.05,
                        "step {step_idx} ({action:?}): Dual Dialogue right y_top ({}) != left y_top ({top})",
                        item.y_top
                    );
                }
                pair_max_bot = pair_max_bot.max(item.y_bot);
            }
            (Some((DualDialogueSide::Right, _, _)), Some((DualDialogueSide::Right, _, _))) => {
                if let Some(py) = prev_y_bot {
                    assert!(
                        item.y_top >= py - 0.05,
                        "step {step_idx} ({action:?}): Right dual column items overlapped vertically ({py} > {})",
                        item.y_top
                    );
                }
                pair_max_bot = pair_max_bot.max(item.y_bot);
            }
            (Some((DualDialogueSide::Right, _, _)), next) => {
                assert!(
                    item.y_top >= pair_max_bot - 0.05,
                    "step {step_idx} ({action:?}): Item after Dual Dialogue overlapped pair bottom ({pair_max_bot} > {})",
                    item.y_top
                );
                pair_top = matches!(next, Some((DualDialogueSide::Left, _, _))).then_some(item.y_top);
                pair_max_bot = if pair_top.is_some() { item.y_bot } else { 0.0 };
            }
            (prev, Some((DualDialogueSide::Left, _, _))) => {
                if let Some(py) = prev_y_bot {
                    assert!(
                        item.y_top >= py - 0.05,
                        "step {step_idx} ({action:?}): DocumentMap items overlapped vertically ({py} > {})",
                        item.y_top
                    );
                }
                if matches!(prev, Some((DualDialogueSide::Left, _, _))) {
                    pair_max_bot = pair_max_bot.max(item.y_bot);
                } else {
                    pair_top = Some(item.y_top);
                    pair_max_bot = item.y_bot;
                }
            }
            _ => {
                if let Some(py) = prev_y_bot {
                    assert!(
                        item.y_top >= py - 0.05,
                        "step {step_idx} ({action:?}): DocumentMap items overlapped vertically ({py} > {})",
                        item.y_top
                    );
                }
                pair_top = None;
                pair_max_bot = 0.0;
            }
        }
        prev_block_idx = Some(item.block_idx);
        prev_y_bot = Some(item.y_bot);
        prev_dual = cur_dual;
    }
}

fn assert_doc_map_oracle_matches(
    app: &FolioApp,
    snap: &FolioUiSnapshot,
    model: &ReferenceUiModel,
    expected_full_blocks: &[ModelBlock],
    ctx: &StepCheckCtx<'_, '_>,
) {
    if !snap.panels.outline_open {
        return;
    }
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    let source = app.active_doc_map_source();
    let collapsed_ids = app.active_collapsed_headings_copy();
    let camera = app.active_doc_map_camera_snapshot();

    assert_eq!(
        source.block_count(),
        expected_full_blocks.len(),
        "step {step_idx} ({action:?}): DocumentMapSource block_count lagged active DocumentBuffer"
    );

    let mut pill_lru = WordPillLru::new();
    let frame = compute_viewport_camera_frame(
        &source,
        &collapsed_ids,
        DocumentMapViewport {
            width: 248.0,
            height: 620.0,
            camera,
        },
        &mut pill_lru,
    );

    // Independently compute every collapsed block index from naive heading hierarchy scan.
    let hidden_blocks = naive_hidden_block_indices(&source, &collapsed_ids);
    assert_doc_map_item_geometry(&frame.layout.items, ctx);
    for item in &frame.layout.items {
        assert!(
            !hidden_blocks.contains(&item.block_idx),
            "step {step_idx} ({action:?}): collapsed block {} leaked into DocumentMapFrame",
            item.block_idx
        );
        assert_eq!(
            item.flags,
            expected_full_blocks[item.block_idx].annotations.flags(),
            "step {step_idx} ({action:?}): DocumentMap item {} flags diverged from model",
            item.block_idx
        );
        if let DocumentMapItemVisual::SceneHeading {
            ref timing_label, ..
        } = item.visual
        {
            let total = source.block_count();
            let mut end = item.block_idx + 1;
            while end < total {
                let b = source.snapshot.block(end);
                if b.transclusion_id.is_none()
                    && matches!(
                        &b.data,
                        BlockData::Heading { .. }
                            | BlockData::Script {
                                kind: ScriptElementKind::SceneHeading,
                                ..
                            }
                    )
                {
                    break;
                }
                end += 1;
            }
            let fresh_non_omitted: f64 = (item.block_idx..end)
                .filter(|&i| !source.snapshot.block(i).omitted)
                .map(|i| f64::from(source.snapshot.block(i).height()))
                .sum();
            let expected_label =
                format_eighths_of_page(fresh_non_omitted, source.script_page_body_height_px);
            assert_eq!(
                timing_label, &expected_label,
                "step {step_idx} ({action:?}): live DocumentMapItemVisual::SceneHeading[{}] timing_label diverged",
                item.block_idx
            );
        }
    }

    if !expected_full_blocks.is_empty() {
        let (top, bot) = frame
            .viewport_bracket
            .expect("non-empty DocumentMap must have viewport_bracket");
        assert!(
            top < bot,
            "step {step_idx} ({action:?}): viewport_bracket degenerated ({top}..{bot})"
        );
        assert!(
            (0.0..=1.0).contains(&frame.scroll_fraction),
            "step {step_idx} ({action:?}): scroll_fraction out of [0, 1]: {}",
            frame.scroll_fraction
        );
    }

    let visible_block_count = expected_full_blocks
        .len()
        .saturating_sub(hidden_blocks.len());
    let min_item_y = frame
        .layout
        .items
        .iter()
        .map(|it| it.y_top)
        .fold(f32::INFINITY, f32::min);
    let max_item_y = frame
        .layout
        .items
        .iter()
        .map(|it| it.y_bot)
        .fold(f32::NEG_INFINITY, f32::max);
    let expected_overflow = frame.layout.items.len() < visible_block_count
        || (!frame.layout.items.is_empty() && (min_item_y < 9.5 || max_item_y > 620.0 - 9.5));
    assert_eq!(
        frame.map_overflows_viewport,
        expected_overflow,
        "step {step_idx} ({action:?}): DocumentMapFrame::map_overflows_viewport diverged from visible layout span (items={}/{visible_block_count}, y={min_item_y}..{max_item_y})",
        frame.layout.items.len()
    );

    // Check exact collapsed-heading BlockId set equality with model on active doc.
    let active_doc_id = snap.active_doc_id.expect("active doc id");
    let expected_collapsed_ids: BTreeSet<u64> = ctx
        .block_id_oracle
        .get(&active_doc_id)
        .map(|bij| {
            model
                .active_doc()
                .blocks
                .iter()
                .filter(|b| {
                    b.heading_level().is_some()
                        && model.active_doc().collapsed_headings.contains(&b.uid)
                })
                .map(|b| {
                    *bij.uid_to_id.get(&b.uid).unwrap_or_else(|| {
                        panic!(
                            "step {step_idx} ({action:?}): collapsed heading uid {} missing from block_id_oracle",
                            b.uid
                        )
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let active_ids = app.active_doc_block_ids();
    let live_collapsed_ids: BTreeSet<u64> = active_ids
        .iter()
        .enumerate()
        .filter_map(|(i, id)| {
            (expected_full_blocks
                .get(i)
                .is_some_and(|b| b.heading_level().is_some())
                && collapsed_ids.contains(id))
            .then_some(*id)
        })
        .collect();
    assert_eq!(
        live_collapsed_ids, expected_collapsed_ids,
        "step {step_idx} ({action:?}): active collapsed heading BlockId set diverged from model"
    );
}

fn naive_hidden_block_indices(
    source: &folio_ui::DocumentMapSource,
    collapsed_ids: &BTreeSet<u64>,
) -> HashSet<usize> {
    let mut hidden = HashSet::new();
    if collapsed_ids.is_empty() {
        return hidden;
    }
    let total = source.block_count();
    let mut i = 0usize;
    while i < total {
        let blk = source.snapshot.block(i);
        if blk.transclusion_id.is_none()
            && let folio_core::BlockData::Heading { level, .. } = blk.data
            && collapsed_ids.contains(&blk.id)
        {
            let mut j = i + 1;
            while j < total {
                let next = source.snapshot.block(j);
                if next.transclusion_id.is_none()
                    && let folio_core::BlockData::Heading {
                        level: next_lvl, ..
                    } = next.data
                    && next_lvl <= level
                {
                    break;
                }
                hidden.insert(j);
                j += 1;
            }
            i = j;
            continue;
        }
        if blk.transclusion_id.is_none()
            && matches!(
                blk.data,
                folio_core::BlockData::Script {
                    kind: folio_core::ScriptElementKind::SceneHeading,
                    ..
                }
            )
            && collapsed_ids.contains(&blk.id)
        {
            let mut j = i + 1;
            while j < total {
                let next = source.snapshot.block(j);
                if next.transclusion_id.is_none()
                    && matches!(
                        next.data,
                        folio_core::BlockData::Heading { .. }
                            | folio_core::BlockData::Script {
                                kind: folio_core::ScriptElementKind::SceneHeading,
                                ..
                            }
                    )
                {
                    break;
                }
                hidden.insert(j);
                j += 1;
            }
            i = j;
            continue;
        }
        i += 1;
    }
    hidden
}

fn assert_gpu_quads_equivalent(
    cached: &[folio_ui::GpuQuad],
    uncached: &[folio_ui::GpuQuad],
    pane_id: folio_ui::PaneId,
    ctx: &StepCheckCtx<'_, '_>,
) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
    assert_eq!(
        cached.len(),
        uncached.len(),
        "step {step_idx} ({action:?}): pane {pane_id:?} cached quad count ({}) != fresh uncached ({})",
        cached.len(),
        uncached.len()
    );
    for (q_idx, (cq, uq)) in cached.iter().zip(uncached.iter()).enumerate() {
        assert_eq!(
            cq.kind, uq.kind,
            "step {step_idx} ({action:?}): pane {pane_id:?} quad {q_idx} kind diverged ({} != {})",
            cq.kind, uq.kind
        );
        for axis in 0..4 {
            assert!(
                (cq.pos_size[axis] - uq.pos_size[axis]).abs() <= 0.01,
                "step {step_idx} ({action:?}): pane {pane_id:?} quad {q_idx} pos_size[{axis}] diverged ({:?} != {:?})",
                cq.pos_size,
                uq.pos_size
            );
        }
        assert_eq!(
            cq.fg_color, uq.fg_color,
            "step {step_idx} ({action:?}): pane {pane_id:?} quad {q_idx} fg_color diverged ({:?} != {:?})",
            cq.fg_color, uq.fg_color
        );
        assert_eq!(
            cq.bg_color, uq.bg_color,
            "step {step_idx} ({action:?}): pane {pane_id:?} quad {q_idx} bg_color diverged ({:?} != {:?})",
            cq.bg_color, uq.bg_color
        );
        if cq.kind == 0 || cq.kind == 3 {
            assert_eq!(
                cq.uv_rect, uq.uv_rect,
                "step {step_idx} ({action:?}): pane {pane_id:?} quad {q_idx} uv_rect diverged ({:?} != {:?})",
                cq.uv_rect, uq.uv_rect
            );
        } else {
            // Atlas packing origin differs between the persistent and fresh atlases,
            // but rasterized glyph UV dimensions must match identically.
            let cw = cq.uv_rect[2] - cq.uv_rect[0];
            let uw = uq.uv_rect[2] - uq.uv_rect[0];
            let ch = cq.uv_rect[3] - cq.uv_rect[1];
            let uh = uq.uv_rect[3] - uq.uv_rect[1];
            assert!(
                (cw - uw).abs() <= 1e-4 && (ch - uh).abs() <= 1e-4,
                "step {step_idx} ({action:?}): pane {pane_id:?} glyph quad {q_idx} UV extent diverged (({cw}, {ch}) != ({uw}, {uh}))"
            );
        }
    }
}

fn assert_render_cache_matches(app: &FolioApp, snap: &FolioUiSnapshot, ctx: &StepCheckCtx<'_, '_>) {
    let step_idx = ctx.step_idx;
    let action = ctx.action;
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
            "step {step_idx} ({action:?}): pane {:?} visible_blocks diverged",
            pane.pane_id
        );
        assert_eq!(
            cached.block_rects, uncached.block_rects,
            "step {step_idx} ({action:?}): pane {:?} cached block_rects diverged from fresh uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.citation_rects, uncached.citation_rects,
            "step {step_idx} ({action:?}): pane {:?} cached citation_rects diverged from fresh uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.link_rects, uncached.link_rects,
            "step {step_idx} ({action:?}): pane {:?} cached link_rects diverged from fresh uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.image_rects, uncached.image_rects,
            "step {step_idx} ({action:?}): pane {:?} cached image_rects diverged from fresh uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.video_rects, uncached.video_rects,
            "step {step_idx} ({action:?}): pane {:?} cached video_rects diverged from fresh uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.metadata_rect, uncached.metadata_rect,
            "step {step_idx} ({action:?}): pane {:?} cached metadata_rect diverged from fresh uncached render",
            pane.pane_id
        );
        assert_eq!(
            cached.caret_viewport_rect, uncached.caret_viewport_rect,
            "step {step_idx} ({action:?}): pane {:?} cached caret_viewport_rect diverged",
            pane.pane_id
        );
        assert_eq!(
            cached.selection_viewport_rect, uncached.selection_viewport_rect,
            "step {step_idx} ({action:?}): pane {:?} cached selection_viewport_rect diverged",
            pane.pane_id
        );
        assert_eq!(
            cached.page_breaks, uncached.page_breaks,
            "step {step_idx} ({action:?}): pane {:?} cached page_breaks diverged",
            pane.pane_id
        );
        assert_gpu_quads_equivalent(&cached.quads, &uncached.quads, pane.pane_id, ctx);
    }
}
