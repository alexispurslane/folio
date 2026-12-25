//! Keystroke execution helpers invoked from `FolioApp::update`.

use super::geometry::{
    VerticalMove, check_trigger, is_buffer_mutating_command, move_visual_vertical_in_tab,
};
use super::{LiveTabModel, SharedRenderServices};
use crate::app::AutocompleteTrigger;
use folio_core::{
    BlockData, CommandEffect, DocPos, DocumentBuffer, EditOrigin, EditorCommand, Key, KeyOutcome,
    KeyPrefix, KeyStroke,
};
use folio_typo::{Rect, TypographyConfig};

pub(crate) struct DocumentMutationInfo {
    pub(crate) doc_id: u64,
    pub(crate) version: u64,
    pub(crate) word_count: usize,
    pub(crate) block_count: usize,
}

impl DocumentMutationInfo {
    pub(crate) fn from_edit(tab: &LiveTabModel, doc: &DocumentBuffer) -> Self {
        Self {
            doc_id: tab.doc_id,
            version: doc.version(),
            word_count: doc.total_words(),
            block_count: doc.non_empty_block_count(),
        }
    }
}

pub(crate) enum KeyStrokeClipboard {
    None,
    Text(String),
    Blocks {
        blocks: Vec<BlockData>,
        markdown: String,
    },
}

pub(crate) struct KeyStrokeEnv<'a> {
    pub(crate) services: &'a SharedRenderServices,
    pub(crate) typo: &'a TypographyConfig,
    pub(crate) viewport_width: f32,
    pub(crate) autocomplete_open: bool,
    pub(crate) spellcheck_enabled: bool,
    pub(crate) typewriter_scroll: bool,
    pub(crate) writing: crate::settings::WritingBehaviorSettings,
    pub(crate) external_clipboard: Option<String>,
    pub(crate) clipboard_write: KeyStrokeClipboard,
}

impl KeyStrokeEnv<'_> {
    fn write_text_clipboard(&mut self, text: String) {
        self.clipboard_write = KeyStrokeClipboard::Text(text);
    }

    fn write_blocks_clipboard(&mut self, blocks: Vec<BlockData>, markdown: String) {
        self.clipboard_write = KeyStrokeClipboard::Blocks { blocks, markdown };
    }
}

pub(crate) struct KeyStrokeMutationSummary {
    pub(crate) mutation: Option<DocumentMutationInfo>,
    pub(crate) mutated_doc_id: Option<u64>,
    pub(crate) cleared_block_sel: bool,
    pub(crate) app_cmd: Option<EditorCommand>,
    pub(crate) had_prefix: Option<KeyPrefix>,
    pub(crate) now_prefix: Option<KeyPrefix>,
    pub(crate) had_isearch: bool,
    pub(crate) isearch_q: Option<String>,
    pub(crate) trigger_update: Option<Option<AutocompleteTrigger>>,
    pub(crate) caret_rect: Rect,
    pub(crate) selection_changed: bool,
    pub(crate) clipboard_write: KeyStrokeClipboard,
}

pub(crate) enum KeyStrokeResult {
    IsearchHandled { isearch_query: Option<String> },
    Applied(KeyStrokeMutationSummary),
}

pub(crate) fn accept_active_word_ghost_in_tab(
    tab: &mut LiveTabModel,
    services: &SharedRenderServices,
    typewriter_scroll: bool,
) -> Option<DocumentMutationInfo> {
    let ghost = tab.active_word_ghost.clone()?;
    if tab.session.selection().is_some()
        || tab.session.cursor != DocPos::new(ghost.block, ghost.word_raw_range.end)
    {
        return None;
    }
    let doc_handle = tab.doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        if ghost.block >= doc.block_count()
            || doc
                .block_text(ghost.block)
                .get(ghost.word_raw_range.clone())
                != Some(ghost.typed.as_str())
        {
            tab.active_word_ghost = None;
            return None;
        }
        let range = DocPos::new(ghost.block, ghost.word_raw_range.start)
            ..DocPos::new(ghost.block, ghost.word_raw_range.end);
        let out = doc.replace_range(range, &ghost.replacement, tab.session.cursor);
        tab.session.cursor = out.new_cursor;
        tab.session.clear_selection();
        tab.block_selection_anchor = None;
        tab.active_word_ghost = None;
        tab.word_ghost_rect = None;
        if !typewriter_scroll {
            tab.scroll_caret_into_view(doc);
        }
        let vis = tab.visible_block_range(doc);
        services.index_hub.set_active_viewport(vis);
        Some(DocumentMutationInfo::from_edit(tab, doc))
    })
}

