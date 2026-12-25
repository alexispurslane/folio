//! Executors for P1-1 / P1-2 extended Layer 1 actions:
//! `AppUpdate`, `SessionTimer`, `Video`, non-instant `Motion`/`FocusVeil`,
//! `SelectionFormat`, `BlockExport`, `SubstackWizard`, `RemoveSubstackPublication`,
//! async `ReplaceAll`/`SpellFixAll` cancellation, and `SmartQuotes` live typing.

use crate::actions::{
    AppUpdateOp, AsyncCancelMode, BlockOffsetPos, MotionOp, SelectionFormatOpKind, SessionTimerOp,
    SubstackWizardOpKind, UiAction, UpdateCheckResultKind, VideoFixtureOp,
};
use crate::executor::StepHarness;
use crate::fixtures::{SMART_QUOTE_SNIPPETS, shared_test_video_fixture};
use crate::model::{ModelUpdatePhase, ReferenceUiModel};
use folio_core::{BlockType, DocPos, InlineFormatKind, Key, KeyStroke, Modifiers};
use folio_integrations::updater::{
    ReleaseUpdateInfo, SemVer, SignaturePolicy, UpdateCheckOutcome, UpdaterConfig,
    UpdaterOriginPolicy,
};
use folio_ui::app::{
    BibExportFormat, BlockExportAction, BlockExportKind, FolioApp, IntegrationsAction, Message,
    SearchPanelMode, SelectionFormatAction, SessionTimerAction, SubstackBrowserKind,
    SubstackWizardStep, TableExportFormat, UpdateAction, VideoPlayerAction,
};

const UPDATE_TAGS: &[(&str, u64)] = &[("v0.9.1", 1), ("v0.9.2", 2), ("v0.9.3", 3)];
const FORMAT_LINK_URLS: &[&str] = &[
    "https://folio.dev/docs",
    "https://example.org/essay",
    "https://plato.stanford.edu/entries/kant",
];

pub fn execute_extended_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    action: &UiAction,
) {
    match action {
        UiAction::AppUpdateOp(op) => execute_app_update_action(app, model, harness, *op),
        UiAction::SessionTimerOp(op) => execute_session_timer_action(app, model, *op),
        UiAction::VideoFixtureOp(op) => execute_video_fixture_action(app, model, *op),
        UiAction::MotionOp(op) => execute_motion_action(app, *op),
        UiAction::SelectionFormatOp { block_slot, op } => {
            execute_selection_format_action(app, model, *block_slot, *op);
        }
        UiAction::BlockExportOp {
            kind,
            format_slot,
            close_only,
        } => {
            execute_block_export_action(
                app,
                model,
                harness,
                BlockExportSpec {
                    kind: *kind,
                    format_slot: *format_slot,
                    close_only: *close_only,
                },
            );
        }
        UiAction::RemoveSubstackPublication(slot) => {
            execute_remove_substack_publication(app, model, *slot);
        }
        UiAction::SubstackWizardOp(op) => execute_substack_wizard_action(app, *op),
        UiAction::StartAndCancelReplaceAll { cancel_mode } => {
            execute_start_and_cancel_replace_all(app, model, harness, *cancel_mode);
        }
        UiAction::StartAndCancelSpellFixAll { cancel_mode } => {
            execute_start_and_cancel_spell_fix_all(app, model, harness, *cancel_mode);
        }
        UiAction::TypeSmartQuoteSnippet {
            block_slot,
            pos_kind,
            snippet_idx,
        } => execute_smart_quote_typing(app, model, harness, (*block_slot, *pos_kind, *snippet_idx)),
        UiAction::CorruptSidecarOnDisk { fixture_slot } => {
            execute_corrupt_sidecar_on_disk(app, model, harness, *fixture_slot);
        }
        UiAction::ConcurrentEditBeforeWritebackDrain {
            block_slot,
            snippet_idx,
        } => {
            execute_concurrent_edit_before_writeback_drain(
                app,
                model,
                *block_slot,
                *snippet_idx,
            );
        }
        _ => {}
    }
}

fn mock_release_info(tag_slot: u8) -> ReleaseUpdateInfo {
    let (tag, patch) = UPDATE_TAGS[usize::from(tag_slot) % UPDATE_TAGS.len()];
    ReleaseUpdateInfo {
        tag_name: tag.to_owned(),
        version: SemVer {
            major: 0,
            minor: 9,
            patch,
            prerelease: None,
        },
        html_url: format!("https://github.com/alexispurslane/folio/releases/tag/{tag}"),
        body: format!("- Release notes for {tag}"),
        asset_name: format!("Folio-{tag}-x86_64.AppImage"),
        asset_url: format!("http://127.0.0.1:9/Folio-{tag}-x86_64.AppImage"),
        asset_size: Some(1_048_576),
        checksums_url: Some("http://127.0.0.1:9/SHA256SUMS.txt".into()),
        signature_url: Some("http://127.0.0.1:9/SHA256SUMS.txt.sig".into()),
    }
}

fn build_updater_config_for_op(
    harness: &StepHarness<'_, '_>,
    enabled: bool,
    writable: bool,
) -> Option<UpdaterConfig> {
    enabled.then(|| {
        let root = harness
            .paths
            .settings_path
            .parent()
            .expect("settings parent");
        let dir = if writable {
            let d = root.join("updater-writable");
            let _ = std::fs::create_dir_all(&d);
            d
        } else {
            let d = root.join("updater-readonly");
            let _ = std::fs::create_dir_all(&d);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o555));
            }
            d
        };
        let appimage_path = dir.join("Folio.AppImage");
        if writable {
            let _ = std::fs::write(&appimage_path, b"\x7fELF-pbt");
        }
        UpdaterConfig {
            releases_api_url: "http://127.0.0.1:9/releases/latest".into(),
            current_version: SemVer {
                major: 0,
                minor: 4,
                patch: 0,
                prerelease: None,
            },
            target_arch: "x86_64".into(),
            appimage_path,
            origin_policy: UpdaterOriginPolicy::LoopbackMock { port: 9 },
            signature_policy: SignaturePolicy::UnconfiguredFailClosed,
        }
    })
}

