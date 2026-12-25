//! Layer 1 executor for composable screenwriting `UiAction`s:
//! `InsertScriptBlock`, `SmartTab`, `ToggleDualDialogue`, `AltLineCycle`, `RenameCharacter`,
//! `DragOutlineSection`, `SetSearchBlockScope`, `TogglePageBreaks`, `ToggleSpeakerFocus`,
//! and `EditTitlePage`.

use crate::actions::UiAction;
use crate::executor::sync_model_ignores_after_structural_change;
use crate::model::{ModelBlock, ReferenceUiModel};
use crate::oracles::expected_reconciled_blocks_and_authors;
use crate::sub_driver::IcedSubscriptionDriver;
use folio_core::{
    BlockFlags, BlockType, DocPos, DocumentMetadata, DocumentMetadataField, EntityCategory,
    EntityEntry, Key, KeyStroke, Modifiers, ScriptElementKind, canonical_character_name,
};
use folio_ui::FocusFilter;
use folio_ui::app::{
    AutocompleteTrigger, EntitiesInspectorAction, FolioApp, Message, MetadataAction,
    SearchScopeChoice,
};
use folio_ui::doc_widget::{DocumentImeEvent, DocumentSignal};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};

const RENAME_CANDIDATES: &[&str] = &["JONAH", "CLARA", "VICTOR", "SOPHIE", "ELIAS", "MARA"];
const ENTITY_NAMES: &[&str] = &[
    "Valen",
    "Harbor Diner",
    "Entropy",
    "Qubit",
    "Captain Mara",
    "Archive",
];
const ENTITY_DISPLAYS: &[&str] = &["The Captain", "the diner", "order", "Custom"];
const ENTITY_ALIASES: &[&str] = &["Cap", "the docks", "S-term", "V."];

const ALT_SUFFIXES: &[&str] = &[
    " (draft two)",
    " — tighter part",
    " [alt]",
    " revised",
];

fn script_text_for(kind: ScriptElementKind, seed: usize) -> &'static str {
    if seed.is_multiple_of(5) {
        return "";
    }
    match kind {
        ScriptElementKind::SceneHeading => {
            const POOL: &[&str] = &[
                "INT. COFFEE SHOP - DAY",
                "EXT. HARBOR - NIGHT",
                "INT./EXT. ARCHIVE - LATER",
                "INT. LIBRARY - MORNING",
            ];
            POOL[seed % POOL.len()]
        }
        ScriptElementKind::Action => {
            const POOL: &[&str] = &[
                "Rain taps the window. Elias watches Mara.",
                "Mara opens the ledger and finds a part.",
                "Elias crosses the room.  Two spaces here.",
                "CUT TO:",
            ];
            POOL[seed % POOL.len()]
        }
        ScriptElementKind::Character => {
            const POOL: &[&str] = &[
                "ELIAS",
                "MARA",
                "MARA (V.O.)",
                "ELIAS (CONT'D)",
                "DR. VANCE",
                "DR VANCE",
            ];
            POOL[seed % POOL.len()]
        }
        ScriptElementKind::Parenthetical => {
            const POOL: &[&str] = &["(quietly)", "(beat)", "(looking up)", "()"];
            POOL[seed % POOL.len()]
        }
        ScriptElementKind::Dialogue => {
            const POOL: &[&str] = &[
                "We leave at dawn.",
                "The part is missing from the ledger.",
                "No,  tonight.",
                "Check every detail before sunrise.",
            ];
            POOL[seed % POOL.len()]
        }
        ScriptElementKind::Transition => {
            const POOL: &[&str] = &["CUT TO:", "DISSOLVE TO:", "FADE OUT.", "SMASH CUT TO:"];
            POOL[seed % POOL.len()]
        }
        ScriptElementKind::Shot => {
            const POOL: &[&str] = &[
                "CLOSE ON THE TICKETS",
                "WIDE ON THE DOCK",
                "ANGLE ON MARA",
                "INSERT: THE LEDGER",
            ];
            POOL[seed % POOL.len()]
        }
    }
}

pub fn execute_screenwriting_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    action: &UiAction,
) {
    match *action {
        UiAction::InsertScriptBlock { kind, text_seed } => {
            execute_insert_script_block(app, model, kind, text_seed);
        }
        UiAction::SmartTab => execute_smart_tab(app, model),
        UiAction::ToggleDualDialogue { block_seed } => {
            execute_toggle_dual_dialogue(app, model, block_seed);
        }
        UiAction::AltLineCycle {
            block_seed,
            text_seed,
            forward,
        } => execute_alt_line_cycle(app, model, block_seed, text_seed, forward),
        UiAction::RenameCharacter {
            old_seed,
            new_seed,
            include_actions,
        } => execute_rename_character(
            app,
            model,
            sub_driver,
            (old_seed, new_seed, include_actions),
        ),
        UiAction::DragOutlineSection {
            section_seed,
            target_seed,
        } => execute_drag_outline_section(app, model, section_seed, target_seed),
        UiAction::SetSearchBlockScope { scope_seed } => {
            execute_set_search_block_scope(app, model, sub_driver, scope_seed);
        }
        UiAction::TogglePageBreaks => {
            let _ = app.update(Message::TogglePageBreaks);
            model.toggle_page_breaks();
            assert_eq!(
                app.settings.canvas_guides.show_page_breaks,
                model.settings.canvas_guides.show_page_breaks,
                "TogglePageBreaks must flip canvas_guides.show_page_breaks"
            );
        }
        UiAction::ToggleSpeakerFocus { block_seed } => {
            execute_toggle_speaker_focus(app, model, sub_driver, block_seed);
        }
        UiAction::EditTitlePage { title_seed } => {
            execute_edit_title_page(app, model, title_seed);
        }
        UiAction::InsertEntityTag {
            name_seed,
            display_seed,
        } => execute_insert_entity_tag(app, model, name_seed, display_seed),
        UiAction::CreateEntityViaAutocomplete {
            name_seed,
            category_idx,
        } => execute_create_entity_via_autocomplete(app, model, sub_driver, name_seed, category_idx),
        UiAction::EditOrAddEntity {
            target_seed,
            new_name_seed,
            category_idx,
            alias_seed,
            case_sensitive,
            include_prose,
        } => execute_edit_or_add_entity(
            app,
            model,
            sub_driver,
            EditEntitySpec {
                target_seed,
                new_name_seed,
                category_idx,
                alias_seed,
                case_sensitive,
                include_prose,
            },
        ),
        _ => {}
    }
}

