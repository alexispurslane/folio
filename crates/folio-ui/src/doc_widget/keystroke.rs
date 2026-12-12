//! Shared keystroke execution and opt-in nanosecond keystroke-to-draw tracing.
//!
//! Both `DocumentWidget::update` (direct mode) and `FolioApp::update` (`FOLIO_MESSAGE_TYPING=1`
//! message-routed mode) execute `execute_key_stroke` so both paths share identical semantics.

use super::geometry::{
    VerticalMove, check_trigger, is_buffer_mutating_command, move_visual_vertical_in_tab,
    selected_blocks_to_markdown,
};
use super::{DocumentSignal, LiveTabModel, SharedRenderServices};
use folio_core::{
    BlockData, CitationTrigger, CommandEffect, DocPos, DocumentBuffer, EditOrigin, EditorCommand,
    Key, KeyOutcome, KeyPrefix, KeyStroke,
};
use folio_typo::{Rect, TypographyConfig};
use iced::advanced::Clipboard;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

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

    pub(crate) fn into_signal(self, pane_id: u64) -> DocumentSignal {
        DocumentSignal::DocumentMutated {
            pane_id,
            doc_id: self.doc_id,
            version: self.version,
            word_count: self.word_count,
            block_count: self.block_count,
        }
    }
}

pub(crate) struct KeyStrokeEnv<'a> {
    pub(crate) services: &'a SharedRenderServices,
    pub(crate) typo: &'a TypographyConfig,
    pub(crate) viewport_width: f32,
    pub(crate) autocomplete_open: bool,
    pub(crate) spellcheck_enabled: bool,
    pub(crate) typewriter_scroll: bool,
    pub(crate) clipboard: Option<&'a mut dyn Clipboard>,
    pub(crate) clipboard_write: Option<String>,
}

impl KeyStrokeEnv<'_> {
    fn write_clipboard(&mut self, text: String) {
        if let Some(cb) = self.clipboard.as_deref_mut() {
            cb.write(iced::advanced::clipboard::Kind::Standard, text);
        } else {
            self.clipboard_write = Some(text);
        }
    }
}

pub(crate) struct KeyStrokeMutationSummary {
    pub(crate) mutation: Option<DocumentMutationInfo>,
    pub(crate) cleared_block_sel: bool,
    pub(crate) app_cmd: Option<EditorCommand>,
    pub(crate) had_prefix: Option<KeyPrefix>,
    pub(crate) now_prefix: Option<KeyPrefix>,
    pub(crate) had_isearch: bool,
    pub(crate) isearch_q: Option<String>,
    pub(crate) trigger_update: Option<Option<CitationTrigger>>,
    pub(crate) caret_rect: Rect,
    pub(crate) selection_changed: bool,
    pub(crate) clipboard_write: Option<String>,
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
        tab.active_word_ghost = None;
        if !typewriter_scroll {
            tab.scroll_caret_into_view(doc);
        }
        let vis = tab.visible_block_range(doc);
        services.index_hub.set_active_viewport(vis);
        Some(DocumentMutationInfo::from_edit(tab, doc))
    })
}

pub(crate) fn insert_text_at_cursor(doc: &mut DocumentBuffer, tab: &mut LiveTabModel, s: &str) {
    let cur = doc.clamp_pos(tab.session.cursor);
    if matches!(
        doc.block(cur.block).data,
        BlockData::BibliographyEntry { .. }
    ) {
        // Derived bibliography entries are read-only; edits happen in prose citations.
    } else if matches!(
        doc.block(cur.block).data,
        BlockData::Image { .. } | BlockData::Video { .. } | BlockData::DocumentMetadata(_)
    ) {
        // Typing while an Image block is focused creates a Text block right below
        // instead of corrupting the image path.
        let out = doc.insert_block(cur.block + 1, BlockData::text(s), cur);
        tab.session.cursor = DocPos::new(out.new_cursor.block, s.len());
        tab.session.clear_selection();
    } else {
        tab.session.insert_text(doc, s);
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
        let trigger_update =
            (trigger_evaluated && (trigger.is_some() || env.autocomplete_open)).then_some(trigger);
        tab.active_word_ghost = env.services.predict_active_ghost(
            doc,
            &tab.session,
            env.spellcheck_enabled
                && trigger_update.as_ref().and_then(Option::as_ref).is_none(),
        );
        let publish_mutation = mutated
            && (matches!(outcome, KeyOutcome::Command(_))
                || had_selection
                || mutation.word_count != prev_words
                || mutation.block_count != prev_blocks
                || prev_version <= 1
                || matches!(&outcome, KeyOutcome::InsertText(s) if s.contains('\n') || s.contains(']')));
        KeyStrokeResult::Applied(KeyStrokeMutationSummary {
            mutation: publish_mutation.then_some(mutation),
            cleared_block_sel,
            app_cmd,
            had_prefix,
            now_prefix,
            had_isearch,
            isearch_q: tab.session.isearch.as_ref().map(|s| s.query.clone()),
            trigger_update,
            caret_rect: tab.last_caret_rect,
            selection_changed: tab.session.selection() != prev_selection,
            clipboard_write: env.clipboard_write.take(),
        })
    })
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
            insert_text_at_cursor(doc, tab, s);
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
    if let Some(cb) = env.clipboard.as_deref_mut()
        && let Some(raw_clip) = cb.read(iced::advanced::clipboard::Kind::Standard)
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
            let md = selected_blocks_to_markdown(doc, &indices);
            tab.session.kill_ring.push(md.clone(), false, false);
            env.write_clipboard(md);
            false
        }
        KeyOutcome::Command(EditorCommand::KillRegion) => {
            let md = selected_blocks_to_markdown(doc, &indices);
            tab.session.kill_ring.push(md.clone(), false, false);
            env.write_clipboard(md);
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
            env.write_clipboard(copied);
            None
        }
        CommandEffect::AppAction(action) => Some(action),
    }
}