fn uppercase_script_input<'a>(existing_before: &str, typed: &'a str) -> std::borrow::Cow<'a, str> {
    if !typed.chars().any(char::is_lowercase) {
        return std::borrow::Cow::Borrowed(typed);
    }
    if typed.chars().count() == 1 {
        return if folio_core::in_citation_or_link_url(existing_before) {
            std::borrow::Cow::Borrowed(typed)
        } else {
            std::borrow::Cow::Owned(typed.to_uppercase())
        };
    }
    let mut running = existing_before.to_owned();
    let mut out = String::with_capacity(typed.len());
    for ch in typed.chars() {
        if ch.is_lowercase() && !folio_core::in_citation_or_link_url(&running) {
            for up in ch.to_uppercase() {
                out.push(up);
                running.push(up);
            }
        } else {
            out.push(ch);
            running.push(ch);
        }
    }
    std::borrow::Cow::Owned(out)
}

pub(crate) fn insert_text_at_cursor(doc: &mut DocumentBuffer, tab: &mut LiveTabModel, s: &str) {
    insert_text_at_cursor_inner(doc, tab, s, false, true);
}

pub(crate) fn insert_literal_text_at_cursor(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    s: &str,
) {
    insert_text_at_cursor_inner(doc, tab, s, false, false);
}

pub(crate) fn insert_typed_text_at_cursor(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    s: &str,
    smart_quotes: bool,
) {
    insert_text_at_cursor_inner(doc, tab, s, smart_quotes, true);
}

fn insert_text_at_cursor_inner(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    s: &str,
    smart_quotes: bool,
    auto_uppercase_script: bool,
) {
    let cur = doc.clamp_pos(tab.session.cursor);
    if matches!(
        doc.block(cur.block).data,
        BlockData::BibliographyEntry { .. }
    ) {
        // Derived bibliography entries are read-only; edits happen in prose citations.
    } else if matches!(
        doc.block(cur.block).data,
        BlockData::Image { .. }
            | BlockData::Video { .. }
            | BlockData::Transclusion { .. }
            | BlockData::DocumentMetadata(_)
    ) {
        // Typing while an Image block is focused creates a Text block right below
        // instead of corrupting the image path.
        let out = doc.insert_block(cur.block + 1, BlockData::text(s), cur);
        tab.session.cursor = DocPos::new(out.new_cursor.block, s.len());
        tab.session.clear_selection();
    } else {
        let insert_pos = tab
            .session
            .selection()
            .map_or(cur, |sel| doc.clamp_pos(sel.start));
        let is_upper_script = auto_uppercase_script
            && matches!(
                doc.block(insert_pos.block).data,
                BlockData::Script { kind, .. } if kind.is_uppercase()
            );
        if is_upper_script {
            let block_text = doc.block_text(insert_pos.block);
            let before = &block_text[..insert_pos.offset.min(block_text.len())];
            let transformed = uppercase_script_input(before, s);
            tab.session.insert_typed_text(doc, &transformed, smart_quotes);
        } else {
            tab.session.insert_typed_text(doc, s, smart_quotes);
        }
    }
}