fn execute_insert_script_block(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    kind: ScriptElementKind,
    text_seed: usize,
) {
    let pane_id = app.workspace.focused_pane;
    let b_count = model.active_doc().blocks.len();
    let insert_at = text_seed % (b_count + 1);
    let tree_insert_at = model.logical_to_tree_gap_idx(insert_at);
    let bt = kind.block_type();
    let _ = app.update(Message::InsertBlockType(pane_id, tree_insert_at, bt));
    model.record_block_type_usage(bt);
    let new_idx = model
        .active_doc_mut()
        .insert_block_at(insert_at, bt, "")
        .block;

    let text = script_text_for(kind, text_seed);
    if !text.is_empty() {
        let doc_id = model.active_doc_id();
        let tree_new_idx = model.logical_to_tree_block_idx(new_idx);
        app.type_in_block_at(tree_new_idx, 0, text);
        if let Some((uid, range)) = model.active_doc_mut().type_in_block(new_idx, 0, text) {
            model
                .search
                .adjust_ignores_for_block_edit(doc_id, uid, range, text.len());
        }
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn is_smart_tab_eligible(blk: &ModelBlock) -> bool {
    match blk.kind {
        BlockType::Action | BlockType::Character | BlockType::Dialogue => blk.text.is_empty(),
        BlockType::Parenthetical => blk.text.is_empty() || blk.text == "()",
        _ => false,
    }
}

fn execute_smart_tab(app: &mut FolioApp, model: &mut ReferenceUiModel) {
    let doc_id = model.active_doc_id();
    let blocks = &model.active_doc().blocks;
    let cur_block = app
        .active_tab_cursor_and_mark()
        .and_then(|(c, _)| model.tree_to_logical_block_idx(c.block));

    let target_idx = cur_block
        .filter(|&i| blocks.get(i).is_some_and(is_smart_tab_eligible))
        .or_else(|| blocks.iter().position(is_smart_tab_eligible))
        .or_else(|| blocks.iter().position(ModelBlock::is_script_block));
    let Some(b_idx) = target_idx else {
        return;
    };

    // Position caret inside the target screenplay block (closes any open autocomplete so Tab
    // reaches `DocumentBuffer::smart_tab` rather than accepting a stale popup).
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);
    let orig_uid = model.active_doc().blocks[b_idx].uid;
    app.dispatch_editor_key_stroke(KeyStroke::new(Key::Tab, Modifiers::NONE));

    if let Some(uid) = model.active_doc_mut().smart_tab(b_idx) {
        assert_eq!(uid, orig_uid, "smart_tab must preserve durable block uid");
        model.search.remove_ignores_for_uid(doc_id, uid);
        model.sync_search_after_context_change(model.search.focused_idx);
    } else {
        model.active_doc_mut().break_undo_chain();
    }
}

fn execute_toggle_dual_dialogue(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_seed: usize,
) {
    let blocks = &model.active_doc().blocks;
    if blocks.is_empty() {
        return;
    }
    let dialogue_indices: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            matches!(
                b.kind,
                BlockType::Character | BlockType::Parenthetical | BlockType::Dialogue
            )
            .then_some(i)
        })
        .collect();
    let b_idx = if !dialogue_indices.is_empty() && !block_seed.is_multiple_of(5) {
        dialogue_indices[block_seed % dialogue_indices.len()]
    } else {
        block_seed % blocks.len()
    };

    let doc_id = model.active_doc_id();
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    let _ = app.update(Message::ToggleDualDialogue(tree_idx));
    if let Some(char_idx) = model.active_doc_mut().toggle_dual_dialogue(b_idx) {
        let char_uid = model.active_doc().blocks[char_idx].uid;
        model.search.remove_ignores_for_uid(doc_id, char_uid);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn alt_text_multiset(block: &ModelBlock) -> Vec<String> {
    let normalize = |s: String| {
        if block.allows_internal_newlines() {
            s
        } else {
            s.replace("\r\n", " ").replace(['\r', '\n'], " ")
        }
    };
    let mut texts = vec![normalize(block.text.clone())];
    for c in block.annotations.comments() {
        if c.flags.contains(BlockFlags::ALT) {
            texts.push(normalize(c.text.to_string()));
        }
    }
    texts.sort();
    texts
}

fn execute_alt_line_cycle(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_seed: usize,
    text_seed: usize,
    forward: bool,
) {
    let blocks = &model.active_doc().blocks;
    if blocks.is_empty() {
        return;
    }
    let b_idx = block_seed % blocks.len();
    if !blocks[b_idx].is_text_bearing() {
        return;
    }

    let doc_id = model.active_doc_id();
    let orig_uid = blocks[b_idx].uid;
    let has_alt = blocks[b_idx]
        .annotations
        .comments()
        .iter()
        .any(|c| c.flags.contains(BlockFlags::ALT));

    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    if !has_alt || text_seed.is_multiple_of(3) {
        let _ = app.update(Message::AddAltLine(tree_idx));
        assert!(
            model.active_doc_mut().add_alt(b_idx),
            "AddAltLine must succeed on text-bearing block {b_idx}"
        );
        if text_seed.is_multiple_of(2) {
            let suffix = ALT_SUFFIXES[text_seed % ALT_SUFFIXES.len()];
            let cur_len = model.active_doc().blocks[b_idx].text.len();
            app.type_in_block_at(tree_idx, cur_len, suffix);
            if let Some((uid, range)) = model.active_doc_mut().type_in_block(b_idx, cur_len, suffix)
            {
                model
                    .search
                    .adjust_ignores_for_block_edit(doc_id, uid, range, suffix.len());
            }
        }
    }

    let before_multiset = alt_text_multiset(&model.active_doc().blocks[b_idx]);
    let before_blocks = model.active_doc().blocks.clone();
    let _ = app.update(Message::CycleAltLine {
        block_idx: tree_idx,
        forward,
    });
    assert!(
        model.active_doc_mut().cycle_alt(b_idx, forward),
        "CycleAltLine must rotate active text with saved Alt comments"
    );
    assert_eq!(
        model.active_doc().blocks[b_idx].uid, orig_uid,
        "CycleAltLine must preserve durable block uid"
    );
    assert_eq!(
        alt_text_multiset(&model.active_doc().blocks[b_idx]),
        before_multiset,
        "CycleAltLine must conserve exact BlockText multiset"
    );
    sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_rename_character(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    (old_seed, new_seed, include_actions): (usize, usize, bool),
) {
    sub_driver.borrow_mut().settle_workers(app);
    let script_snap = app.services.entity_cache.snapshot();
    if script_snap.characters.is_empty() {
        return;
    }
    let old_canon = script_snap.characters[old_seed % script_snap.characters.len()]
        .canonical_name
        .clone();
    let mut new_name = RENAME_CANDIDATES[new_seed % RENAME_CANDIDATES.len()];
    if new_name == old_canon {
        new_name = RENAME_CANDIDATES[(new_seed + 1) % RENAME_CANDIDATES.len()];
    }

    let blocks = &model.active_doc().blocks;
    let action_blocks: BTreeSet<usize> = naive_find_entity_prose_mentions(blocks, &old_canon)
        .into_iter()
        .map(|(block_idx, _)| block_idx)
        .collect();
    let selected_actions: HashSet<usize> = if include_actions {
        action_blocks.iter().copied().collect()
    } else {
        HashSet::new()
    };
    let replacements = naive_plan_entity_rename(blocks, &old_canon, new_name, &selected_actions);

    let existing_meta = model.active_doc().metadata_snapshot().map(|(_, m)| m);
    let matched_meta_entry = existing_meta.as_ref().and_then(|m| {
        m.entities
            .iter()
            .find(|e| e.canonical_name.eq_ignore_ascii_case(&old_canon))
            .cloned()
    });
    let next_meta = matched_meta_entry.map(|mut entry| {
        let old_key = entry.canonical_name.clone();
        entry.canonical_name = new_name.to_owned();
        let mut meta = existing_meta.clone().unwrap_or_default();
        naive_upsert_entity_in_metadata(&mut meta, Some(&old_key), entry);
        meta
    });

    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::OpenEdit(
        old_canon,
    )));
    assert!(
        app.is_edit_entity_modal_open(),
        "OpenEdit must open the centered EditEntity modal"
    );
    // Modal exclusivity: even if editor focus and an autocomplete trigger arrive while the
    // centered EditEntity modal is open, `is_window_modal()` must block autocomplete and
    // preserve the active EditEntity modal.
    let focused_pane = app.inspect_ui_state().focused_pane.0;
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::Focused {
        pane_id: focused_pane,
    }));
    let _ = app.update(Message::Document(
        folio_ui::DocumentSignal::CitationTriggerChanged {
            pane_id: focused_pane,
            trigger: Some(folio_ui::app::AutocompleteTrigger::CharacterName {
                block_idx: 0,
                raw_range: 0..0,
                prefix: String::new(),
            }),
            caret_rect: folio_typo::Rect {
                x: 0.0,
                y: 0.0,
                width: 2.0,
                height: 16.0,
            },
        },
    ));
    assert!(
        app.active_autocomplete_snapshot().is_none(),
        "EditEntity modal must block autocomplete from opening"
    );
    assert!(
        app.is_edit_entity_modal_open(),
        "autocomplete signal must not clobber centered EditEntity modal"
    );
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged(new_name.to_owned()),
    ));
    if include_actions {
        for &blk_idx in &action_blocks {
            let tree_idx = model.logical_to_tree_block_idx(blk_idx);
            let _ = app.update(Message::EntitiesInspector(
                EntitiesInspectorAction::ToggleProseMention(tree_idx),
            ));
        }
    }
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::SaveEntity));
    assert!(
        !app.is_edit_entity_modal_open(),
        "SaveEntity must close the centered EditEntity modal"
    );

    apply_logical_replacements_to_model(model, replacements, next_meta);
}