fn execute_app_update_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    op: AppUpdateOp,
) {
    match op {
        AppUpdateOp::Configure { enabled, writable } => {
            app.set_appimage_updater_for_tests(build_updater_config_for_op(
                harness, enabled, writable,
            ));
            model.app_update.configure(enabled, enabled && writable);
        }
        AppUpdateOp::CheckNow => {
            let _ = app.update(Message::Update(UpdateAction::CheckNow));
            let _ = model.app_update.start_check(true);
        }
        AppUpdateOp::AutoCheckTick => {
            let _ = app.update(Message::Update(UpdateAction::AutoCheckTick));
            if model.app_update.should_auto_check(&model.settings) {
                let _ = model.app_update.start_check(false);
            }
        }
        AppUpdateOp::CheckFinished {
            stale_seq,
            manual,
            outcome,
        } => {
            let seq = if stale_seq {
                model.app_update.check_seq.wrapping_add(99)
            } else {
                model.app_update.check_seq
            };
            let (app_result, model_outcome) = match outcome {
                UpdateCheckResultKind::UpToDate => (
                    Ok(UpdateCheckOutcome::UpToDate {
                        etag: Some("\"etag-up-to-date\"".into()),
                    }),
                    Ok(None),
                ),
                UpdateCheckResultKind::Available(slot) => {
                    let info = mock_release_info(slot);
                    let tag = info.tag_name.clone();
                    (
                        Ok(UpdateCheckOutcome::UpdateAvailable {
                            info: Box::new(info),
                            etag: Some(format!("\"etag-{tag}\"")),
                        }),
                        Ok(Some(tag)),
                    )
                }
                UpdateCheckResultKind::Error => {
                    (Err("mock updater network failure".to_owned()), Err(()))
                }
            };
            let _ = app.update(Message::Update(UpdateAction::CheckFinished {
                seq,
                manual,
                result: app_result,
            }));
            model
                .app_update
                .finish_check(seq, manual, model_outcome, &mut model.settings);
        }
        AppUpdateOp::TogglePopover => {
            let _ = app.update(Message::Update(UpdateAction::TogglePopover));
        }
        AppUpdateOp::ClosePopover => {
            let _ = app.update(Message::Update(UpdateAction::ClosePopover));
        }
        AppUpdateOp::SkipAvailableVersion => {
            let _ = app.update(Message::Update(UpdateAction::SkipAvailableVersion));
            model.app_update.skip_available(&mut model.settings);
        }
        AppUpdateOp::StartInstall => {
            if !model.app_update.writable {
                let _ = app.update(Message::Update(UpdateAction::StartInstall));
            } else {
                let _ = app.start_update_download_for_tests();
            }
            let _ = model.app_update.start_install(Some(1_048_576));
        }
        AppUpdateOp::InstallProgress { stale_seq, pct } => {
            let seq = if stale_seq {
                model.app_update.install_seq.wrapping_add(77)
            } else {
                model.app_update.install_seq
            };
            let total = Some(1_048_576u64);
            let downloaded = (1_048_576u64 * u64::from(pct)) / 100;
            let _ = app.update(Message::Update(UpdateAction::InstallProgress {
                seq,
                downloaded,
                total,
            }));
            model.app_update.progress_install(seq, downloaded, total);
        }
        AppUpdateOp::CancelInstall => {
            let _ = app.update(Message::Update(UpdateAction::CancelInstall));
            model.app_update.cancel_install();
        }
        AppUpdateOp::InstallFinished { stale_seq, ok } => {
            let seq = if stale_seq {
                model.app_update.install_seq.wrapping_add(77)
            } else {
                model.app_update.install_seq
            };
            let tag_slot = match &model.app_update.phase {
                ModelUpdatePhase::Downloading { tag, .. }
                | ModelUpdatePhase::Available(tag)
                | ModelUpdatePhase::ReadyToRestart(tag) => UPDATE_TAGS
                    .iter()
                    .position(|(t, _)| *t == tag.as_str())
                    .unwrap_or(0) as u8,
                _ => 0,
            };
            let info = mock_release_info(tag_slot);
            let tag = info.tag_name.clone();
            let result = if ok {
                Ok(())
            } else {
                Err("mock install verification error".to_owned())
            };
            let _ = app.update(Message::Update(UpdateAction::InstallFinished {
                seq,
                info: Box::new(info),
                result,
            }));
            model.app_update.finish_install(seq, tag, ok);
        }
    }
}

fn execute_session_timer_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    op: SessionTimerOp,
) {
    match op {
        SessionTimerOp::TogglePopover => {
            let _ = app.update(Message::SessionTimer(SessionTimerAction::TogglePopover));
        }
        SessionTimerOp::ToggleStartPause => {
            let _ = app.update(Message::SessionTimer(SessionTimerAction::ToggleStartPause));
            model.session_timer.toggle_start_pause();
        }
        SessionTimerOp::StartPreset(minutes) => {
            let _ = app.update(Message::SessionTimer(
                SessionTimerAction::StartCountdownPreset(minutes),
            ));
            model.session_timer.start_countdown_minutes(minutes);
        }
        SessionTimerOp::StartCustom(minutes) => {
            let _ = app.update(Message::SessionTimer(
                SessionTimerAction::CustomMinutesChanged(minutes.to_string()),
            ));
            let _ = app.update(Message::SessionTimer(
                SessionTimerAction::ApplyCustomCountdown,
            ));
            if minutes > 0 {
                model.session_timer.start_countdown_minutes(minutes);
            }
        }
        SessionTimerOp::SetTarget { kind, goal } => {
            let _ = app.update(Message::SessionTimer(SessionTimerAction::SelectTargetKind(
                kind,
            )));
            let _ = app.update(Message::SessionTimer(
                SessionTimerAction::TargetInputChanged(goal.to_string()),
            ));
            let _ = app.update(Message::SessionTimer(SessionTimerAction::ApplyTarget));
            model.session_timer.apply_target(kind, goal);
        }
        SessionTimerOp::ClearTarget => {
            let _ = app.update(Message::SessionTimer(SessionTimerAction::ClearTarget));
            model.session_timer.clear_target();
        }
        SessionTimerOp::ResetClock => {
            let _ = app.update(Message::SessionTimer(SessionTimerAction::ResetClock));
            model.session_timer.reset_clock();
        }
        SessionTimerOp::ResetSessionStats => {
            let _ = app.update(Message::SessionTimer(SessionTimerAction::ResetSessionStats));
            model.session_timer.reset_stats();
        }
        SessionTimerOp::Tick(count) => {
            for _ in 0..count {
                let _ = app.update(Message::SessionTimerTick);
                model.session_timer.tick();
            }
        }
    }
}

