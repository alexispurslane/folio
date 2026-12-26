//! Layer 1 executor for Spotlight Command Palette hotkeys, fuzzy query/navigation,
//! command execution (including disabled-command guards), and deterministic clock stepping.

use crate::actions::{PALETTE_QUERIES, UiAction};
use crate::executor::{
    live_any_user_selection, live_selection_search_seed,
    sync_model_ignores_after_block_snapshot_transition,
};
use crate::model::{ModelBlock, ReferenceUiModel};
use folio_core::{BlockType, KeymapMode};
use folio_ui::app::{
    FolioApp, LeftDrawer, Message, SearchPanelMode, SettingsTab, ShortcutDispatch,
    map_global_shortcut,
};
use folio_ui::{
    PALETTE_MAX_RESULTS, PaletteCommandId, PaletteContext, PaletteHotkey, PaletteMessage,
    PaletteNavKey, PanelTarget, ThemePreference,
};
use iced::{Event, keyboard};

pub fn execute_palette_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    action: &UiAction,
) {
    match action {
        UiAction::PaletteHotkey(hotkey) => execute_palette_hotkey(app, model, *hotkey),
        UiAction::PaletteQueryAndNav {
            query_idx,
            nav_delta,
        } => execute_palette_query_and_nav(app, *query_idx, *nav_delta),
        UiAction::PaletteRunCommand {
            cmd,
            via_search_submit,
        } => execute_palette_run_command(app, model, *cmd, *via_search_submit),
        UiAction::AdvancePaletteClockHours(hours) => {
            model.advance_palette_clock_hours(u64::from(*hours));
            app.set_palette_clock_secs(Some(model.palette_clock_secs));
        }
        _ => {}
    }
}

fn palette_hotkey_event(hotkey: PaletteHotkey, repeat: bool) -> Event {
    match hotkey {
        PaletteHotkey::CtrlShiftP => Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("p".into()),
            modified_key: keyboard::Key::Character("P".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyP),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::CTRL | keyboard::Modifiers::SHIFT,
            text: Some("\u{10}".into()),
            repeat,
        }),
        PaletteHotkey::AltX => Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Character("x".into()),
            modified_key: keyboard::Key::Character("x".into()),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyX),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::ALT,
            text: Some("x".into()),
            repeat,
        }),
    }
}

fn execute_palette_hotkey(
    app: &mut FolioApp,
    model: &ReferenceUiModel,
    hotkey: PaletteHotkey,
) {
    let was_open = app.is_command_palette_open();
    let active_for_mode = matches!(
        (hotkey, model.settings.keymap_mode),
        (PaletteHotkey::CtrlShiftP, KeymapMode::Cua)
            | (PaletteHotkey::AltX, KeymapMode::Emacs | KeymapMode::WordStar)
    );
    let ctx = app.shortcut_context();
    let repeat_ev = palette_hotkey_event(hotkey, true);
    let repeat_dispatch = map_global_shortcut(&repeat_ev, ctx);
    let ev = palette_hotkey_event(hotkey, false);
    let dispatch = map_global_shortcut(&ev, ctx);

    if active_for_mode && !ctx.is_blocking_modal() {
        assert!(
            matches!(repeat_dispatch, ShortcutDispatch::Suppress),
            "held repeat of active {hotkey:?} in {:?} mode must be suppressed",
            model.settings.keymap_mode
        );
        let ShortcutDispatch::Intercept(msg) = dispatch else {
            panic!(
                "active {hotkey:?} in {:?} mode must intercept synchronously via map_global_shortcut",
                model.settings.keymap_mode
            );
        };
        assert!(
            matches!(msg, Message::Palette(PaletteMessage::Hotkey(h)) if h == hotkey),
            "global shortcut mapper must route {hotkey:?} to PaletteMessage::Hotkey"
        );
        let _ = app.update(msg);
        assert_eq!(
            app.is_command_palette_open(),
            !was_open,
            "{hotkey:?} in {:?} mode must toggle Command Palette",
            model.settings.keymap_mode
        );
        if !was_open {
            let snap = app.inspect_ui_state();
            assert!(!snap.overlays.settings_open);
            assert!(!snap.overlays.file_menu_open);
            assert!(!app.is_kill_ring_picker_open());
            assert!(!app.is_citation_editor_open());
            assert!(app.active_autocomplete_snapshot().is_none());
            assert!(!app.is_editor_focused());
            let (query, selected, matches) = app
                .active_command_palette_snapshot()
                .expect("freshly opened palette snapshot");
            assert!(query.is_empty());
            assert_eq!(selected, 0);
            assert!(matches.len() <= PALETTE_MAX_RESULTS);
        }
    } else {
        assert!(
            matches!(dispatch, ShortcutDispatch::PassThrough),
            "{hotkey:?} in {:?} mode (blocking_modal={}) must pass through without intercepting",
            model.settings.keymap_mode,
            ctx.is_blocking_modal()
        );
        assert!(
            matches!(repeat_dispatch, ShortcutDispatch::PassThrough),
            "repeat of {hotkey:?} in {:?} mode (blocking_modal={}) must pass through",
            model.settings.keymap_mode,
            ctx.is_blocking_modal()
        );
        assert_eq!(
            app.is_command_palette_open(),
            was_open,
            "{hotkey:?} must be ignored in {:?} mode (blocking_modal={})",
            model.settings.keymap_mode,
            ctx.is_blocking_modal()
        );
    }
}