fn apply_logical_replacements_to_model(
    model: &mut ReferenceUiModel,
    logical_repls: Vec<(usize, std::ops::Range<usize>, String)>,
    next_meta: Option<DocumentMetadata>,
) {
    let doc_id = model.active_doc_id();
    let applied = model
        .active_doc_mut()
        .apply_text_replacements_and_upsert_metadata(&logical_repls, next_meta);
    for (uid, range, new_len) in applied {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, range, new_len);
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_drag_outline_section(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    section_seed: usize,
    target_seed: usize,
) {
    let blocks = &model.active_doc().blocks;
    if blocks.len() <= 1 {
        return;
    }
    let landmarks: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            (b.heading_level().is_some() || b.kind == BlockType::SceneHeading).then_some(i)
        })
        .collect();
    if landmarks.is_empty() {
        return;
    }
    let landmark_idx = landmarks[section_seed % landmarks.len()];
    let Some(range) = model.active_doc().outline_section_range(landmark_idx) else {
        return;
    };
    let target_gap = target_seed % (blocks.len() + 1);
    let tree_start = model.logical_to_tree_gap_idx(range.start);
    let tree_end = model.logical_to_tree_gap_idx(range.end);
    let tree_gap = model.logical_to_tree_gap_idx(target_gap);
    let _ = app.update(Message::MoveDocumentMapBlocks {
        range: tree_start..tree_end,
        target_gap: tree_gap,
    });
    assert!(app.active_autocomplete_snapshot().is_none());
    if model
        .active_doc_mut()
        .move_block_range(range, target_gap)
        .is_some()
    {
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn execute_set_search_block_scope(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    scope_seed: usize,
) {
    sub_driver.borrow_mut().settle_workers(app);
    let choices: &[SearchScopeChoice] = if model.active_doc().has_script_blocks() {
        &SearchScopeChoice::ALL_OPTIONS
    } else {
        &SearchScopeChoice::PROSE_OPTIONS
    };
    let mask = choices[scope_seed % choices.len()].mask();
    let _ = app.update(Message::SetSearchBlockScope(mask));
    if model.search.block_kind_mask != mask {
        model.search.block_kind_mask = mask;
        let doc_id = model.active_doc_id();
        let (full, _) = expected_reconciled_blocks_and_authors(model);
        model.search.sync_focus_on_blocks(doc_id, &full, Some(0));
    }
}

fn entity_entry_matches_speaker(entry: &folio_core::EntityEntry, speaker: &str) -> bool {
    let matches_str = |cand: &str| {
        if entry.case_sensitive {
            cand.trim() == speaker
        } else {
            cand.trim().eq_ignore_ascii_case(speaker)
        }
    };
    matches_str(&entry.canonical_name) || entry.aliases.iter().any(|a| matches_str(a))
}

fn naive_resolve_speaker_canonical_name(blocks: &[ModelBlock], speaker: &str) -> String {
    if let Some(entry) = blocks
        .iter()
        .filter_map(|blk| blk.metadata.as_ref())
        .flat_map(|meta| meta.entities.iter())
        .find(|entry| entity_entry_matches_speaker(entry, speaker))
    {
        return entry.canonical_name.clone();
    }
    for blk in blocks {
        if blk.kind == BlockType::Character {
            let (cue, _) = canonical_character_name(&blk.text);
            if cue.eq_ignore_ascii_case(speaker) {
                return cue;
            }
        }
        for tag in folio_core::parse_entity_tags(&blk.text) {
            if let Some(target) = blk.text.get(tag.target_range).map(str::trim)
                && target.eq_ignore_ascii_case(speaker)
            {
                return target.to_owned();
            }
        }
    }
    speaker.to_owned()
}

fn expected_speaker_at_model_block(blocks: &[ModelBlock], block_idx: usize) -> Option<String> {
    let char_idx = match blocks.get(block_idx)?.kind {
        BlockType::Character => Some(block_idx),
        BlockType::Parenthetical | BlockType::Dialogue => {
            let mut i = block_idx;
            let mut found = None;
            while i > 0 {
                i -= 1;
                match blocks[i].kind {
                    BlockType::Character => {
                        found = Some(i);
                        break;
                    }
                    BlockType::Parenthetical | BlockType::Dialogue => {}
                    _ => break,
                }
            }
            found
        }
        _ => None,
    }?;
    let (canon, _) = canonical_character_name(&blocks[char_idx].text);
    (!canon.is_empty()).then_some(canon)
}

fn execute_toggle_speaker_focus(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    block_seed: usize,
) {
    let active_filter = app.active_focus_filter();
    if !active_filter.is_none() && block_seed.is_multiple_of(3) {
        let _ = app.update(Message::ClearFocusFilter);
        assert!(
            app.active_focus_filter().is_none(),
            "ClearFocusFilter must clear ephemeral focus_filter"
        );
        return;
    }
    if !active_filter.is_none() && block_seed % 3 == 1 {
        let delta = if block_seed.is_multiple_of(2) { 1 } else { -1 };
        let _ = app.update(Message::StepFocusFilter(delta));
        assert_eq!(
            app.active_focus_filter(),
            active_filter,
            "StepFocusFilter must keep active focus_filter intact"
        );
        return;
    }

    let blocks = &model.active_doc().blocks;
    if blocks.is_empty() {
        return;
    }
    let dialogue_indices: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            matches!(
                b.kind,
                BlockType::Character | BlockType::Parenthetical | BlockType::Dialogue
            )
            .then_some(i)
        })
        .collect();
    let b_idx = if !dialogue_indices.is_empty() && !block_seed.is_multiple_of(5) {
        dialogue_indices[block_seed % dialogue_indices.len()]
    } else {
        block_seed % blocks.len()
    };

    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, 0), None);
    let expected = expected_speaker_at_model_block(blocks, b_idx);
    sub_driver.borrow_mut().settle_workers(app);
    let _ = app.update(Message::FocusEntityAtCaret);
    if let Some(canon) = expected {
        let resolved = naive_resolve_speaker_canonical_name(blocks, &canon);
        let expected_filter = FocusFilter::Entity {
            canonical_name: resolved,
        };
        assert_eq!(
            app.active_focus_filter(),
            expected_filter,
            "FocusEntityAtCaret on dialogue turn must activate EntityFocus for owning character"
        );
        assert!(
            naive_block_matches_focus_filter(blocks, b_idx, &expected_filter),
            "FocusEntityAtCaret on dialogue turn must match the caret block"
        );
    } else if app.active_focus_filter() != active_filter {
        assert!(
            naive_block_matches_focus_filter(blocks, b_idx, &app.active_focus_filter()),
            "FocusEntityAtCaret activating on non-dialogue block must match that block"
        );
    }
}