fn find_video_block_index(model: &ReferenceUiModel, slot: usize) -> Option<usize> {
    let indices: Vec<usize> = model
        .active_doc()
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (b.kind == BlockType::Video).then_some(i))
        .collect();
    if indices.is_empty() {
        None
    } else {
        Some(indices[slot % indices.len()])
    }
}

fn execute_video_fixture_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    op: VideoFixtureOp,
) {
    let (clip_path, loaded) = shared_test_video_fixture();
    let clip_str = clip_path.to_string_lossy().to_string();
    let pane_id = app.workspace.focused_pane;
    match op {
        VideoFixtureOp::InsertVideo {
            after_slot,
            clip_idx,
        } => {
            app.inject_loaded_video_for_tests(&clip_str, loaded.clone());
            let user_len = model.active_doc().blocks.len().max(1);
            let after_idx = after_slot % user_len;
            let caption = if clip_idx.is_multiple_of(2) {
                "Clip One"
            } else {
                ""
            };
            let expected_md = if caption.is_empty() {
                format!("<video src=\"{clip_str}\" controls></video>")
            } else {
                format!("<video src=\"{clip_str}\" title=\"{caption}\" controls></video>")
            };
            let tree_after = model
                .logical_to_tree_block_span(after_idx)
                .end
                .saturating_sub(1);
            app.insert_video_block_in_active_pane(tree_after, caption, &clip_str);
            let _ = model
                .active_doc_mut()
                .insert_block(after_idx, BlockType::Video, &expected_md);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        VideoFixtureOp::EditRawPath {
            block_slot,
            clip_idx,
        } => {
            let Some(vid_idx) = find_video_block_index(model, block_slot) else {
                return;
            };
            let cur_text = model.active_doc().blocks[vid_idx].text.clone();
            let Some(insert_at) = cur_text.find(" controls></video>") else {
                return;
            };
            let suffix = if cur_text.contains("title=\"") {
                return;
            } else if clip_idx.is_multiple_of(2) {
                " title=\"Take A\""
            } else {
                " title=\"Take B\""
            };
            let tree_vid = model.logical_to_tree_block_idx(vid_idx);
            app.edit_block_raw_transient(tree_vid, insert_at, suffix);
            app.commit_active_transient_edit(tree_vid);
            let mut updated = cur_text;
            updated.insert_str(insert_at, suffix);
            let before = model.active_doc().blocks.clone();
            model.active_doc_mut().blocks[vid_idx].text = updated;
            model.active_doc_mut().record_mutation(before);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
        VideoFixtureOp::TogglePlay { block_slot } => {
            let Some(vid_idx) = find_video_block_index(model, block_slot) else {
                return;
            };
            let tree_vid = model.logical_to_tree_block_idx(vid_idx);
            app.inject_loaded_video_for_tests(&clip_str, loaded.clone());
            let before_playing = app
                .active_video_session_state(tree_vid)
                .is_some_and(|(p, _, _)| p);
            let _ = app.update(Message::VideoPlayer(VideoPlayerAction::TogglePlay {
                pane_id,
                block_idx: tree_vid,
            }));
            if let Some((after_playing, _, _)) = app.active_video_session_state(tree_vid) {
                assert_eq!(
                    after_playing, !before_playing,
                    "TogglePlay must flip video playback state"
                );
                if after_playing {
                    assert!(
                        app.has_playing_video(),
                        "playing video session must report has_playing_video() == true"
                    );
                }
            }
        }
        VideoFixtureOp::Seek { block_slot, tenths } => {
            let Some(vid_idx) = find_video_block_index(model, block_slot) else {
                return;
            };
            let tree_vid = model.logical_to_tree_block_idx(vid_idx);
            app.inject_loaded_video_for_tests(&clip_str, loaded.clone());
            let target_secs = f64::from(tenths) * 0.1;
            let _ = app.update(Message::VideoPlayer(VideoPlayerAction::Seek {
                pane_id,
                block_idx: tree_vid,
                position_secs: target_secs,
            }));
            if let Some((_, _, pos)) = app.active_video_session_state(tree_vid) {
                assert!(
                    (0.0..=loaded.meta.duration_secs + 0.05).contains(&pos),
                    "seek position {pos} out of bounds [0.0, {}]",
                    loaded.meta.duration_secs
                );
            }
        }
        VideoFixtureOp::ToggleMute { block_slot } => {
            let Some(vid_idx) = find_video_block_index(model, block_slot) else {
                return;
            };
            let tree_vid = model.logical_to_tree_block_idx(vid_idx);
            app.inject_loaded_video_for_tests(&clip_str, loaded.clone());
            let before_muted = app
                .active_video_session_state(tree_vid)
                .is_some_and(|(_, m, _)| m);
            let _ = app.update(Message::VideoPlayer(VideoPlayerAction::ToggleMute {
                pane_id,
                block_idx: tree_vid,
            }));
            if let Some((_, after_muted, _)) = app.active_video_session_state(tree_vid) {
                assert_eq!(
                    after_muted, !before_muted,
                    "ToggleMute must flip video mute state"
                );
            }
        }
        VideoFixtureOp::Tick => {
            let _ = app.update(Message::VideoPlayer(VideoPlayerAction::Tick));
        }
        VideoFixtureOp::DeleteVideo { block_slot } => {
            let Some(vid_idx) = find_video_block_index(model, block_slot) else {
                return;
            };
            let tree_vid = model.logical_to_tree_block_idx(vid_idx);
            let _ = app.update(Message::BlockMenuDelete(pane_id, tree_vid));
            let _ = model.active_doc_mut().delete_blocks(&[vid_idx]);
            model.sync_search_after_context_change(model.search.focused_idx);
        }
    }
}

fn execute_motion_action(app: &mut FolioApp, op: MotionOp) {
    match op {
        MotionOp::StepMs(mult) => {
            let _ = app.step_motion_ms(f32::from(mult) * 16.0);
        }
        MotionOp::StepToRest => {
            for _ in 0..16 {
                if !app.step_motion_ms(64.0) {
                    break;
                }
            }
            assert!(
                !app.motion_clock().has_active(),
                "stepping MotionClock past max duration must converge to 0 active animations"
            );
        }
        MotionOp::FocusVeilTimeout => {
            let _ = app.update(Message::FocusVeilTimeout);
        }
        MotionOp::FocusVeilWake => {
            let _ = app.update(Message::FocusVeilWake);
            assert!(
                app.motion_clock().focus_veil_armed_epoch().is_none(),
                "FocusVeilWake must disarm any pending Focus Veil timeout"
            );
        }
    }
}

fn supports_inline_markdown_kind(kind: BlockType) -> bool {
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

fn find_clean_ascii_word(text: &str) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            let end = i;
            if end - start >= 3 {
                let prev_ok = start == 0 || bytes[start - 1] == b' ';
                let next_ok = end == bytes.len() || bytes[end] == b' ';
                if prev_ok && next_ok {
                    return Some((start, end));
                }
            }
        } else {
            i += 1;
        }
    }
    None
}

