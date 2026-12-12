//! Layer 1 executor for composable screenwriting `UiAction`s:
//! `InsertScriptBlock`, `SmartTab`, `ToggleDualDialogue`, `AltLineCycle`, `RenameCharacter`,
//! `DragOutlineSection`, `SetSearchBlockScope`, `TogglePageBreaks`, `ToggleSpeakerFocus`,
//! and `EditTitlePage`.

use crate::actions::UiAction;
use crate::executor::sync_model_ignores_after_structural_change;
use crate::model::{ModelBlock, ReferenceUiModel};
use crate::oracles::expected_reconciled_blocks_and_authors;
use folio_core::{
    BlockFlags, BlockType, DocPos, DocumentMetadataField, Key, KeyStroke, Modifiers,
    ScriptElementKind,
    canonical_character_name, find_entity_prose_mentions, plan_entity_rename,
};
use folio_ui::FocusFilter;
use folio_ui::app::{
    EntitiesInspectorAction, FolioApp, Message, MetadataAction, SearchScopeChoice,
};
use std::collections::{BTreeSet, HashSet};

const RENAME_CANDIDATES: &[&str] = &["JONAH", "CLARA", "VICTOR", "SOPHIE", "ELIAS", "MARA"];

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
        } => execute_rename_character(app, model, old_seed, new_seed, include_actions),
        UiAction::DragOutlineSection {
            section_seed,
            target_seed,
        } => execute_drag_outline_section(app, model, section_seed, target_seed),
        UiAction::SetSearchBlockScope { scope_seed } => {
            execute_set_search_block_scope(app, model, scope_seed);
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
            execute_toggle_speaker_focus(app, model, block_seed);
        }
        UiAction::EditTitlePage { title_seed } => {
            execute_edit_title_page(app, model, title_seed);
        }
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
    let b_count = model.active_doc().blocks.len().max(1);
    let after_idx = text_seed % b_count;
    let bt = kind.block_type();
    let _ = app.update(Message::InsertBlockType(pane_id, after_idx, bt));
    model.record_block_type_usage(bt);
    let new_idx = model
        .active_doc_mut()
        .insert_block(after_idx, bt, "")
        .block;

    let text = script_text_for(kind, text_seed);
    if !text.is_empty() {
        let doc_id = model.active_doc_id();
        app.type_in_block_at(new_idx, 0, text);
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
    let cur_block = app.active_tab_cursor_and_mark().map(|(c, _)| c.block);

    let target_idx = cur_block
        .filter(|&i| blocks.get(i).is_some_and(is_smart_tab_eligible))
        .or_else(|| blocks.iter().position(is_smart_tab_eligible))
        .or_else(|| blocks.iter().position(ModelBlock::is_script_block));
    let Some(b_idx) = target_idx else {
        return;
    };

    // Position caret inside the target screenplay block (closes any open autocomplete so Tab
    // reaches `DocumentBuffer::smart_tab` rather than accepting a stale popup).
    app.set_active_cursor_and_mark(DocPos::new(b_idx, 0), None);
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
    let _ = app.update(Message::ToggleDualDialogue(b_idx));
    if let Some(char_idx) = model.active_doc_mut().toggle_dual_dialogue(b_idx) {
        let char_uid = model.active_doc().blocks[char_idx].uid;
        model.search.remove_ignores_for_uid(doc_id, char_uid);
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn alt_text_multiset(block: &ModelBlock) -> Vec<String> {
    let mut texts = vec![block.text.clone()];
    for c in block.annotations.comments() {
        if c.flags.contains(BlockFlags::ALT) {
            texts.push(c.text.to_string());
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

    if !has_alt || text_seed.is_multiple_of(3) {
        let _ = app.update(Message::AddAltLine(b_idx));
        assert!(
            model.active_doc_mut().add_alt(b_idx),
            "AddAltLine must succeed on text-bearing block {b_idx}"
        );
        if text_seed.is_multiple_of(2) {
            let suffix = ALT_SUFFIXES[text_seed % ALT_SUFFIXES.len()];
            let cur_len = model.active_doc().blocks[b_idx].text.len();
            app.type_in_block_at(b_idx, cur_len, suffix);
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
        block_idx: b_idx,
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
    old_seed: usize,
    new_seed: usize,
    include_actions: bool,
) {
    app.flush_background_workers_sync();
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

    let Some(active_doc_id) = app.inspect_ui_state().active_doc_id else {
        return;
    };
    let doc_snap = app.documents[&active_doc_id].doc.snapshot();
    let action_blocks: BTreeSet<usize> = find_entity_prose_mentions(&doc_snap, &old_canon)
        .into_iter()
        .map(|m| m.block_idx)
        .collect();
    let selected_actions: HashSet<usize> = if include_actions {
        action_blocks.iter().copied().collect()
    } else {
        HashSet::new()
    };
    let replacements = plan_entity_rename(&doc_snap, &old_canon, new_name, &selected_actions)
        .text_replacements;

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
            let _ = app.update(Message::EntitiesInspector(
                EntitiesInspectorAction::ToggleProseMention(blk_idx),
            ));
        }
    }
    let _ = app.update(Message::EntitiesInspector(EntitiesInspectorAction::SaveEntity));
    assert!(
        !app.is_edit_entity_modal_open(),
        "SaveEntity must close the centered EditEntity modal"
    );

    let doc_id = model.active_doc_id();
    let applied = model
        .active_doc_mut()
        .apply_text_replacements(&replacements);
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
    let _ = app.update(Message::MoveDocumentMapBlocks {
        range: range.clone(),
        target_gap,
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
    scope_seed: usize,
) {
    app.flush_background_workers_sync();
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

    app.set_active_cursor_and_mark(DocPos::new(b_idx, 0), None);
    let expected = expected_speaker_at_model_block(blocks, b_idx);
    let _ = app.update(Message::FocusEntityAtCaret);
    if let Some(canon) = expected {
        assert_eq!(
            app.active_focus_filter(),
            FocusFilter::Entity {
                canonical_name: canon
            },
            "FocusEntityAtCaret on dialogue turn must activate EntityFocus for owning character"
        );
    } else if app.active_focus_filter() != active_filter {
        let active_doc_id = app.inspect_ui_state().active_doc_id.expect("active doc");
        let doc_snap = app.documents[&active_doc_id].doc.snapshot();
        assert!(
            folio_ui::render_list::block_matches_focus_filter(
                &doc_snap,
                b_idx,
                &app.active_focus_filter()
            ),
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
        !app.shortcut_context().has_dismissable_overlay,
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