fn execute_edit_title_page(app: &mut FolioApp, model: &mut ReferenceUiModel, title_seed: usize) {
    let had_meta = model.active_doc().has_metadata_block();
    let seeded = (!had_meta).then(|| {
        model
            .active_doc()
            .infer_metadata(&model.settings.author, crate::fixtures::PBT_TODAY_YMD)
    });

    let _ = app.update(Message::OpenOrInsertDocumentMetadata);
    assert!(
        !app.shortcut_context().has_dismissable_overlay(),
        "OpenOrInsertDocumentMetadata must never open a modal overlay"
    );
    assert!(app.active_autocomplete_snapshot().is_none());

    if let Some(meta) = seeded {
        let _ = model.active_doc_mut().insert_metadata_block_at(0, meta);
        model.sync_search_after_context_change(model.search.focused_idx);
    }

    let (meta_idx, block_id, mut next) = app
        .active_doc_metadata_snapshot()
        .expect("OpenOrInsertDocumentMetadata must ensure a singleton DocumentMetadata block");
    let pane_id = app.workspace.focused_pane;

    let (title, credit, draft, contact) = match title_seed % 4 {
        0 => (
            "THE GLASS HARBOR",
            "Written by",
            "First Draft",
            "Literary Desk\ndesk@folio.example",
        ),
        1 => ("QUIET MACHINERY", "By", "Shooting Script", ""),
        2 => (
            "A STUDY IN COURIER",
            "Screenplay by",
            "Revised",
            "agent@folio.example",
        ),
        _ => ("", "", "", ""),
    };

    for (field, val) in [
        (DocumentMetadataField::Title, title),
        (DocumentMetadataField::Credit, credit),
        (DocumentMetadataField::Draft, draft),
    ] {
        let _ = app.update(Message::Metadata(MetadataAction::FieldChanged {
            pane_id,
            block_id,
            block_idx: meta_idx,
            field,
            value: val.to_owned(),
        }));
        next.set_field(field, val.to_owned());
        let _ = model.active_doc_mut().update_metadata_block(next.clone());
    }

    // Exercise multiline Contact via ContactAction (SelectAll + Paste / Backspace).
    let _ = app.update(Message::Metadata(MetadataAction::ContactAction {
        pane_id,
        block_id,
        block_idx: meta_idx,
        action: iced::widget::text_editor::Action::SelectAll,
    }));
    let contact_edit = if contact.is_empty() {
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Backspace)
    } else {
        iced::widget::text_editor::Action::Edit(iced::widget::text_editor::Edit::Paste(
            std::sync::Arc::new(contact.to_owned()),
        ))
    };
    let _ = app.update(Message::Metadata(MetadataAction::ContactAction {
        pane_id,
        block_id,
        block_idx: meta_idx,
        action: contact_edit,
    }));
    next.set_field(DocumentMetadataField::Contact, contact.to_owned());
    let _ = model.active_doc_mut().update_metadata_block(next);

    let (_, id_after, _) = app
        .active_doc_metadata_snapshot()
        .expect("DocumentMetadata block must remain present after editing");
    assert_eq!(
        id_after, block_id,
        "editing unified DocumentMetadata fields must preserve durable BlockId"
    );
}

#[derive(Clone, Copy)]
struct EditEntitySpec {
    target_seed: usize,
    new_name_seed: usize,
    category_idx: u8,
    alias_seed: Option<usize>,
    case_sensitive: bool,
    include_prose: bool,
}

fn category_for_idx(idx: u8) -> EntityCategory {
    match idx % 4 {
        0 => EntityCategory::Character,
        1 => EntityCategory::Location,
        2 => EntityCategory::Concept,
        _ => EntityCategory::Term,
    }
}

fn pick_inline_markdown_block(blocks: &[ModelBlock], seed: usize) -> Option<usize> {
    let candidates: Vec<usize> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let is_auto_upper = matches!(
                b.kind,
                BlockType::SceneHeading
                    | BlockType::Character
                    | BlockType::Transition
                    | BlockType::Shot
            );
            (b.supports_inline_markdown()
                && b.kind != BlockType::BibliographyEntry
                && !is_auto_upper)
                .then_some(i)
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    Some(candidates[seed % candidates.len()])
}