fn find_wrapped_word(text: &str, open: &str, close: &str) -> Option<(usize, usize)> {
    let mut pos = 0;
    while let Some(rel) = text[pos..].find(open) {
        let open_start = pos + rel;
        let inner_start = open_start + open.len();
        if let Some(end_rel) = text[inner_start..].find(close) {
            let inner_end = inner_start + end_rel;
            let inner = &text[inner_start..inner_end];
            if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_alphabetic()) {
                let before_ok = open_start == 0 || text.as_bytes()[open_start - 1] == b' ';
                let after_idx = inner_end + close.len();
                let after_ok = after_idx == text.len() || text.as_bytes()[after_idx] == b' ';
                if before_ok && after_ok {
                    return Some((inner_start, inner_end));
                }
            }
            pos = inner_end + close.len();
        } else {
            break;
        }
    }
    None
}

fn find_markdown_link_span(text: &str) -> Option<(usize, usize, usize, usize)> {
    let mut pos = 0;
    while let Some(rel) = text[pos..].find('[') {
        let open_b = pos + rel;
        let label_start = open_b + 1;
        if let Some(mid_rel) = text[label_start..].find("](") {
            let label_end = label_start + mid_rel;
            let url_start = label_end + 2;
            if let Some(close_rel) = text[url_start..].find(')') {
                let close_end = url_start + close_rel + 1;
                let label = &text[label_start..label_end];
                let url = &text[url_start..url_start + close_rel];
                if !label.is_empty()
                    && label.bytes().all(|b| b.is_ascii_alphabetic())
                    && !url.is_empty()
                    && !label.starts_with('@')
                {
                    return Some((open_b, label_start, label_end, close_end));
                }
                pos = close_end;
                continue;
            }
        }
        pos = label_start;
    }
    None
}