fn execute_palette_query_and_nav(app: &mut FolioApp, query_idx: usize, nav_delta: i8) {
    if !app.is_command_palette_open() {
        let _ = app.update(Message::Palette(PaletteMessage::Open));
    }
    let query = PALETTE_QUERIES[query_idx % PALETTE_QUERIES.len()];
    let _ = app.update(Message::Palette(PaletteMessage::QueryChanged(
        query.to_owned(),
    )));
    let (live_query, mut expected_sel, matches) = app
        .active_command_palette_snapshot()
        .expect("palette open after query");
    assert_eq!(live_query, query);
    assert_eq!(expected_sel, 0, "typing a new query must reset selection to 0");
    assert!(matches.len() <= PALETTE_MAX_RESULTS);

    let count = matches.len();
    let nav_key = if nav_delta < 0 {
        PaletteNavKey::Up
    } else {
        PaletteNavKey::Down
    };
    for _ in 0..nav_delta.unsigned_abs() {
        let _ = app.update(Message::Palette(PaletteMessage::Nav(nav_key)));
        if count > 0 {
            expected_sel = match nav_key {
                PaletteNavKey::Up => {
                    if expected_sel == 0 {
                        count - 1
                    } else {
                        expected_sel - 1
                    }
                }
                PaletteNavKey::Down => (expected_sel + 1) % count,
                PaletteNavKey::Cancel => 0,
            };
        }
        let (_, actual_sel, _) = app
            .active_command_palette_snapshot()
            .expect("palette remains open during arrow navigation");
        assert_eq!(actual_sel, expected_sel);
    }
}

/// Independently determines whether `cmd` should be unavailable based on `model` and live cursor/selection state.
pub fn expected_unavailable(
    cmd: PaletteCommandId,
    model: &ReferenceUiModel,
    ctx: &PaletteContext,
) -> bool {
    match cmd {
        PaletteCommandId::Cut | PaletteCommandId::Copy => !ctx.has_selection,
        PaletteCommandId::BrowseKillRing => ctx.kill_ring_len == 0,
        PaletteCommandId::Undo => !model.active_doc().can_undo(),
        PaletteCommandId::Redo => !model.active_doc().can_redo(),
        PaletteCommandId::ClearRecentFiles => model.settings.recent_files.is_empty(),
        PaletteCommandId::ClosePane
        | PaletteCommandId::KeepOnlyPane
        | PaletteCommandId::FocusNextPane => model.layout.leaf_count() <= 1,
        PaletteCommandId::NextTab => model.focused_pane_tab_count() <= 1,
        PaletteCommandId::InsertDocumentMetadata
        | PaletteCommandId::TurnIntoDocumentMetadata => model.active_doc().has_metadata_block(),
        PaletteCommandId::SplitPaneRight | PaletteCommandId::SplitPaneBelow => {
            ctx.pane_split_policy == folio_ui::command_palette::PaneSplitPolicy::DisabledOnPhone
        }
        PaletteCommandId::PublishStandardSite => !model.is_publish_available(),
        _ => false,
    }
}