fn execute_insert_entity_tag(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    name_seed: usize,
    display_seed: Option<usize>,
) {
    if app.shortcut_context().has_dismissable_overlay() {
        return;
    }
    let Some(b_idx) = pick_inline_markdown_block(&model.active_doc().blocks, name_seed) else {
        return;
    };
    let name = ENTITY_NAMES[name_seed % ENTITY_NAMES.len()];
    let raw_tag = match display_seed {
        Some(ds) => format!("[[{name}|{}]]", ENTITY_DISPLAYS[ds % ENTITY_DISPLAYS.len()]),
        None => format!("[[{name}]]"),
    };
    let end_off = model.active_doc().blocks[b_idx].text.len();
    let snippet = if end_off == 0 {
        raw_tag
    } else {
        format!(" {raw_tag}")
    };

    let meta_before = app.active_doc_metadata_snapshot().map(|(_, _, m)| m);
    let pane_id = app.workspace.focused_pane.0;
    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id }));
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, end_off), None);
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id,
        event: DocumentImeEvent::Commit(snippet.clone()),
    }));

    // EF3: typing bare `[[Name]]` or `[[Name|Display]]` must NEVER create or mutate DocumentMetadata.
    assert_eq!(
        app.active_doc_metadata_snapshot().map(|(_, _, m)| m),
        meta_before,
        "EF3: inserting entity tag must never create or mutate DocumentMetadata"
    );

    let doc_id = model.active_doc_id();
    let applied = model
        .active_doc_mut()
        .apply_text_replacements(&[(b_idx, end_off..end_off, snippet)]);
    for (u, range, new_len) in applied {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, u, range, new_len);
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_create_entity_via_autocomplete(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    name_seed: usize,
    category_idx: u8,
) {
    if app.shortcut_context().has_dismissable_overlay() {
        return;
    }
    let Some(b_idx) = pick_inline_markdown_block(&model.active_doc().blocks, name_seed) else {
        return;
    };
    sub_driver.borrow_mut().settle_workers(app);
    let snap = app.services.entity_cache.snapshot();
    let name = ENTITY_NAMES
        .iter()
        .cycle()
        .skip(name_seed % ENTITY_NAMES.len())
        .take(ENTITY_NAMES.len())
        .find(|&&cand| snap.find_entity(cand).is_none())
        .map_or_else(
            || format!("FreshEntity{}", name_seed + snap.entities.len() + 1),
            |&s| s.to_owned(),
        );

    let end_off = model.active_doc().blocks[b_idx].text.len();
    let prefix = if end_off == 0 {
        format!("[[{name}")
    } else {
        format!(" [[{name}")
    };
    let tag_start = if end_off == 0 { 0 } else { end_off + 1 };
    let raw_range = tag_start..(end_off + prefix.len());

    let pane_id = app.workspace.focused_pane.0;
    let _ = app.update(Message::Document(DocumentSignal::Focused { pane_id }));
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, end_off), None);
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id,
        event: DocumentImeEvent::Commit(prefix.clone()),
    }));

    let doc_id = model.active_doc_id();
    let applied = model
        .active_doc_mut()
        .apply_text_replacements(&[(b_idx, end_off..end_off, prefix)]);
    for (u, range, new_len) in applied {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, u, range, new_len);
    }

    let _ = app.update(Message::Document(DocumentSignal::CitationTriggerChanged {
        pane_id,
        trigger: Some(AutocompleteTrigger::Entity {
            block_idx: tree_idx,
            raw_range: raw_range.clone(),
            query: name.clone(),
        }),
        caret_rect: folio_typo::Rect {
            x: 100.0,
            y: 40.0,
            width: 2.0,
            height: 18.0,
        },
    }));
    let Some(auto_snap) = app.active_autocomplete_snapshot() else {
        model.sync_search_after_context_change(model.search.focused_idx);
        return;
    };
    let replacement = format!("[[{name}]]");
    let Some(create_base) = auto_snap.1.iter().position(|k| k == &replacement) else {
        let _ = app.update(Message::Document(DocumentSignal::CloseAutocomplete { pane_id }));
        model.sync_search_after_context_change(model.search.focused_idx);
        return;
    };
    let row_idx = create_base + usize::from(category_idx % 4);
    if row_idx >= auto_snap.1.len() {
        let _ = app.update(Message::Document(DocumentSignal::CloseAutocomplete { pane_id }));
        model.sync_search_after_context_change(model.search.focused_idx);
        return;
    }

    let meta_before = app.active_doc_metadata_snapshot().map(|(_, _, m)| m);
    let _ = app.update(Message::AcceptAutocompleteIndex(row_idx));
    let cat = category_for_idx(category_idx);

    let next_meta = if cat == EntityCategory::Character {
        // EF3: accepting default Character creation must never mutate DocumentMetadata.
        assert_eq!(
            app.active_doc_metadata_snapshot().map(|(_, _, m)| m),
            meta_before,
            "EF3: Character autocomplete creation must not create or mutate DocumentMetadata"
        );
        None
    } else {
        let mut meta = meta_before.unwrap_or_default();
        naive_upsert_entity_in_metadata(
            &mut meta,
            None,
            EntityEntry {
                canonical_name: name,
                category: cat,
                aliases: Vec::new(),
                case_sensitive: false,
            },
        );
        Some(meta)
    };

    let applied = model
        .active_doc_mut()
        .apply_text_replacements_and_upsert_metadata(&[(b_idx, raw_range, replacement)], next_meta);
    for (u, range, new_len) in applied {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, u, range, new_len);
    }
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_edit_or_add_entity(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    sub_driver: &RefCell<IcedSubscriptionDriver<'_>>,
    spec: EditEntitySpec,
) {
    sub_driver.borrow_mut().settle_workers(app);
    let entity_snap = app.services.entity_cache.snapshot();
    let Some(active_doc_id) = app.inspect_ui_state().active_doc_id else {
        return;
    };
    let doc_snap = app.documents[&active_doc_id].doc.snapshot();
    let is_add = entity_snap.entities.is_empty() || spec.target_seed.is_multiple_of(3);
    let old_canon = (!is_add).then(|| {
        entity_snap.entities[spec.target_seed % entity_snap.entities.len()]
            .canonical_name
            .clone()
    });
    let new_name = ENTITY_NAMES[spec.new_name_seed % ENTITY_NAMES.len()];
    let category = category_for_idx(spec.category_idx);
    let alias_csv = spec
        .alias_seed
        .map_or("", |s| ENTITY_ALIASES[s % ENTITY_ALIASES.len()]);
    let aliases: Vec<String> = if alias_csv.is_empty()
        || alias_csv.eq_ignore_ascii_case(new_name)
    {
        Vec::new()
    } else {
        vec![alias_csv.to_owned()]
    };

    let model_blocks = &model.active_doc().blocks;
    let prose_blocks: BTreeSet<usize> = old_canon
        .as_deref()
        .map(|old| {
            naive_find_entity_prose_mentions(model_blocks, old)
                .into_iter()
                .map(|(block_idx, _)| block_idx)
                .collect()
        })
        .unwrap_or_default();
    let selected_prose: HashSet<usize> = if spec.include_prose {
        prose_blocks.iter().copied().collect()
    } else {
        HashSet::new()
    };
    let is_rename = old_canon.as_deref().is_some_and(|old| old != new_name);
    let replacements = if let Some(ref old) = old_canon
        && is_rename
    {
        naive_plan_entity_rename(model_blocks, old, new_name, &selected_prose)
    } else {
        Vec::new()
    };

    // Snapshot any `[[old|Custom]]` tags before rename to assert EF4 display preservation.
    let custom_tags_before: Vec<(usize, String)> = old_canon
        .as_deref()
        .filter(|_| is_rename)
        .map(|old| {
            (0..doc_snap.block_count())
                .filter_map(|i| {
                    let blk = doc_snap.block(i);
                    if blk.transclusion_id.is_some()
                        || !naive_supports_inline(blk.data.block_type())
                    {
                        return None;
                    }
                    let raw = blk.data.editable_text();
                    let found = folio_core::parse_entity_tags(&raw).into_iter().find(|t| {
                        raw.get(t.target_range.clone())
                            .is_some_and(|tgt| tgt.eq_ignore_ascii_case(old))
                            && t.display_range != t.target_range
                    })?;
                    Some((i, raw[found.display_range].to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();

    let open_action = match &old_canon {
        Some(old) => EntitiesInspectorAction::OpenEdit(old.clone()),
        None => EntitiesInspectorAction::OpenAdd,
    };
    let _ = app.update(Message::EntitiesInspector(open_action));
    assert!(
        app.is_edit_entity_modal_open(),
        "OpenAdd/OpenEdit must open ActiveOverlay::EditEntity"
    );
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::NameChanged(new_name.to_owned()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::CategoryChanged(category),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::AliasesChanged(alias_csv.to_owned()),
    ));
    let _ = app.update(Message::EntitiesInspector(
        EntitiesInspectorAction::CaseSensitiveToggled(spec.case_sensitive),
    ));
    if spec.include_prose {
        for &blk_idx in &prose_blocks {
            let tree_idx = model.logical_to_tree_block_idx(blk_idx);
            let _ = app.update(Message::EntitiesInspector(
                EntitiesInspectorAction::ToggleProseMention(tree_idx),
            ));
        }
    }
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::SaveEntity));
    assert!(
        !app.is_edit_entity_modal_open(),
        "SaveEntity must close ActiveOverlay::EditEntity"
    );

    let existing_meta = model.active_doc().metadata_snapshot().map(|(_, m)| m);
    let had_meta_entry = existing_meta.as_ref().is_some_and(|m| {
        old_canon.as_deref().is_some_and(|old| {
            m.entities
                .iter()
                .any(|e| e.canonical_name.eq_ignore_ascii_case(old))
        })
    });
    let needs_metadata = old_canon.is_none()
        || had_meta_entry
        || category != EntityCategory::Character
        || !aliases.is_empty()
        || spec.case_sensitive;
    let next_meta = needs_metadata.then(|| {
        let mut meta = existing_meta.clone().unwrap_or_default();
        naive_upsert_entity_in_metadata(
            &mut meta,
            old_canon.as_deref(),
            EntityEntry {
                canonical_name: new_name.to_owned(),
                category,
                aliases,
                case_sensitive: spec.case_sensitive,
            },
        );
        meta
    });

    // EF4: verify every `[[old|Custom]]` block updated target to `new_name` while preserving `Custom`.
    if !custom_tags_before.is_empty() {
        let shifted = usize::from(existing_meta.is_none() && next_meta.is_some());
        let after_snap = app.documents[&active_doc_id].doc.snapshot();
        for (old_idx, display) in custom_tags_before {
            let raw_after = after_snap.block(old_idx + shifted).data.editable_text();
            let expected_tag = format!("[[{new_name}|{display}]]");
            assert!(
                raw_after.contains(&expected_tag),
                "EF4: Semantic Rename must preserve Custom display `{expected_tag}` in `{raw_after}`"
            );
        }
    }

    apply_logical_replacements_to_model(model, replacements, next_meta);
}

#[derive(Clone)]
struct NaiveEntitySpec {
    canonical_name: String,
    category: EntityCategory,
    aliases: Vec<String>,
    case_sensitive: bool,
}

fn naive_entity_key(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn naive_upper_words(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

fn naive_supports_inline(kind: BlockType) -> bool {
    !matches!(
        kind,
        BlockType::Code
            | BlockType::Latex
            | BlockType::Divider
            | BlockType::DocumentMetadata
            | BlockType::Image
            | BlockType::Video
            | BlockType::Table
            | BlockType::BibliographyEntry
    )
}

fn naive_scene_loc_and_range(raw: &str) -> Option<(String, std::ops::Range<usize>)> {
    const INTROS: &[&str] = &[
        "INT./EXT.",
        "EXT./INT.",
        "INT/EXT.",
        "EXT/INT.",
        "INT./EXT",
        "EXT./INT",
        "INT/EXT",
        "EXT/INT",
        "I/E.",
        "I/E",
        "INT.",
        "EXT.",
        "INT",
        "EXT",
    ];
    let lead = raw.len() - raw.trim_start().len();
    let trimmed = &raw[lead..];
    if trimmed.is_empty() {
        return None;
    }
    let mut rem_start = lead;
    for prefix in INTROS {
        if let Some(head) = trimmed.get(..prefix.len())
            && head.eq_ignore_ascii_case(prefix)
        {
            let rest = &trimmed[prefix.len()..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                let rest_trimmed = rest.trim_start();
                let off = rest_trimmed.as_ptr() as usize - trimmed.as_ptr() as usize;
                rem_start = lead + off;
                break;
            }
        }
    }
    let remainder = &raw[rem_start..];
    let cut = [" - ", " \u{2013} ", " \u{2014} "]
        .iter()
        .filter_map(|sep| remainder.rfind(sep))
        .max()
        .unwrap_or(remainder.len());
    let loc_slice = &remainder[..cut];
    let loc_lead = loc_slice.len() - loc_slice.trim_start().len();
    let loc_trimmed = loc_slice.trim();
    if loc_trimmed.is_empty() {
        return None;
    }
    let start = rem_start + loc_lead;
    Some((naive_upper_words(loc_trimmed), start..(start + loc_trimmed.len())))
}

fn push_implicit_entity(
    exact_keys: &mut Vec<String>,
    ci_keys: &mut Vec<String>,
    specs: &mut Vec<NaiveEntitySpec>,
    name: String,
    category: EntityCategory,
) {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return;
    }
    let key = naive_entity_key(trimmed);
    if !exact_keys.iter().any(|k| k == trimmed) && !ci_keys.contains(&key) {
        exact_keys.push(trimmed.to_owned());
        ci_keys.push(key);
        specs.push(NaiveEntitySpec {
            canonical_name: trimmed.to_owned(),
            category,
            aliases: Vec::new(),
            case_sensitive: false,
        });
    }
}

fn naive_find_entity_idx(specs: &[NaiveEntitySpec], name: &str) -> Option<usize> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = specs.iter().position(|s| s.canonical_name == trimmed) {
        return Some(exact);
    }
    let key = naive_entity_key(trimmed);
    specs
        .iter()
        .position(|s| !s.case_sensitive && naive_entity_key(&s.canonical_name) == key)
}

fn register_entity_keys(
    exact_keys: &mut Vec<String>,
    ci_keys: &mut Vec<String>,
    term: &str,
    case_sensitive: bool,
) {
    if !exact_keys.iter().any(|k| k == term) {
        exact_keys.push(term.to_owned());
    }
    if !case_sensitive {
        let key = naive_entity_key(term);
        if !ci_keys.contains(&key) {
            ci_keys.push(key);
        }
    }
}

fn collect_inline_tag_entities(
    blocks: &[ModelBlock],
    exact_keys: &mut Vec<String>,
    ci_keys: &mut Vec<String>,
    specs: &mut Vec<NaiveEntitySpec>,
) {
    for blk in blocks {
        if !naive_supports_inline(blk.kind) {
            continue;
        }
        for tag in folio_core::parse_entity_tags(&blk.text) {
            if let Some(tgt) = blk.text.get(tag.target_range).map(str::trim) {
                push_implicit_entity(
                    exact_keys,
                    ci_keys,
                    specs,
                    tgt.to_owned(),
                    EntityCategory::Character,
                );
            }
        }
    }
}

fn naive_collect_entities(blocks: &[ModelBlock]) -> Vec<NaiveEntitySpec> {
    let mut specs: Vec<NaiveEntitySpec> = Vec::new();
    let mut exact_keys: Vec<String> = Vec::new();
    let mut ci_keys: Vec<String> = Vec::new();
    if let Some(meta) = blocks.iter().find_map(|b| b.metadata.as_ref()) {
        for e in &meta.entities {
            let name = e.canonical_name.trim();
            if name.is_empty() {
                continue;
            }
            let key = naive_entity_key(name);
            let dup = exact_keys.iter().any(|k| k == name)
                || (!e.case_sensitive && ci_keys.contains(&key));
            if dup {
                continue;
            }
            register_entity_keys(&mut exact_keys, &mut ci_keys, name, e.case_sensitive);
            let aliases: Vec<String> = e
                .aliases
                .iter()
                .map(|a| a.trim().to_owned())
                .filter(|a| !a.is_empty())
                .collect();
            for alias in &aliases {
                register_entity_keys(&mut exact_keys, &mut ci_keys, alias, e.case_sensitive);
            }
            specs.push(NaiveEntitySpec {
                canonical_name: name.to_owned(),
                category: e.category,
                aliases,
                case_sensitive: e.case_sensitive,
            });
        }
    }
    let explicit_count = specs.len();
    // Pass 1: inline `[[Target]]` tags preserve mixed-case spelling before uppercase cues.
    collect_inline_tag_entities(blocks, &mut exact_keys, &mut ci_keys, &mut specs);
    // Pass 2: screenplay Character and SceneHeading cues infer structural category order-independently.
    let mut has_char_cue = vec![false; specs.len()];
    let mut has_loc_cue = vec![false; specs.len()];
    for blk in blocks {
        if blk.kind == BlockType::Character {
            let (canon, _) = canonical_character_name(&blk.text);
            push_implicit_entity(
                &mut exact_keys,
                &mut ci_keys,
                &mut specs,
                canon.clone(),
                EntityCategory::Character,
            );
            has_char_cue.resize(specs.len(), false);
            has_loc_cue.resize(specs.len(), false);
            if let Some(idx) = naive_find_entity_idx(&specs, &canon) {
                has_char_cue[idx] = true;
            }
        } else if blk.kind == BlockType::SceneHeading
            && let Some((loc, _)) = naive_scene_loc_and_range(&blk.text)
        {
            push_implicit_entity(
                &mut exact_keys,
                &mut ci_keys,
                &mut specs,
                loc.clone(),
                EntityCategory::Location,
            );
            has_char_cue.resize(specs.len(), false);
            has_loc_cue.resize(specs.len(), false);
            if let Some(idx) = naive_find_entity_idx(&specs, &loc) {
                has_loc_cue[idx] = true;
            }
        }
    }
    for (idx, spec) in specs.iter_mut().enumerate().skip(explicit_count) {
        spec.category = if has_char_cue[idx] {
            EntityCategory::Character
        } else if has_loc_cue[idx] {
            EntityCategory::Location
        } else {
            EntityCategory::Character
        };
    }
    specs
}

fn naive_is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn naive_term_matches_at(text: &str, start: usize, term: &str, case_sensitive: bool) -> Option<usize> {
    let tail = text.get(start..)?;
    if case_sensitive {
        tail.starts_with(term).then_some(start + term.len())
    } else {
        let mut t_chars = tail.char_indices();
        let mut p_chars = term.chars();
        let mut end_rel = 0usize;
        loop {
            match (p_chars.next(), t_chars.next()) {
                (None, _) => return Some(start + end_rel),
                (Some(_), None) => return None,
                (Some(pc), Some((idx, tc))) => {
                    if pc.to_lowercase().ne(tc.to_lowercase()) {
                        return None;
                    }
                    end_rel = idx + tc.len_utf8();
                }
            }
        }
    }
}

fn naive_scan_block_prose_hits(
    text: &str,
    specs: &[NaiveEntitySpec],
) -> Vec<(usize, std::ops::Range<usize>)> {
    let skip: Vec<std::ops::Range<usize>> = folio_core::parse_entity_tags(text)
        .into_iter()
        .map(|t| t.raw_range)
        .collect();
    let mut hits = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        if let Some(sk) = skip.iter().find(|r| pos >= r.start && pos < r.end) {
            pos = sk.end;
            continue;
        }
        let mut best: Option<(usize, usize)> = None; // (end, spec_idx)
        for (spec_idx, spec) in specs.iter().enumerate() {
            let terms = std::iter::once(spec.canonical_name.as_str())
                .chain(spec.aliases.iter().map(String::as_str));
            for term in terms {
                if term.is_empty() {
                    continue;
                }
                let Some(end) = naive_term_matches_at(text, pos, term, spec.case_sensitive) else {
                    continue;
                };
                if skip.iter().any(|r| pos < r.end && r.start < end) {
                    continue;
                }
                let first_w = term.chars().next().is_some_and(naive_is_word_char);
                let last_w = term.chars().next_back().is_some_and(naive_is_word_char);
                let left_ok = !first_w
                    || text[..pos]
                        .chars()
                        .next_back()
                        .is_none_or(|c| !naive_is_word_char(c));
                let right_ok = !last_w
                    || text[end..]
                        .chars()
                        .next()
                        .is_none_or(|c| !naive_is_word_char(c));
                if left_ok && right_ok && best.is_none_or(|(best_end, _)| end > best_end) {
                    best = Some((end, spec_idx));
                }
            }
        }
        if let Some((end, spec_idx)) = best {
            hits.push((spec_idx, pos..end));
            pos = end;
        } else {
            pos += text[pos..].chars().next().map_or(1, char::len_utf8);
        }
    }
    hits
}

fn naive_find_entity_prose_mentions(
    blocks: &[ModelBlock],
    entity_name: &str,
) -> Vec<(usize, std::ops::Range<usize>)> {
    let specs = naive_collect_entities(blocks);
    let Some(target_idx) = naive_find_entity_idx(&specs, entity_name) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (block_idx, blk) in blocks.iter().enumerate() {
        if !naive_supports_inline(blk.kind)
            || matches!(blk.kind, BlockType::Character | BlockType::SceneHeading)
            || blk.text.is_empty()
        {
            continue;
        }
        for (spec_idx, range) in naive_scan_block_prose_hits(&blk.text, &specs) {
            if spec_idx == target_idx {
                out.push((block_idx, range));
            }
        }
    }
    out
}

fn naive_adapt_prose_case(matched: &str, new_name: &str) -> String {
    let has_mixed =
        new_name.chars().any(char::is_uppercase) && new_name.chars().any(char::is_lowercase);
    let alpha_count = matched.chars().filter(|c| c.is_alphabetic()).count();
    let all_upper =
        alpha_count >= 2 && matched.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase);
    if has_mixed {
        return if all_upper {
            new_name.to_uppercase()
        } else {
            new_name.to_owned()
        };
    }
    if all_upper {
        return new_name.to_uppercase();
    }
    if matched.chars().filter(|c| c.is_alphabetic()).all(char::is_lowercase) {
        return new_name.to_lowercase();
    }
    // Title-case / capitalized word adaptation.
    let lower = new_name.to_lowercase();
    let mut chars = lower.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn naive_plan_entity_rename(
    blocks: &[ModelBlock],
    old_canon: &str,
    new_name: &str,
    included_prose_blocks: &HashSet<usize>,
) -> Vec<(usize, std::ops::Range<usize>, String)> {
    let trimmed_old = old_canon.trim();
    let trimmed_new = new_name.trim();
    if trimmed_old.is_empty() || trimmed_new.is_empty() {
        return Vec::new();
    }
    let new_upper = naive_upper_words(trimmed_new);
    if new_upper.is_empty() {
        return Vec::new();
    }
    let specs = naive_collect_entities(blocks);
    let matched_spec = naive_find_entity_idx(&specs, trimmed_old).map(|idx| &specs[idx]);
    let effective_old = matched_spec.map_or(trimmed_old, |s| s.canonical_name.as_str());
    let case_sensitive = matched_spec.is_some_and(|s| s.case_sensitive);
    let category = matched_spec.map_or(EntityCategory::Character, |s| s.category);
    let (old_char_canon, _) = canonical_character_name(effective_old);
    let old_loc_upper = naive_upper_words(effective_old);

    let mut replacements: Vec<(usize, std::ops::Range<usize>, String)> = Vec::new();
    for (block_idx, blk) in blocks.iter().enumerate() {
        if !naive_supports_inline(blk.kind) {
            continue;
        }
        if blk.kind == BlockType::Character && category == EntityCategory::Character {
            let (canon, _) = canonical_character_name(&blk.text);
            let prefix_end = blk.text.find('(').unwrap_or(blk.text.len());
            let prefix = &blk.text[..prefix_end];
            let s = prefix.len() - prefix.trim_start().len();
            let e = prefix.trim_end().len();
            if canon == old_char_canon && s < e {
                replacements.push((block_idx, s..e, new_upper.clone()));
            }
        } else if blk.kind == BlockType::SceneHeading
            && category == EntityCategory::Location
            && let Some((loc, range)) = naive_scene_loc_and_range(&blk.text)
            && loc == old_loc_upper
        {
            replacements.push((block_idx, range, new_upper.clone()));
        }
        for tag in folio_core::parse_entity_tags(&blk.text) {
            let target = &blk.text[tag.target_range.clone()];
            let tag_matches = if case_sensitive {
                target.trim() == effective_old.trim()
            } else {
                naive_entity_key(target) == naive_entity_key(effective_old)
            };
            if tag_matches {
                replacements.push((block_idx, tag.target_range, trimmed_new.to_owned()));
            }
        }
    }

    if !included_prose_blocks.is_empty() {
        for (block_idx, range) in naive_find_entity_prose_mentions(blocks, effective_old) {
            if included_prose_blocks.contains(&block_idx) {
                let matched = &blocks[block_idx].text[range.clone()];
                let repl = naive_adapt_prose_case(matched, trimmed_new);
                replacements.push((block_idx, range, repl));
            }
        }
    }

    replacements.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.start.cmp(&a.1.start)));
    replacements.dedup_by(|a, b| a.0 == b.0 && a.1 == b.1);
    replacements
}