fn execute_selection_format_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_slot: usize,
    op: SelectionFormatOpKind,
) {
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    let block = &model.active_doc().blocks[b_idx];
    if !supports_inline_markdown_kind(block.kind) {
        return;
    }
    let doc_id = model.active_doc_id();
    let uid = block.uid;
    let text = block.text.clone();
    let tree_idx = model.logical_to_tree_block_idx(b_idx);

    let (edit_range, new_len) = match op {
        SelectionFormatOpKind::Bold
        | SelectionFormatOpKind::Italic
        | SelectionFormatOpKind::Underline
        | SelectionFormatOpKind::Strikethrough => {
            let (kind, open, close) = match op {
                SelectionFormatOpKind::Bold => (InlineFormatKind::Bold, "**", "**"),
                SelectionFormatOpKind::Italic => (InlineFormatKind::Italic, "*", "*"),
                SelectionFormatOpKind::Underline => (InlineFormatKind::Underline, "<u>", "</u>"),
                SelectionFormatOpKind::Strikethrough => {
                    (InlineFormatKind::Strikethrough, "~~", "~~")
                }
                _ => unreachable!(),
            };
            let trigger_toggle = |app: &mut FolioApp| {
                if model.settings.keymap_mode == folio_core::KeymapMode::Cua
                    && app.is_editor_focused()
                    && block_slot % 2 == 1
                {
                    let stroke = match kind {
                        InlineFormatKind::Bold => KeyStroke::ctrl('b'),
                        InlineFormatKind::Italic => KeyStroke::ctrl('i'),
                        InlineFormatKind::Underline => KeyStroke::ctrl('u'),
                        InlineFormatKind::Strikethrough => KeyStroke::new(
                            Key::Char('X'),
                            Modifiers::CTRL | Modifiers::SHIFT,
                        ),
                    };
                    app.dispatch_editor_key_stroke(stroke);
                } else {
                    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::Toggle(
                        kind,
                    )));
                }
            };
            if let Some((in_s, in_e)) = find_wrapped_word(&text, open, close) {
                app.set_active_cursor_and_mark(
                    DocPos::new(tree_idx, in_e),
                    Some(DocPos::new(tree_idx, in_s)),
                );
                trigger_toggle(app);
                let outer_s = in_s - open.len();
                let outer_e = in_e + close.len();
                let inner = text[in_s..in_e].to_owned();
                let new_len = inner.len();
                model
                    .active_doc_mut()
                    .replace_single_block_range(b_idx, outer_s..outer_e, &inner);
                (outer_s..outer_e, new_len)
            } else if let Some((w_s, w_e)) = find_clean_ascii_word(&text) {
                app.set_active_cursor_and_mark(
                    DocPos::new(tree_idx, w_e),
                    Some(DocPos::new(tree_idx, w_s)),
                );
                trigger_toggle(app);
                let wrapped = format!("{open}{}{close}", &text[w_s..w_e]);
                let new_len = wrapped.len();
                model
                    .active_doc_mut()
                    .replace_single_block_range(b_idx, w_s..w_e, &wrapped);
                (w_s..w_e, new_len)
            } else {
                return;
            }
        }
        SelectionFormatOpKind::ApplyLink(url_slot)
        | SelectionFormatOpKind::ApplyLinkViaShortcut(url_slot) => {
            let via_shortcut = matches!(op, SelectionFormatOpKind::ApplyLinkViaShortcut(_));
            let Some(edit) =
                execute_apply_link_format(app, model, (b_idx, tree_idx), &text, (url_slot, via_shortcut))
            else {
                return;
            };
            edit
        }
        SelectionFormatOpKind::RemoveLink => {
            let Some((open_b, l_s, l_e, close_e)) = find_markdown_link_span(&text) else {
                return;
            };
            app.set_active_cursor_and_mark(
                DocPos::new(tree_idx, l_e),
                Some(DocPos::new(tree_idx, l_s)),
            );
            let _ = app.update(Message::SelectionFormat(SelectionFormatAction::RemoveLink));
            let label = text[l_s..l_e].to_owned();
            let new_len = label.len();
            model
                .active_doc_mut()
                .replace_single_block_range(b_idx, open_b..close_e, &label);
            (open_b..close_e, new_len)
        }
    };
    model
        .search
        .adjust_ignores_for_block_edit(doc_id, uid, edit_range, new_len);
    model.sync_search_after_context_change(model.search.focused_idx);
}

fn execute_apply_link_format(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_pos: (usize, usize),
    text: &str,
    link_spec: (usize, bool),
) -> Option<(std::ops::Range<usize>, usize)> {
    let (b_idx, tree_idx) = block_pos;
    let (url_slot, via_shortcut) = link_spec;
    let (w_s, w_e) = find_clean_ascii_word(text)?;
    let url = FORMAT_LINK_URLS[url_slot % FORMAT_LINK_URLS.len()];
    if via_shortcut {
        // No selection: the caret sits inside the word and Ctrl+Shift+K links it.
        app.set_active_cursor_and_mark(DocPos::new(tree_idx, w_s + 1), None);
        if !app.is_editor_focused() {
            // A blocking overlay (such as FileMenu, Settings, or CommandPalette) is open:
            // DocumentWidget suppresses keyboard events (`is_accepts_keyboard() == false`), and
            // `handle_app_command(OpenLinkEditor)` must reject the command without mutating
            // selection or breaking the document's undo/redo chain.
            let before = app.active_tab_cursor_and_mark();
            let _ = app.update(Message::Document(folio_ui::DocumentSignal::AppCommand {
                pane_id: app.workspace.focused_pane.0,
                command: folio_core::EditorCommand::OpenLinkEditor,
            }));
            assert_eq!(
                app.active_tab_cursor_and_mark(),
                before,
                "OpenLinkEditor while a blocking overlay is open must not mutate selection"
            );
            return None;
        }
        app.dispatch_editor_key_stroke(KeyStroke::new(
            Key::Char('K'),
            Modifiers::CTRL | Modifiers::SHIFT,
        ));
        assert_eq!(
            app.active_tab_cursor_and_mark(),
            Some((
                DocPos::new(tree_idx, w_e),
                Some(DocPos::new(tree_idx, w_s))
            )),
            "Ctrl+Shift+K with no selection must select exactly the caret word"
        );
    } else {
        app.set_active_cursor_and_mark(
            DocPos::new(tree_idx, w_e),
            Some(DocPos::new(tree_idx, w_s)),
        );
        let _ = app.update(Message::SelectionFormat(
            SelectionFormatAction::OpenLinkEditor,
        ));
    }
    let _ = app.update(Message::SelectionFormat(
        SelectionFormatAction::LinkUrlChanged(url.to_owned()),
    ));
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::ApplyLink));
    let wrapped = format!("[{}]({url})", &text[w_s..w_e]);
    let new_len = wrapped.len();
    model
        .active_doc_mut()
        .replace_single_block_range(b_idx, w_s..w_e, &wrapped);
    Some((w_s..w_e, new_len))
}

struct BlockExportSpec {
    kind: BlockExportKind,
    format_slot: usize,
    close_only: bool,
}