// ---------------------------------------------------------------------------
// Opt-in keystroke-to-draw nanosecond tracer (`FOLIO_KEYSTROKE_TRACE=<csv>`)
// ---------------------------------------------------------------------------

struct PendingKeystrokeTrace {
    seq: u64,
    mode: &'static str,
    key_desc: String,
    t_event_ns: u64,
    t_applied_ns: Option<u64>,
}

struct TracerInner {
    next_seq: u64,
    pending: Option<PendingKeystrokeTrace>,
    writer: BufWriter<File>,
}

struct KeystrokeTracer {
    origin: Instant,
    inner: Mutex<TracerInner>,
}

static KEYSTROKE_TRACER: OnceLock<Option<KeystrokeTracer>> = OnceLock::new();

fn tracer() -> Option<&'static KeystrokeTracer> {
    KEYSTROKE_TRACER
        .get_or_init(|| {
            let path = std::env::var_os("FOLIO_KEYSTROKE_TRACE")?;
            if path.is_empty() {
                return None;
            }
            let file = File::create(path).ok()?;
            let mut writer = BufWriter::new(file);
            let _ = writeln!(writer, "seq,mode,key,event_to_apply_us,event_to_draw_us");
            let _ = writer.flush();
            Some(KeystrokeTracer {
                origin: Instant::now(),
                inner: Mutex::new(TracerInner {
                    next_seq: 0,
                    pending: None,
                    writer,
                }),
            })
        })
        .as_ref()
}

fn format_key_desc(stroke: KeyStroke) -> String {
    let mut prefix = String::new();
    if stroke.mods.ctrl() {
        prefix.push_str("C-");
    }
    if stroke.mods.alt() {
        prefix.push_str("M-");
    }
    if stroke.mods.meta() {
        prefix.push_str("S-");
    }
    match stroke.key {
        Key::Char(',') => format!("{prefix}comma"),
        Key::Char('\n') => format!("{prefix}newline"),
        Key::Char(c) => format!("{prefix}{c}"),
        other => format!("{prefix}{other:?}"),
    }
}

pub(crate) fn trace_keystroke_event(message_typing: bool, stroke: KeyStroke) {
    let Some(t) = tracer() else {
        return;
    };
    let t_event_ns = t.origin.elapsed().as_nanos() as u64;
    if let Ok(mut inner) = t.inner.lock() {
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.pending = Some(PendingKeystrokeTrace {
            seq,
            mode: if message_typing { "message" } else { "direct" },
            key_desc: format_key_desc(stroke),
            t_event_ns,
            t_applied_ns: None,
        });
    }
}

pub(crate) fn trace_keystroke_applied() {
    let Some(t) = tracer() else {
        return;
    };
    let t_applied_ns = t.origin.elapsed().as_nanos() as u64;
    if let Ok(mut inner) = t.inner.lock()
        && let Some(ref mut pending) = inner.pending
    {
        pending.t_applied_ns = Some(t_applied_ns);
    }
}

pub(crate) fn trace_keystroke_draw_done() {
    let Some(t) = tracer() else {
        return;
    };
    let t_draw_done_ns = t.origin.elapsed().as_nanos() as u64;
    if let Ok(mut inner) = t.inner.lock()
        && inner.pending.as_ref().is_some_and(|p| p.t_applied_ns.is_some())
        && let Some(pending) = inner.pending.take()
        && let Some(t_applied_ns) = pending.t_applied_ns
    {
        let event_to_apply_us = t_applied_ns.saturating_sub(pending.t_event_ns) as f64 / 1_000.0;
        let event_to_draw_us = t_draw_done_ns.saturating_sub(pending.t_event_ns) as f64 / 1_000.0;
        let _ = writeln!(
            inner.writer,
            "{},{},{},{:.3},{:.3}",
            pending.seq, pending.mode, pending.key_desc, event_to_apply_us, event_to_draw_us
        );
        let _ = inner.writer.flush();
    }
}