fn naive_upsert_entity_in_metadata(
    meta: &mut DocumentMetadata,
    old_name: Option<&str>,
    mut entry: EntityEntry,
) {
    entry.canonical_name = entry.canonical_name.trim().to_owned();
    if entry.canonical_name.is_empty() {
        return;
    }
    entry.aliases = entry
        .aliases
        .into_iter()
        .map(|a| a.trim().to_owned())
        .filter(|a| !a.is_empty() && a != &entry.canonical_name)
        .collect();
    let match_key = naive_entity_key(old_name.unwrap_or(&entry.canonical_name));
    if let Some(existing) = meta
        .entities
        .iter_mut()
        .find(|e| naive_entity_key(&e.canonical_name) == match_key)
    {
        *existing = entry;
    } else {
        meta.entities.push(entry);
    }
}

fn naive_block_matches_focus_filter(
    blocks: &[ModelBlock],
    block_idx: usize,
    filter: &FocusFilter,
) -> bool {
    let Some(blk) = blocks.get(block_idx) else {
        return false;
    };
    match filter {
        FocusFilter::None => true,
        FocusFilter::Flags(flags) => blk.annotations.flags().intersects(*flags),
        FocusFilter::Entity { canonical_name } => {
            let specs = naive_collect_entities(blocks);
            let target_key = naive_entity_key(canonical_name);
            let case_sensitive = specs
                .iter()
                .find(|s| naive_entity_key(&s.canonical_name) == target_key)
                .is_some_and(|s| s.case_sensitive);
            // 1. Owning speaker turn (`Character` / `Parenthetical` / `Dialogue`).
            if let Some(speaker) = expected_speaker_at_model_block(blocks, block_idx)
                && naive_entity_key(&speaker) == target_key
            {
                return true;
            }
            // 2. SceneHeading location match.
            if blk.kind == BlockType::SceneHeading
                && let Some((loc, _)) = naive_scene_loc_and_range(&blk.text)
                && naive_entity_key(&loc) == target_key
            {
                return true;
            }
            // 3. Inline [[Target]] / [[Target|Display]] entity tags.
            if naive_supports_inline(blk.kind)
                && folio_core::parse_entity_tags(&blk.text).into_iter().any(|t| {
                    let tgt = &blk.text[t.target_range];
                    if case_sensitive {
                        tgt.trim() == canonical_name.trim()
                    } else {
                        naive_entity_key(tgt) == target_key
                    }
                })
            {
                return true;
            }
            // 4. Plain-prose whole-word mentions of canonical name or aliases.
            naive_find_entity_prose_mentions(blocks, canonical_name)
                .iter()
                .any(|(b, _)| *b == block_idx)
        }
    }
}