fn execute_block_export_action(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    spec: BlockExportSpec,
) {
    let BlockExportSpec {
        kind,
        format_slot,
        close_only,
    } = spec;
    let pane_id = app.workspace.focused_pane;
    let block_idx = match kind {
        BlockExportKind::Table => {
            if let Some(idx) = model
                .active_doc()
                .blocks
                .iter()
                .position(|b| b.kind == BlockType::Table)
            {
                model.logical_to_tree_block_idx(idx)
            } else {
                let insert_at = model.active_doc().blocks.len();
                let tree_insert_at = model.logical_to_tree_gap_idx(insert_at);
                let _ = app.update(Message::InsertBlockType(
                    pane_id,
                    tree_insert_at,
                    BlockType::Table,
                ));
                model.record_block_type_usage(BlockType::Table);
                let after = insert_at.saturating_sub(1);
                let logical_idx = model
                    .active_doc_mut()
                    .insert_block(after, BlockType::Table, "| Column 1 | Column 2 |\n|  |  |")
                    .block;
                model.logical_to_tree_block_idx(logical_idx)
            }
        }
        BlockExportKind::Bibliography => {
            harness.sub_driver.borrow_mut().settle_workers(app);
            let Some(idx) = app
                .inspect_ui_state()
                .active_doc_blocks
                .iter()
                .position(|(bt, _)| *bt == BlockType::BibliographyEntry)
            else {
                return;
            };
            idx
        }
    };

    let _ = app.update(Message::BlockExport(BlockExportAction::Open {
        pane_id,
        block_idx,
        kind,
        right_x: 500.0,
        top_y: 80.0,
    }));
    assert!(
        app.is_block_export_menu_open(),
        "BlockExportAction::Open must open BlockExportMenu overlay"
    );

    if !close_only {
        let out_dir = harness
            .paths
            .settings_path
            .parent()
            .expect("settings parent");
        match kind {
            BlockExportKind::Table => {
                let fmt = if format_slot.is_multiple_of(2) {
                    TableExportFormat::Csv
                } else {
                    TableExportFormat::Xlsx
                };
                let path = out_dir.join(format!("pbt-table.{}", fmt.ext()));
                app.export_table_block_to_path(pane_id, block_idx, fmt, &path)
                    .expect("export table block");
                let bytes = std::fs::read(&path).expect("read exported table");
                assert!(!bytes.is_empty(), "exported table file must be non-empty");
                if fmt == TableExportFormat::Xlsx {
                    assert_eq!(&bytes[..2], b"PK", "exported XLSX must have ZIP magic bytes");
                } else {
                    let s = String::from_utf8_lossy(&bytes);
                    assert!(s.contains(','), "exported CSV must contain comma delimiter");
                }
                let _ = std::fs::remove_file(&path);
            }
            BlockExportKind::Bibliography => {
                let fmt = BibExportFormat::ALL[format_slot % BibExportFormat::ALL.len()];
                let path = out_dir.join(format!("pbt-bib.{}", fmt.ext()));
                app.export_bibliography_to_path(pane_id, fmt, &path)
                    .expect("export bibliography");
                let content = std::fs::read_to_string(&path).expect("read exported bibliography");
                assert!(
                    !content.trim().is_empty(),
                    "exported bibliography ({fmt:?}) must be non-empty"
                );
                if fmt == BibExportFormat::CslJson {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&content).expect("CSL-JSON must parse as valid JSON");
                    assert!(parsed.is_array());
                } else if fmt == BibExportFormat::Bibtex {
                    assert!(content.contains('@'), "BibTeX export must contain '@' entries");
                }
                let _ = std::fs::remove_file(&path);
            }
        }
    }

    let _ = app.update(Message::BlockExport(BlockExportAction::Close));
    assert!(
        !app.is_block_export_menu_open(),
        "BlockExportAction::Close must close BlockExportMenu"
    );
}

fn execute_remove_substack_publication(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    slot: usize,
) {
    if model.substack_publications.is_empty() {
        return;
    }
    let idx = slot % model.substack_publications.len();
    let id = model.substack_publications[idx].id.clone();
    let _ = app.update(Message::Integrations(
        IntegrationsAction::RemoveSubstackPublication(id.clone()),
    ));
    model.remove_substack_publication(&id);
}

fn execute_substack_wizard_action(app: &mut FolioApp, op: SubstackWizardOpKind) {
    match op {
        SubstackWizardOpKind::Open => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::OpenSubstackConnectForm,
            ));
            assert!(
                app.is_substack_wizard_open(),
                "OpenSubstackConnectForm must open SubstackWizard overlay"
            );
        }
        SubstackWizardOpKind::SwitchStep(slot) => {
            let step = match slot % 3 {
                0 => SubstackWizardStep::Overview,
                1 => SubstackWizardStep::Install,
                _ => SubstackWizardStep::Connect,
            };
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetSubstackWizardStep(step),
            ));
        }
        SubstackWizardOpKind::SwitchBrowser(chrome) => {
            let browser = if chrome {
                SubstackBrowserKind::Chromium
            } else {
                SubstackBrowserKind::Gecko
            };
            let _ = app.update(Message::Integrations(
                IntegrationsAction::SetSubstackWizardBrowser(browser),
            ));
        }
        SubstackWizardOpKind::Cancel => {
            let _ = app.update(Message::Integrations(
                IntegrationsAction::CancelSubstackConnectForm,
            ));
            assert!(
                !app.is_substack_wizard_open(),
                "CancelSubstackConnectForm must close SubstackWizard overlay"
            );
        }
    }
}