struct PreRunGuard {
    active_block: usize,
    before_blocks: Vec<ModelBlock>,
    cut_sel: Option<std::ops::Range<folio_core::DocPos>>,
    search_seed: Option<String>,
}

fn prepare_pre_run_guard(
    app: &FolioApp,
    model: &ReferenceUiModel,
    cmd: PaletteCommandId,
    ctx: &PaletteContext,
    is_unavailable: bool,
) -> Option<PreRunGuard> {
    let logical_active = model.tree_to_logical_block_idx(ctx.active_block);
    if (is_block_structure_cmd(cmd)
        || matches!(cmd, PaletteCommandId::Undo | PaletteCommandId::Redo))
        && logical_active.is_none()
    {
        return None;
    }
    let cut_sel = if cmd == PaletteCommandId::Cut && !is_unavailable {
        let (_, sel) = live_any_user_selection(app, model)?;
        let blocks = &model.active_doc().blocks;
        if !blocks[sel.start.block].is_text_editable()
            || !blocks[sel.end.block].is_text_editable()
            || !((sel.start.block + 1)..sel.end.block).all(|i| blocks[i].kind == BlockType::Text)
        {
            return None;
        }
        Some(sel)
    } else {
        None
    };
    let search_seed = if matches!(
        cmd,
        PaletteCommandId::ToggleSearch | PaletteCommandId::ToggleReplace
    ) {
        live_selection_search_seed(app, model)
    } else {
        None
    };
    Some(PreRunGuard {
        active_block: logical_active.unwrap_or(ctx.active_block),
        before_blocks: model.active_doc().blocks.clone(),
        cut_sel,
        search_seed,
    })
}

fn is_block_structure_cmd(cmd: PaletteCommandId) -> bool {
    matches!(
        cmd,
        PaletteCommandId::DuplicateBlock
            | PaletteCommandId::DeleteBlock
            | PaletteCommandId::TurnIntoText
            | PaletteCommandId::TurnIntoHeading1
            | PaletteCommandId::TurnIntoHeading2
            | PaletteCommandId::TurnIntoQuote
            | PaletteCommandId::TurnIntoCalloutNote
            | PaletteCommandId::TurnIntoCalloutTip
            | PaletteCommandId::TurnIntoCalloutImportant
            | PaletteCommandId::TurnIntoCalloutWarning
            | PaletteCommandId::TurnIntoCalloutCaution
            | PaletteCommandId::ToggleTodoFlag
            | PaletteCommandId::TurnIntoBullet
            | PaletteCommandId::InsertHorizontalRule
    )
}

fn execute_palette_run_command(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    cmd: PaletteCommandId,
    via_search_submit: bool,
) {
    if !app.is_command_palette_open() {
        let _ = app.update(Message::Palette(PaletteMessage::Open));
    }
    let ctx_before = app.command_palette_context_snapshot();
    let is_unavailable = expected_unavailable(cmd, model, &ctx_before);
    let Some(guard) = prepare_pre_run_guard(app, model, cmd, &ctx_before, is_unavailable) else {
        return;
    };

    let usage_before = app.command_palette_usage_snapshot();
    if via_search_submit {
        dispatch_command_via_search_submit(app, cmd);
    } else {
        let _ = app.update(Message::Palette(PaletteMessage::Execute(cmd)));
    }

    if is_unavailable {
        assert!(
            app.is_command_palette_open(),
            "attempting unavailable palette command {cmd:?} must leave Command Palette open"
        );
        assert_eq!(
            app.command_palette_usage_snapshot(),
            usage_before,
            "attempting unavailable palette command {cmd:?} must not record frecency usage"
        );
        return;
    }

    assert!(
        !app.is_command_palette_open(),
        "executing runnable palette command {cmd:?} must close Command Palette"
    );
    model.record_palette_usage(cmd);
    apply_palette_command_to_model(app, model, cmd, &guard);
}