pub(crate) fn execute_key_stroke(
    tab: &mut LiveTabModel,
    stroke: KeyStroke,
    env: &mut KeyStrokeEnv<'_>,
) -> KeyStrokeResult {
    let doc_handle = tab.doc.clone();
    doc_handle.edit(EditOrigin::User, |doc| {
        // Route typing, Enter, and Escape directly inside active incremental search (`C-s` / `C-r`).
        let had_isearch = tab.session.isearch.is_some();
        if had_isearch && let Some(isearch_query) = handle_isearch_key_stroke(tab, doc, stroke) {
            return KeyStrokeResult::IsearchHandled { isearch_query };
        }

        let prev_version = doc.version();
        let prev_words = doc.total_words();
        let prev_blocks = doc.non_empty_block_count();
        let prev_cursor = tab.session.cursor;
        let prev_block_type = (prev_cursor.block < doc.block_count())
            .then(|| doc.block(prev_cursor.block).data.block_type());
        let prev_selection = tab.session.selection();
        let had_selection = tab.session.mark.is_some();
        let had_prefix = tab.keymap.pending_prefix();
        let outcome = tab.keymap.dispatch(stroke);
        let now_prefix = tab.keymap.pending_prefix();

        let is_visual_vert = matches!(
            outcome,
            KeyOutcome::Command(
                EditorCommand::NextLine
                    | EditorCommand::PreviousLine
                    | EditorCommand::SelectNextLine
                    | EditorCommand::SelectPreviousLine
            )
        );
        if !is_visual_vert {
            tab.preferred_visual_x = None;
        }

        // Any non-isearch command exits active I-search cleanly before running.
        if had_isearch && !is_isearch_preserving_outcome(&outcome) {
            tab.session.isearch = None;
        }

        let (app_cmd, cleared_block_sel) = if !tab.selected_blocks.is_empty() {
            (
                None,
                handle_block_selection_outcome(doc, tab, stroke, &outcome, env),
            )
        } else {
            (handle_editor_outcome(doc, tab, &outcome, env), false)
        };

        if !env.typewriter_scroll {
            tab.scroll_caret_into_view(doc);
        }

        let mutated = doc.version() != prev_version;
        if mutated || tab.selected_blocks.is_empty() {
            tab.block_selection_anchor = None;
        }
        if mutated {
            let vis = tab.visible_block_range(doc);
            env.services.index_hub.set_active_viewport(vis);
        }
        let mutation = DocumentMutationInfo::from_edit(tab, doc);
        let cursor_moved = tab.session.cursor != prev_cursor;
        let trigger_evaluated = app_cmd.is_none() && (mutated || cursor_moved);
        let trigger = trigger_evaluated
            .then(|| check_trigger(doc, tab.session.cursor))
            .flatten();
        let trigger_update = trigger_evaluated.then_some(trigger);
        tab.active_word_ghost = env.services.predict_active_ghost(
            doc,
            &tab.session,
            env.spellcheck_enabled
                && trigger_update.as_ref().and_then(Option::as_ref).is_none(),
        );
        let now_block_type = (tab.session.cursor.block < doc.block_count())
            .then(|| doc.block(tab.session.cursor.block).data.block_type());
        let publish_mutation = should_publish_mutation(&MutationPublishCheck {
            mutated,
            outcome: &outcome,
            had_selection,
            prev_version,
            word_counts: (prev_words, mutation.word_count),
            block_counts: (prev_blocks, mutation.block_count),
            block_types: (prev_block_type, now_block_type),
        });
        KeyStrokeResult::Applied(KeyStrokeMutationSummary {
            mutation: publish_mutation.then_some(mutation),
            mutated_doc_id: mutated.then_some(tab.doc_id),
            cleared_block_sel,
            app_cmd,
            had_prefix,
            now_prefix,
            had_isearch,
            isearch_q: tab.session.isearch.as_ref().map(|s| s.query.clone()),
            trigger_update,
            caret_rect: tab.current_caret_rect(),
            selection_changed: tab.session.selection() != prev_selection,
            clipboard_write: std::mem::replace(&mut env.clipboard_write, KeyStrokeClipboard::None),
        })
    })
}

struct MutationPublishCheck<'a> {
    mutated: bool,
    outcome: &'a KeyOutcome,
    had_selection: bool,
    prev_version: u64,
    word_counts: (usize, usize),
    block_counts: (usize, usize),
    block_types: (Option<folio_core::BlockType>, Option<folio_core::BlockType>),
}

fn should_publish_mutation(check: &MutationPublishCheck<'_>) -> bool {
    let (prev_words, now_words) = check.word_counts;
    let (prev_blocks, now_blocks) = check.block_counts;
    let (prev_block_type, now_block_type) = check.block_types;
    check.mutated
        && (matches!(check.outcome, KeyOutcome::Command(_))
            || check.had_selection
            || is_outline_landmark(now_block_type)
            || is_outline_landmark(prev_block_type)
            || now_words != prev_words
            || now_blocks != prev_blocks
            || now_block_type != prev_block_type
            || check.prev_version <= 1
            || matches!(check.outcome, KeyOutcome::InsertText(s) if s.contains('\n') || s.contains(']')))
}

fn is_outline_landmark(block_type: Option<folio_core::BlockType>) -> bool {
    matches!(
        block_type,
        Some(
            folio_core::BlockType::Heading1
                | folio_core::BlockType::Heading2
                | folio_core::BlockType::Heading3
                | folio_core::BlockType::Heading4
                | folio_core::BlockType::Heading5
                | folio_core::BlockType::Heading6
                | folio_core::BlockType::SceneHeading
        )
    )
}