fn execute_start_and_cancel_replace_all(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    cancel_mode: AsyncCancelMode,
) {
    // Only manuscripts crossing SYNC_SEARCH_BLOCK_THRESHOLD (512) run ReplaceAll asynchronously.
    if model.active_doc().blocks.len() <= 512 {
        return;
    }
    harness.sub_driver.borrow_mut().settle_workers(app);
    if model.search.mode != SearchPanelMode::Replace {
        let _ = app.update(Message::SetSearchMode(SearchPanelMode::Replace));
        model.search.mode = SearchPanelMode::Replace;
    }
    if model.search.pattern.is_empty() {
        let _ = app.update(Message::SearchQueryChanged("part".into()));
        let _ = app.update(Message::SearchReplacementChanged("section".into()));
        model.search.pattern = "part".into();
        model.search.replacement = "section".into();
        let doc_id = model.active_doc_id();
        let (full, _) = crate::oracles::expected_reconciled_blocks_and_authors(model);
        model.search.sync_focus_on_blocks(doc_id, &full, Some(0));
        harness.sub_driver.borrow_mut().settle_workers(app);
    }

    let _ = app.update(Message::ReplaceAllSearchMatches);
    if app.search.replace_all_in_flight.is_none() {
        return;
    }

    match cancel_mode {
        AsyncCancelMode::ExplicitCancel => {
            let _ = app.update(Message::CancelReplaceAll);
            assert!(
                app.search.replace_all_in_flight.is_none(),
                "CancelReplaceAll must clear replace_all_in_flight immediately"
            );
        }
        AsyncCancelMode::InterleavedEdit => {
            if model.active_doc().blocks[0].is_text_editable() {
                let doc_id = model.active_doc_id();
                let tree_idx = model.logical_to_tree_block_idx(0);
                app.type_in_block_at(tree_idx, 0, "z");
                if let Some((uid, range)) = model.active_doc_mut().type_in_block(0, 0, "z") {
                    model
                        .search
                        .adjust_ignores_for_block_edit(doc_id, uid, range, 1);
                    model.sync_search_after_context_change(model.search.focused_idx);
                }
            } else {
                let _ = app.update(Message::CancelReplaceAll);
            }
        }
        AsyncCancelMode::TabSwitch => {
            let pid = app.workspace.focused_pane;
            let _ = app.update(Message::NewTabInPane(pid));
            model.new_tab();
        }
    }
    harness.sub_driver.borrow_mut().settle_workers(app);
    assert!(
        app.search.replace_all_in_flight.is_none(),
        "settled ReplaceAll cancel/interleave must leave replace_all_in_flight == None"
    );
}

fn execute_start_and_cancel_spell_fix_all(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    cancel_mode: AsyncCancelMode,
) {
    harness.sub_driver.borrow_mut().settle_workers(app);
    if app.services.spell_cache.doc_issues().is_empty() {
        return;
    }
    let _ = app.update(Message::AutoCorrectAllIssues);
    if app.spell_fix_all_in_flight().is_none() {
        return;
    }

    match cancel_mode {
        AsyncCancelMode::ExplicitCancel => {
            let _ = app.update(Message::CancelSpellFixAll);
            assert!(
                app.spell_fix_all_in_flight().is_none(),
                "CancelSpellFixAll must clear fix_all_in_flight immediately"
            );
        }
        AsyncCancelMode::InterleavedEdit => {
            if let Some(b_idx) = model
                .active_doc()
                .blocks
                .iter()
                .position(|b| b.is_text_editable())
            {
                let doc_id = model.active_doc_id();
                let tree_idx = model.logical_to_tree_block_idx(b_idx);
                app.type_in_block_at(tree_idx, 0, "q");
                if let Some((uid, range)) = model.active_doc_mut().type_in_block(b_idx, 0, "q") {
                    model
                        .search
                        .adjust_ignores_for_block_edit(doc_id, uid, range, 1);
                    model.sync_search_after_context_change(model.search.focused_idx);
                }
            } else {
                let _ = app.update(Message::CancelSpellFixAll);
            }
        }
        AsyncCancelMode::TabSwitch => {
            let pid = app.workspace.focused_pane;
            let _ = app.update(Message::NewTabInPane(pid));
            model.new_tab();
        }
    }
    harness.sub_driver.borrow_mut().settle_workers(app);
    assert!(
        app.spell_fix_all_in_flight().is_none(),
        "settled SpellFixAll cancel/interleave must leave fix_all_in_flight == None"
    );
}

fn is_gfm_callout_tag_prefix(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "note" | "tip" | "important" | "warning" | "caution"
    )
}

fn is_bracketed_gfm_callout_marker(s: &str) -> bool {
    s.strip_prefix("[!")
        .and_then(|rest| rest.strip_suffix(']'))
        .is_some_and(is_gfm_callout_tag_prefix)
}

/// Returns `true` when typing `' '` at `cur_offset` inside `(kind, block_text)` would fire
/// `DocumentBuffer::try_markdown_prefix_shortcut_with_emdash_divider` (converting the block type
/// instead of inserting literal intra-block smart-quote text).
fn space_at_offset_triggers_block_shortcut(
    kind: BlockType,
    block_text: &str,
    cur_offset: usize,
) -> bool {
    if cur_offset == 0 || cur_offset > 15 {
        return false;
    }
    let prefix = &block_text[..cur_offset];
    match kind {
        BlockType::Quote => is_bracketed_gfm_callout_marker(prefix),
        BlockType::Text => {
            if cur_offset == block_text.len() && prefix == "---" {
                return true;
            }
            if matches!(
                prefix,
                "-" | "*" | "+" | ">" | "#" | "##" | "###" | "####" | "#####" | "######"
            ) {
                return true;
            }
            if matches!(
                prefix.to_ascii_lowercase().as_str(),
                "int." | "ext." | "int./ext." | "i/e."
            ) {
                return true;
            }
            if prefix.len() >= 2
                && prefix.ends_with('.')
                && prefix[..prefix.len() - 1]
                    .bytes()
                    .all(|b| b.is_ascii_digit())
            {
                return true;
            }
            if let Some(tag) = prefix.strip_prefix('!')
                && is_gfm_callout_tag_prefix(tag)
            {
                return true;
            }
            if let Some(after_gt) = prefix.strip_prefix('>')
                && is_bracketed_gfm_callout_marker(after_gt.trim_start())
            {
                return true;
            }
            false
        }
        _ => false,
    }
}

