//! Snapshot inspection and independent differential recomputation oracles for `FolioApp` tests.

use super::app_state::TransclusionExpansionSnapshot;
use super::{FolioApp, FolioUiSnapshot, OverlaySnapshot, PaneSnapshot};
use crate::settings::PanelSettings;
use folio_core::{TransclusionSlotState, extract_headings};
use folio_spell::CheckContext;
use std::collections::HashMap;

#[derive(Default)]
struct ActiveDocBlocksSnapshot {
    blocks: Vec<(folio_core::BlockType, String)>,
    ids: Vec<u64>,
    annotations: Vec<folio_core::BlockAnnotations>,
    transclusions: Vec<(usize, Option<TransclusionExpansionSnapshot>)>,
}

impl FolioApp {
    /// Captures a read-only snapshot of observable UI state for stateful model-checking tests.
    pub fn inspect_ui_state(&self) -> FolioUiSnapshot {
        let panes = self
            .workspace
            .pane_rects()
            .into_iter()
            .map(|(pid, rect)| {
                let tab_slice = self.workspace.tabs_of(pid).unwrap_or(&[]);
                let tabs = tab_slice
                    .iter()
                    .map(|t| (t.title.clone(), t.is_dirty()))
                    .collect();
                let tab_save_states = tab_slice
                    .iter()
                    .map(|t| (t.tab_id, t.save_state))
                    .collect();
                let active_tab = self.workspace.active_tab_index_of(pid).unwrap_or(0);
                PaneSnapshot {
                    pane_id: pid,
                    rect,
                    tabs,
                    tab_save_states,
                    active_tab,
                }
            })
            .collect();
        let active_doc = self.active_document();
        let ActiveDocBlocksSnapshot {
            blocks: active_doc_blocks,
            ids: active_doc_block_ids,
            annotations: active_doc_block_annotations,
            transclusions: active_doc_transclusions,
        } = active_doc
            .map(|d| self.snapshot_active_doc_blocks(d))
            .unwrap_or_default();
        FolioUiSnapshot {
            panes,
            focused_pane: self.workspace.focused_pane,
            is_single_pane: self.workspace.is_single_pane(),
            active_doc_id: active_doc.map(|d| d.id),
            active_doc_title: active_doc.map(|d| d.title.clone()),
            active_doc_path: active_doc.and_then(|d| d.path.clone()),
            active_doc_dirty: active_doc.is_some_and(|d| d.dirty),
            active_doc_save_state: active_doc
                .map_or(folio_core::TabSaveState::Clean, |d| {
                    d.autosave_state.tab_save_state()
                }),
            active_doc_blocks,
            active_doc_block_ids,
            active_doc_block_annotations,
            active_doc_transclusions,
            active_doc_word_count: active_doc.map_or(0, |d| d.word_count),
            active_doc_paragraph_count: active_doc.map_or(0, |d| d.paragraph_count),
            active_scroll_percent: self
                .active_tab_model()
                .map(crate::doc_widget::LiveTabModel::progress_percent)
                .unwrap_or(0),
            words_typed_today: self.words_typed_today,
            active_doc_citation_style: active_doc.map(|d| d.citation_style),
            active_doc_placement: active_doc.map(|d| d.placement),
            active_doc_has_custom_citations: active_doc
                .is_some_and(|d| d.has_custom_citation_settings),
            active_doc_headings: active_doc
                .map(|d| {
                    d.headings
                        .iter()
                        .map(|h| (h.level, h.title.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            default_citation_style: self.settings.citation_style,
            default_placement: self.settings.placement,
            panels: PanelSettings {
                outline_open: self.settings.panels.outline_open,
                right_panel_open: self.settings.panels.right_panel_open,
            },
            left_drawer_tab: self.settings.left_drawer_tab,
            right_drawer_tab: self.settings.right_drawer_tab,
            overlays: OverlaySnapshot {
                settings_open: self.overlay.is_settings(),
                file_menu_open: self.overlay.is_file_menu(),
                is_dragging_tab: self.drag.is_tab(),
            },
            settings_tab: self.chrome.settings_tab,
            file_menu_sub: self.overlay.file_menu_submenu(),
            recent_files: self.settings.recent_files.clone(),
            spell_issue_count: if self.settings.spellcheck_enabled {
                self.services.spell_cache.doc_issues().len()
            } else {
                0
            },
            spell_issues: if self.settings.spellcheck_enabled {
                self.services
                    .spell_cache
                    .doc_issues()
                    .iter()
                    .map(|i| (i.block, i.raw_range.clone(), i.word.clone()))
                    .collect()
            } else {
                Vec::new()
            },
            status_toast: self.status_toast.clone(),
            persisted_settings: self.snapshot_settings(),
        }
    }

    fn snapshot_active_doc_blocks(&self, d: &super::OpenDocument) -> ActiveDocBlocksSnapshot {
        d.doc.read(|buf| {
            let mut blocks = Vec::with_capacity(buf.block_count());
            let mut ids = Vec::with_capacity(buf.block_count());
            let mut annotations = Vec::with_capacity(buf.block_count());
            for i in 0..buf.block_count() {
                let b = buf.block(i);
                blocks.push((b.data.block_type(), b.data.editable_text().into_owned()));
                ids.push(b.id);
                annotations.push(buf.block_annotations_or_empty(b.id).clone());
            }
            let mut transclusions: Vec<(usize, Option<TransclusionExpansionSnapshot>)> = buf
                .transclusions()
                .values()
                .filter_map(|slot| {
                    let span = buf.transclusion_span(slot.id)?;
                    let state = match &slot.state {
                        TransclusionSlotState::Pending => None,
                        TransclusionSlotState::Status(status) => Some(Err(status.clone())),
                        TransclusionSlotState::Resolved { .. } => Some(Ok(buf
                            .iter_blocks(span.clone())
                            .map(|cb| (cb.data.block_type(), cb.data.editable_text().into_owned()))
                            .collect())),
                    };
                    Some((span.start, state))
                })
                .collect();
            transclusions.sort_by_key(|(start, _)| *start);
            ActiveDocBlocksSnapshot {
                blocks,
                ids,
                annotations,
                transclusions,
            }
        })
    }

    /// Returns the fresh independent headings extracted directly from the active document buffer.
    pub fn recompute_active_headings(&self) -> Vec<(u8, String)> {
        self.active_document()
            .map(|d| {
                d.doc.read(|buf| {
                    extract_headings(buf)
                        .into_iter()
                        .map(|h| (h.level, h.title))
                        .collect()
                })
            })
            .unwrap_or_default()
    }

    /// Recomputes every `(block_idx, raw_range, word)` spelling + script-lint issue directly from
    /// the active `DocumentBuffer` using caller-supplied authoritative dictionary sets (so tests
    /// feed `ReferenceUiModel` sets instead of reading back from `SpellWorker`).
    pub fn recompute_active_spell_issues_with(
        &self,
        personal: &std::collections::HashSet<String>,
        session_ignore: &std::collections::HashSet<String>,
        cited_authors: &std::collections::HashSet<String>,
    ) -> Vec<(usize, std::ops::Range<usize>, String)> {
        if !self.settings.spellcheck_enabled {
            return Vec::new();
        }
        let Some(open) = self.active_document() else {
            return Vec::new();
        };
        let dict_empty = self.services.spell_dict.is_empty();
        let ctx = CheckContext {
            personal,
            session_ignore,
            cited_authors,
        };
        open.doc.read(|buf| {
            let snap = buf.snapshot();
            let mut script_by_block: HashMap<usize, Vec<folio_spell::DocSpellIssue>> =
                HashMap::new();
            for issue in folio_spell::compute_script_lints_uncached(&snap) {
                script_by_block.entry(issue.block).or_default().push(issue);
            }
            let mut out = Vec::new();
            for idx in 0..buf.block_count() {
                if buf.block(idx).transclusion_id.is_some() {
                    continue;
                }
                let dict_spans = if dict_empty {
                    Vec::new()
                } else {
                    folio_spell::check_block_spelling(
                        &buf.block(idx).data,
                        &self.services.spell_dict,
                        &ctx,
                    )
                    .0
                };
                let script_issues = script_by_block.remove(&idx).unwrap_or_default();
                merge_block_spell_and_script_issues(idx, dict_spans, &script_issues, &mut out);
            }
            out
        })
    }

    /// Recomputes every `(block_idx, raw_range, word)` spelling + script-lint issue directly from
    /// the active `DocumentBuffer`, bypassing `SharedSpellCache`.
    pub fn recompute_active_spell_issues(&self) -> Vec<(usize, std::ops::Range<usize>, String)> {
        let personal = self.services.spell_worker.personal();
        let ignore = self.services.spell_worker.session_ignore();
        let authors = self.services.spell_worker.cited_authors();
        self.recompute_active_spell_issues_with(&personal, &ignore, &authors)
    }
}

fn spell_issue_sort_rank(kind: folio_spell::SpellIssueKind) -> u8 {
    use folio_spell::{ScriptLintKind, SpellIssueKind};
    match kind {
        SpellIssueKind::Spelling => 0,
        SpellIssueKind::ScriptLint(ScriptLintKind::EmptyCharacterCue) => 1,
        SpellIssueKind::ScriptLint(ScriptLintKind::OrphanParenthetical) => 2,
        SpellIssueKind::ScriptLint(ScriptLintKind::SpeakerCasingDrift) => 3,
        SpellIssueKind::ScriptLint(ScriptLintKind::ConsecutiveSpaces) => 4,
    }
}

fn is_shadowed_by_script_lint(
    sp: &folio_spell::SpellSpan,
    script_issues: &[folio_spell::DocSpellIssue],
) -> bool {
    let drift = folio_spell::SpellIssueKind::ScriptLint(
        folio_spell::ScriptLintKind::SpeakerCasingDrift,
    );
    script_issues.iter().any(|lint| {
        lint.raw_range == sp.raw_range
            || (lint.kind == drift
                && lint.raw_range.start < sp.raw_range.end
                && sp.raw_range.start < lint.raw_range.end)
    })
}

fn merge_block_spell_and_script_issues(
    idx: usize,
    dict_spans: Vec<folio_spell::SpellSpan>,
    script_issues: &[folio_spell::DocSpellIssue],
    out: &mut Vec<(usize, std::ops::Range<usize>, String)>,
) {
    if script_issues.is_empty() {
        for sp in dict_spans {
            out.push((idx, sp.raw_range, sp.word));
        }
        return;
    }
    let mut merged: Vec<(std::ops::Range<usize>, String, folio_spell::SpellIssueKind)> =
        script_issues
            .iter()
            .map(|i| (i.raw_range.clone(), i.word.clone(), i.kind))
            .collect();
    for sp in dict_spans {
        if !is_shadowed_by_script_lint(&sp, script_issues) {
            merged.push((sp.raw_range, sp.word, sp.kind));
        }
    }
    merged.sort_by_key(|(r, _, k)| (r.start, r.end, spell_issue_sort_rank(*k)));
    merged.dedup_by(|a, b| a.0 == b.0 && a.2 == b.2);
    for (range, word, _) in merged {
        out.push((idx, range, word));
    }
}