fn handle_isearch_key_stroke(
    tab: &mut LiveTabModel,
    doc: &DocumentBuffer,
    stroke: KeyStroke,
) -> Option<Option<String>> {
    let isearch_query = match stroke.key {
        Key::Enter if !stroke.mods.ctrl() && !stroke.mods.alt() => {
            // Accept the current match and exit I-search without inserting a newline.
            tab.session.isearch = None;
            None
        }
        Key::Escape => {
            if let Some(st) = tab.session.isearch.take() {
                tab.session.cursor = doc.clamp_pos(st.origin_cursor);
                tab.scroll_caret_into_view(doc);
            }
            None
        }
        Key::Char(c) if !stroke.mods.ctrl() && !stroke.mods.alt() && !stroke.mods.meta() => {
            tab.session.isearch_push_char(doc, c);
            tab.scroll_caret_into_view(doc);
            tab.session.isearch.as_ref().map(|s| s.query.clone())
        }
        Key::Space if !stroke.mods.ctrl() && !stroke.mods.alt() => {
            tab.session.isearch_push_char(doc, ' ');
            tab.scroll_caret_into_view(doc);
            tab.session.isearch.as_ref().map(|s| s.query.clone())
        }
        Key::Backspace => {
            tab.session.isearch_backspace(doc);
            tab.scroll_caret_into_view(doc);
            tab.session.isearch.as_ref().map(|s| s.query.clone())
        }
        _ => return None,
    };
    Some(isearch_query)
}

fn handle_editor_outcome(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    outcome: &KeyOutcome,
    env: &mut KeyStrokeEnv<'_>,
) -> Option<EditorCommand> {
    let viewport_width = env.viewport_width;
    match outcome {
        KeyOutcome::InsertText(s) => {
            insert_typed_text_at_cursor(doc, tab, s, env.writing.smart_quotes);
            None
        }
        KeyOutcome::PendingPrefix(_) | KeyOutcome::Unhandled => None,
        KeyOutcome::Command(EditorCommand::NextLine) => {
            doc.break_undo_chain();
            move_visual_vertical_in_tab(
                env.services,
                env.typo,
                doc,
                tab,
                VerticalMove {
                    delta: 1,
                    extend_selection: false,
                    viewport_width,
                },
            );
            None
        }
        KeyOutcome::Command(EditorCommand::PreviousLine) => {
            doc.break_undo_chain();
            move_visual_vertical_in_tab(
                env.services,
                env.typo,
                doc,
                tab,
                VerticalMove {
                    delta: -1,
                    extend_selection: false,
                    viewport_width,
                },
            );
            None
        }
        KeyOutcome::Command(EditorCommand::SelectNextLine) => {
            doc.break_undo_chain();
            move_visual_vertical_in_tab(
                env.services,
                env.typo,
                doc,
                tab,
                VerticalMove {
                    delta: 1,
                    extend_selection: true,
                    viewport_width,
                },
            );
            None
        }
        KeyOutcome::Command(EditorCommand::SelectPreviousLine) => {
            doc.break_undo_chain();
            move_visual_vertical_in_tab(
                env.services,
                env.typo,
                doc,
                tab,
                VerticalMove {
                    delta: -1,
                    extend_selection: true,
                    viewport_width,
                },
            );
            None
        }
        KeyOutcome::Command(EditorCommand::Yank) => {
            handle_yank(doc, tab, env);
            None
        }
        KeyOutcome::Command(cmd) => execute_editor_command(doc, tab, *cmd, env),
    }
}

fn handle_yank(doc: &mut DocumentBuffer, tab: &mut LiveTabModel, env: &mut KeyStrokeEnv<'_>) {
    let cur = doc.clamp_pos(tab.session.cursor);
    if matches!(
        doc.block(cur.block).data,
        BlockData::BibliographyEntry { .. }
    ) {
        return;
    }
    // Sync external OS clipboard changes into the top of the kill ring (Emacs
    // `interprogram-paste-function` semantics) before yanking. When pasting a
    // single-line link into active `[@` citation autocomplete, strip trailing
    // newlines/spaces so the trigger does not split across blocks.
    if let Some(raw_clip) = env.external_clipboard.take()
        && !raw_clip.is_empty()
    {
        let clip = if env.autocomplete_open && !raw_clip.trim().contains('\n') {
            raw_clip.trim().to_owned()
        } else {
            raw_clip
        };
        if !clip.is_empty() && tab.session.kill_ring.current() != Some(clip.as_str()) {
            tab.session.kill_ring.push(clip, false, false);
        }
    }
    let _ = tab.session.execute(doc, EditorCommand::Yank);
}