fn execute_smart_quote_typing(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    target: (usize, BlockOffsetPos, usize),
) {
    let (block_slot, pos_kind, snippet_idx) = target;
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    let block = &model.active_doc().blocks[b_idx];
    if !block.is_text_editable() {
        return;
    }
    let mut cur_offset = pos_kind.byte_offset(&block.text);
    let snippet = SMART_QUOTE_SNIPPETS[snippet_idx % SMART_QUOTE_SNIPPETS.len()];
    if snippet.starts_with(' ')
        && space_at_offset_triggers_block_shortcut(block.kind, &block.text, cur_offset)
    {
        cur_offset = 0;
    }
    let smart_quotes = model.settings.writing.smart_quotes;
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.set_active_cursor_and_mark(DocPos::new(tree_idx, cur_offset), None);
    let doc_id = model.active_doc_id();
    let sync_per_char = !model.search.pattern.is_empty();
    let mut ch_buf = [0u8; 4];
    for ch in snippet.chars() {
        let stroke = if ch == ' ' {
            KeyStroke::new(Key::Space, Modifiers::NONE)
        } else {
            KeyStroke::plain(ch)
        };
        app.dispatch_editor_key_stroke(stroke);
        assert!(
            !app.active_tab_typewriter_suspended(),
            "a keyboard stroke must resume typewriter on the tab that received it"
        );
        if sync_per_char {
            harness.sub_driver.borrow_mut().settle_workers(app);
            let ch_str = ch.encode_utf8(&mut ch_buf);
            if let Some((uid, edits)) =
                model
                    .active_doc_mut()
                    .type_smart_snippet(b_idx, cur_offset, ch_str, smart_quotes)
            {
                for (range, new_len) in edits {
                    cur_offset = range.start + new_len;
                    model
                        .search
                        .adjust_ignores_for_block_edit(doc_id, uid, range, new_len);
                }
                model.sync_search_after_context_change(model.search.focused_idx);
            }
        }
    }
    if !sync_per_char
        && let Some((uid, edits)) =
            model
                .active_doc_mut()
                .type_smart_snippet(b_idx, cur_offset, snippet, smart_quotes)
    {
        for (range, new_len) in edits {
            model
                .search
                .adjust_ignores_for_block_edit(doc_id, uid, range, new_len);
        }
        model.sync_search_after_context_change(model.search.focused_idx);
    }
}

fn execute_corrupt_sidecar_on_disk(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    harness: &StepHarness<'_, '_>,
    fixture_slot: usize,
) {
    let fixtures = &harness.paths.fixtures;
    if fixtures.is_empty() {
        return;
    }
    // Prefer a fixture not already open so opening it exercises `load_document_sidecar`.
    let start = fixture_slot % fixtures.len();
    let Some(path) = (0..fixtures.len())
        .map(|offset| &fixtures[(start + offset) % fixtures.len()])
        .find(|cand| {
            let norm = crate::model::AutosaveModelKey::for_normalized_path(cand);
            !model.docs.values().any(|d| {
                d.path
                    .as_ref()
                    .is_some_and(|p| crate::model::AutosaveModelKey::for_normalized_path(p) == norm)
            })
        })
        .cloned()
    else {
        return;
    };

    let sidecar_dir = app.sidecar_dir();
    let _ = std::fs::create_dir_all(sidecar_dir);
    let doc_key = folio_core::DocumentKey::for_path(&path);
    let sidecar_file = sidecar_dir.join(doc_key.sidecar_filename());
    std::fs::write(&sidecar_file, b"{corrupt-sidecar-json").expect("write corrupt sidecar");

    // Opening the document must quarantine the corrupt sidecar to `.corrupt` and load cleanly.
    let _ = app.open_file_in_focused_pane(path.clone());
    assert!(
        !sidecar_file.exists(),
        "corrupt sidecar {} must be quarantined on open",
        sidecar_file.display()
    );
    let mut corrupt_os = sidecar_file.as_os_str().to_os_string();
    corrupt_os.push(".corrupt");
    let corrupt_path = std::path::PathBuf::from(corrupt_os);
    assert!(
        corrupt_path.exists(),
        "quarantined sidecar {} must exist after opening corrupt JSON",
        corrupt_path.display()
    );
    let _ = std::fs::remove_file(&corrupt_path);

    let model_key = crate::model::AutosaveModelKey::for_normalized_path(&path);
    model.sidecar_files.remove(&model_key);
    model.open_file(path);
}

fn execute_concurrent_edit_before_writeback_drain(
    app: &mut FolioApp,
    model: &mut ReferenceUiModel,
    block_slot: usize,
    snippet_idx: usize,
) {
    let user_len = model.active_doc().blocks.len();
    if user_len == 0 {
        return;
    }
    let b_idx = block_slot % user_len;
    if !model.active_doc().blocks[b_idx].is_text_editable() {
        return;
    }
    let snippet = crate::fixtures::TEXT_SNIPPETS[snippet_idx % crate::fixtures::TEXT_SNIPPETS.len()];
    let offset = model.active_doc().blocks[b_idx].text.len();

    // 1. First edit kicks background height/citation workers without draining writebacks.
    let tree_idx = model.logical_to_tree_block_idx(b_idx);
    app.type_in_block_at(tree_idx, offset, snippet);
    let doc_id = model.active_doc_id();
    if let Some((uid, range)) = model
        .active_doc_mut()
        .type_in_block(b_idx, offset, snippet)
    {
        model
            .search
            .adjust_ignores_for_block_edit(doc_id, uid, range, snippet.len());
    }

    // Give background worker a brief window to enqueue a writeback against the pre-shift root.
    for _ in 0..32 {
        if app.has_pending_writebacks() {
            break;
        }
        std::thread::yield_now();
    }

    // 2. Concurrent structural edit at index 0 shifts block indices before queued writebacks drain.
    let pane_id = app.workspace.focused_pane;
    let _ = app.update(Message::InsertBlockType(pane_id, 0, BlockType::Text));
    model.record_block_type_usage(BlockType::Text);
    let _ = model.active_doc_mut().insert_block_at(0, BlockType::Text, "");
    model.sync_search_after_context_change(model.search.focused_idx);
}