fn dispatch_command_via_search_submit(app: &mut FolioApp, cmd: PaletteCommandId) {
    let label = cmd.spec().label.to_owned();
    let _ = app.update(Message::Palette(PaletteMessage::QueryChanged(label)));
    let (_, _, matches) = app
        .active_command_palette_snapshot()
        .expect("palette open before submit");
    let pos = matches.iter().position(|m| m.spec.id == cmd);
    assert!(
        pos.is_some(),
        "searching exact label {:?} must surface {cmd:?} in top {PALETTE_MAX_RESULTS} rows (got {:?})",
        cmd.spec().label,
        matches.iter().map(|m| m.spec.id).collect::<Vec<_>>()
    );
    for _ in 0..pos.unwrap_or(0) {
        let _ = app.update(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
    }
    let _ = app.update(Message::Palette(PaletteMessage::Submit));
}

fn apply_palette_command_to_model(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    cmd: PaletteCommandId,
    guard: &PreRunGuard,
) {
    if apply_panel_or_workspace_to_model(app, model, cmd, guard)
        || apply_settings_or_view_to_model(app, model, cmd)
    {
        return;
    }
    apply_edit_or_block_to_model(model, cmd, guard);
}

fn apply_panel_or_workspace_to_model(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    cmd: PaletteCommandId,
    guard: &PreRunGuard,
) -> bool {
    match cmd {
        PaletteCommandId::ToggleWorkbench => model.toggle_workbench(),
        PaletteCommandId::ToggleOutline => model.toggle_palette_panel(PanelTarget::Outline),
        PaletteCommandId::ToggleSearch => {
            apply_palette_search_toggle(model, SearchPanelMode::Find, guard.search_seed.as_deref());
        }
        PaletteCommandId::ToggleReplace => {
            apply_palette_search_toggle(
                model,
                SearchPanelMode::Replace,
                guard.search_seed.as_deref(),
            );
        }
        PaletteCommandId::ToggleSpelling => model.toggle_palette_panel(PanelTarget::Spelling),
        PaletteCommandId::ToggleCitations => model.toggle_palette_panel(PanelTarget::Citations),
        PaletteCommandId::ToggleLibrary => model.toggle_palette_panel(PanelTarget::Library),
        PaletteCommandId::ToggleBookmarks => model.toggle_palette_panel(PanelTarget::Bookmarks),
        PaletteCommandId::ToggleHistory => model.toggle_palette_panel(PanelTarget::History),
        PaletteCommandId::NewTab => model.new_tab(),
        PaletteCommandId::SplitPaneRight => model.split_focused_keyboard(true),
        PaletteCommandId::SplitPaneBelow => model.split_focused_keyboard(false),
        PaletteCommandId::ClosePane => crate::executor::finish_pane_close_discard(
            app,
            model,
            crate::executor::PaneCloseKind::ClosePane,
        ),
        PaletteCommandId::KeepOnlyPane => crate::executor::finish_pane_close_discard(
            app,
            model,
            crate::executor::PaneCloseKind::KeepOnlyPane,
        ),
        PaletteCommandId::FocusNextPane => model.focus_next_pane(),
        PaletteCommandId::NextTab => model.next_tab_in_focused_pane(),
        PaletteCommandId::CloseTab => crate::executor::finish_active_tab_close_discard(app, model),
        _ => return false,
    }
    true
}

fn apply_palette_search_toggle(
    model: &mut ReferenceUiModel,
    mode: SearchPanelMode,
    seed: Option<&str>,
) {
    let will_close = model.settings.panels.outline_open
        && model.settings.left_drawer_tab == LeftDrawer::Search
        && model.search.mode == mode;
    if !will_close && let Some(s) = seed {
        let next_q = if model.search.regex_mode {
            folio_core::escape_regex_literal(s)
        } else {
            s.to_owned()
        };
        if next_q != model.search.pattern {
            model.search.pattern = next_q;
            model.search.preset_idx = None;
            model.search.focused_idx = Some(0);
        }
    }
    let target = match mode {
        SearchPanelMode::Find => PanelTarget::Search,
        SearchPanelMode::Replace => PanelTarget::Replace,
    };
    model.toggle_palette_panel(target);
}

fn apply_settings_or_view_to_model(
    app: &FolioApp,
    model: &mut ReferenceUiModel,
    cmd: PaletteCommandId,
) -> bool {
    match cmd {
        PaletteCommandId::OpenSettings => {
            assert!(app.inspect_ui_state().overlays.settings_open);
        }
        PaletteCommandId::SettingsTypography => {
            assert!(app.inspect_ui_state().overlays.settings_open);
            assert_eq!(app.active_settings_tab(), SettingsTab::Typography);
        }
        PaletteCommandId::SettingsWriting => {
            assert!(app.inspect_ui_state().overlays.settings_open);
            assert_eq!(app.active_settings_tab(), SettingsTab::Writing);
        }
        PaletteCommandId::SettingsAuthor => {
            assert!(app.inspect_ui_state().overlays.settings_open);
            assert_eq!(app.active_settings_tab(), SettingsTab::Author);
        }
        PaletteCommandId::SettingsCitations => {
            assert!(app.inspect_ui_state().overlays.settings_open);
            assert_eq!(app.active_settings_tab(), SettingsTab::Citations);
        }
        PaletteCommandId::SettingsIntegrations => {
            assert!(app.inspect_ui_state().overlays.settings_open);
            assert_eq!(app.active_settings_tab(), SettingsTab::Integrations);
        }
        PaletteCommandId::SettingsUpdates => {
            assert!(app.inspect_ui_state().overlays.settings_open);
            assert_eq!(app.active_settings_tab(), SettingsTab::Updates);
        }
        PaletteCommandId::PublishStandardSite => {
            assert!(app.is_publish_dialog_open());
        }
        PaletteCommandId::ThemeSystemDark => model.settings.theme = ThemePreference::SystemDark,
        PaletteCommandId::ThemeSystemOled => model.settings.theme = ThemePreference::SystemOled,
        PaletteCommandId::ThemePaperLight => model.settings.theme = ThemePreference::PaperLight,
        PaletteCommandId::ThemeWarmSepia => model.settings.theme = ThemePreference::WarmSepia,
        PaletteCommandId::ThemeDarkInk => model.settings.theme = ThemePreference::DarkInk,
        PaletteCommandId::ThemeOledBlack => model.settings.theme = ThemePreference::OledBlack,
        PaletteCommandId::CycleFocusDimming => model.cycle_focus_dimming(),
        PaletteCommandId::ToggleTypewriterScroll => {
            model.settings.typewriter_scroll = !model.settings.typewriter_scroll;
        }
        PaletteCommandId::TogglePageBreaks => {
            model.toggle_page_breaks();
        }
        PaletteCommandId::ToggleStatusBar => {
            model.set_show_status_bar(!model.settings.show_status_bar);
        }
        PaletteCommandId::ToggleSpellcheck => {
            model.settings.spellcheck_enabled = !model.settings.spellcheck_enabled;
        }
        PaletteCommandId::IncreaseFontSize => model.step_font_size(1.0),
        PaletteCommandId::DecreaseFontSize => model.step_font_size(-1.0),
        PaletteCommandId::ClearRecentFiles => model.settings.clear_recent_files(),
        _ => return false,
    }
    true
}

fn apply_edit_or_block_to_model(
    model: &mut ReferenceUiModel,
    cmd: PaletteCommandId,
    guard: &PreRunGuard,
) {
    let doc_id = model.active_doc_id();
    match cmd {
        PaletteCommandId::Undo => {
            if model.active_doc_mut().undo() {
                sync_model_ignores_after_block_snapshot_transition(
                    model,
                    doc_id,
                    &guard.before_blocks,
                );
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        PaletteCommandId::Redo => {
            if model.active_doc_mut().redo() {
                sync_model_ignores_after_block_snapshot_transition(
                    model,
                    doc_id,
                    &guard.before_blocks,
                );
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        PaletteCommandId::Cut => {
            if let Some(ref sel) = guard.cut_sel {
                if sel.start.block == sel.end.block {
                    let b = sel.start.block;
                    let range = sel.start.offset..sel.end.offset;
                    if let Some(uid) = model
                        .active_doc_mut()
                        .replace_single_block_range(b, range.clone(), "")
                    {
                        model.search.adjust_ignores_for_block_edit(doc_id, uid, range, 0);
                    }
                } else {
                    let removed_uids: Vec<u64> = model.active_doc().blocks
                        [sel.start.block..=sel.end.block]
                        .iter()
                        .map(|b| b.uid)
                        .collect();
                    model
                        .active_doc_mut()
                        .replace_selection_no_newlines(sel.clone(), "");
                    for uid in removed_uids {
                        model.search.remove_ignores_for_uid(doc_id, uid);
                    }
                }
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
        PaletteCommandId::Copy => {}
        PaletteCommandId::DuplicateBlock => {
            model.active_doc_mut().duplicate_block(guard.active_block);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        PaletteCommandId::DeleteBlock => {
            let _ = model.active_doc_mut().delete_blocks(&[guard.active_block]);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        PaletteCommandId::TurnIntoText => convert_and_sync(model, guard.active_block, BlockType::Text),
        PaletteCommandId::TurnIntoHeading1 => {
            convert_and_sync(model, guard.active_block, BlockType::Heading1);
        }
        PaletteCommandId::TurnIntoHeading2 => {
            convert_and_sync(model, guard.active_block, BlockType::Heading2);
        }
        PaletteCommandId::TurnIntoQuote => {
            convert_and_sync(model, guard.active_block, BlockType::Quote);
        }
        PaletteCommandId::TurnIntoCalloutNote => {
            convert_and_sync(model, guard.active_block, BlockType::CalloutNote);
        }
        PaletteCommandId::TurnIntoCalloutTip => {
            convert_and_sync(model, guard.active_block, BlockType::CalloutTip);
        }
        PaletteCommandId::TurnIntoCalloutImportant => {
            convert_and_sync(model, guard.active_block, BlockType::CalloutImportant);
        }
        PaletteCommandId::TurnIntoCalloutWarning => {
            convert_and_sync(model, guard.active_block, BlockType::CalloutWarning);
        }
        PaletteCommandId::TurnIntoCalloutCaution => {
            convert_and_sync(model, guard.active_block, BlockType::CalloutCaution);
        }
        PaletteCommandId::ToggleTodoFlag => {
            model
                .active_doc_mut()
                .toggle_block_flag(guard.active_block, folio_core::BlockFlags::TODO);
        }
        PaletteCommandId::TurnIntoBullet => {
            convert_and_sync(model, guard.active_block, BlockType::BulletItem);
        }
        PaletteCommandId::InsertHorizontalRule => {
            model.record_block_type_usage(BlockType::Divider);
            let _ = model
                .active_doc_mut()
                .insert_block(guard.active_block, BlockType::Divider, "");
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        _ => {}
    }
}

fn convert_and_sync(model: &mut ReferenceUiModel, b_idx: usize, target: BlockType) {
    let doc_id = model.active_doc_id();
    let before_blocks = model.active_doc().blocks.clone();
    model.record_block_type_usage(target);
    model.active_doc_mut().convert_block(b_idx, target);
    crate::executor::sync_model_ignores_after_structural_change(model, doc_id, &before_blocks);
    model.sync_search_after_context_change(model.search.focused_idx);
}