fn is_isearch_preserving_outcome(outcome: &KeyOutcome) -> bool {
    matches!(
        outcome,
        KeyOutcome::Command(
            EditorCommand::ISearchForward
                | EditorCommand::ISearchBackward
                | EditorCommand::KeyboardQuit
        ) | KeyOutcome::PendingPrefix(_)
    )
}

fn handle_block_selection_outcome(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    stroke: KeyStroke,
    outcome: &KeyOutcome,
    env: &mut KeyStrokeEnv<'_>,
) -> bool {
    let indices: Vec<usize> = tab.selected_blocks.iter().copied().collect();
    match outcome {
        KeyOutcome::Command(
            EditorCommand::DeleteBackwardChar | EditorCommand::DeleteForwardChar,
        ) => {
            let cur = tab.session.cursor;
            let out = doc.delete_blocks(&indices, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            true
        }
        KeyOutcome::Command(EditorCommand::KeyboardQuit) => {
            tab.selected_blocks.clear();
            true
        }
        KeyOutcome::Unhandled if matches!(stroke.key, Key::Escape) => {
            tab.selected_blocks.clear();
            true
        }
        KeyOutcome::Command(EditorCommand::CopyRegion) => {
            let (blocks, md) = crate::app::capture_blocks_from_doc(doc, &indices);
            env.write_blocks_clipboard(blocks, md);
            false
        }
        KeyOutcome::Command(EditorCommand::KillRegion) => {
            let (blocks, md) = crate::app::capture_blocks_from_doc(doc, &indices);
            env.write_blocks_clipboard(blocks, md);
            let cur = tab.session.cursor;
            let out = doc.delete_blocks(&indices, cur);
            tab.session.cursor = out.new_cursor;
            tab.session.clear_selection();
            tab.selected_blocks.clear();
            true
        }
        _ => false,
    }
}

fn execute_editor_command(
    doc: &mut DocumentBuffer,
    tab: &mut LiveTabModel,
    cmd: EditorCommand,
    env: &mut KeyStrokeEnv<'_>,
) -> Option<EditorCommand> {
    let cur = doc.clamp_pos(tab.session.cursor);
    let on_read_only_bib = matches!(
        doc.block(cur.block).data,
        BlockData::BibliographyEntry { .. }
    );
    if on_read_only_bib && is_buffer_mutating_command(cmd) {
        // Derived bibliography entries are read-only; allow navigation, copy, undo,
        // search, and app actions while ignoring local text edits.
        return None;
    }
    match tab.session.execute(doc, cmd) {
        CommandEffect::Handled => None,
        CommandEffect::CopiedToClipboard(copied) => {
            env.write_text_clipboard(copied);
            None
        }
        CommandEffect::AppAction(action) => Some(action),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use folio_core::BlockType;

    #[test]
    fn mid_word_mutation_publishes_for_outline_landmarks_but_skips_body_prose() {
        let mid_word = KeyOutcome::InsertText("x".into());
        for landmark in [
            BlockType::Heading1,
            BlockType::Heading2,
            BlockType::Heading3,
            BlockType::Heading4,
            BlockType::Heading5,
            BlockType::Heading6,
            BlockType::SceneHeading,
        ] {
            assert!(
                should_publish_mutation(&MutationPublishCheck {
                    mutated: true,
                    outcome: &mid_word,
                    had_selection: false,
                    prev_version: 5,
                    word_counts: (10, 10),
                    block_counts: (2, 2),
                    block_types: (Some(landmark), Some(landmark)),
                }),
                "{landmark:?} mid-word edit must publish mutation so Outline stays live"
            );
        }
        for body in [BlockType::Text, BlockType::Action, BlockType::Dialogue] {
            assert!(
                !should_publish_mutation(&MutationPublishCheck {
                    mutated: true,
                    outcome: &mid_word,
                    had_selection: false,
                    prev_version: 5,
                    word_counts: (10, 10),
                    block_counts: (2, 2),
                    block_types: (Some(body), Some(body)),
                }),
                "{body:?} mid-word edit with unchanged word count must keep fast path"
            );
        }
    }
}
