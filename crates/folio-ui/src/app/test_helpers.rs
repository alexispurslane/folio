//! Headless simulation and differential oracle helpers for `FolioApp` tests and PBT.

use super::{FolioApp, FolioUiSnapshot, Message, OverlaySnapshot, PaneSnapshot};
use crate::doc_widget::DocumentSignal;
use crate::render_list::{
    CitationFrameCtx, DocumentFrameParams, FrameRenderResources, PreparedDocumentFrame,
    SpellFrameParams, UiBlockCache, build_document_frame_with_citations,
};
use crate::settings::PanelSettings;
use crate::workspace::PaneId;
use folio_core::{BlockData, DocPos, EditOrigin, extract_headings, resolve_citation_label};
use folio_spell::CheckContext;
use iced::Task;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;

impl FolioApp {
    /// Opens `path` as a new tab in the currently focused pane (headless helper matching File -> Open).
    pub fn open_file_in_focused_pane(&mut self, path: PathBuf) -> Task<Message> {
        let pane = self.workspace.focused_pane;
        self.open_path_in_pane(pane, path)
    }

    /// Writes the active document directly to `path` without opening an OS file dialog.
    pub fn save_active_document_to_path(&mut self, path: PathBuf) -> Result<(), String> {
        let Some(doc_id) = self.active_doc_id() else {
            return Err("no active document".into());
        };
        self.ensure_citations_formatted_sync(doc_id);
        self.write_document_to_path(doc_id, path)
    }

    fn apply_active_pane_edit<F>(&mut self, clear_selection: bool, skip_unchanged: bool, edit: F)
    where
        F: FnOnce(&mut folio_core::DocumentBuffer, DocPos) -> Option<folio_core::EditOutcome>,
    {
        let pane_id = self.workspace.focused_pane;
        let Some(tab_arc) = self.active_tab_model() else {
            return;
        };
        let (doc_id, doc_handle, cursor) = {
            let Ok(tab) = tab_arc.lock() else {
                return;
            };
            (tab.doc_id, tab.doc.clone(), tab.session.cursor)
        };
        let Some((mutated, new_cursor, version, word_count, block_count)) =
            doc_handle.edit(EditOrigin::User, |buf| {
                let prev_ver = buf.version();
                let out = edit(buf, cursor)?;
                Some((
                    !skip_unchanged || buf.version() != prev_ver,
                    out.new_cursor,
                    out.version,
                    buf.total_words(),
                    buf.non_empty_block_count(),
                ))
            })
        else {
            return;
        };
        if let Ok(mut tab) = tab_arc.lock() {
            tab.session.cursor = new_cursor;
            if clear_selection {
                tab.session.clear_selection();
            }
        }
        if mutated {
            let _ = self.update(Message::Document(DocumentSignal::DocumentMutated {
                pane_id: pane_id.0,
                doc_id,
                version,
                word_count,
                block_count,
            }));
        }
    }

    /// Appends `snippet` to the last prose paragraph of the active document (creating a prose
    /// block after a heading-only untitled draft) and routes `DocumentSignal::DocumentMutated`.
    pub fn insert_text_in_active_pane(&mut self, snippet: &str) {
        self.apply_active_pane_edit(false, false, |buf, cursor| {
            let out = if let Some(para_idx) = (0..buf.block_count())
                .rev()
                .find(|&i| matches!(buf.block(i).data, BlockData::Text { .. }))
            {
                let end = DocPos::new(para_idx, buf.block(para_idx).data.editable_len());
                buf.replace_range(end..end, snippet, end)
            } else {
                let end_idx = buf.block_count();
                buf.insert_block(
                    end_idx,
                    BlockData::Text {
                        text: snippet.trim_start().into(),
                    },
                    cursor,
                )
            };
            Some(out)
        });
    }

    /// Appends a typed Markdown heading block to the active document and routes
    /// `DocumentSignal::DocumentMutated`.
    pub fn append_heading_in_active_pane(&mut self, level: u8, title: &str) {
        self.apply_active_pane_edit(false, false, |buf, cursor| {
            let end_idx = buf.block_count();
            Some(buf.insert_block(
                end_idx,
                BlockData::Heading {
                    level: level.clamp(1, 6),
                    text: title.into(),
                },
                cursor,
            ))
        });
    }

    /// Inserts `snippet` at `(block_idx, byte_offset)` inside the active document and routes
    /// `DocumentSignal::DocumentMutated` identically to live typing.
    pub fn type_in_block_at(&mut self, block_idx: usize, byte_offset: usize, snippet: &str) {
        self.apply_active_pane_edit(false, false, |buf, _| {
            if block_idx >= buf.block_count()
                || matches!(
                    buf.block(block_idx).data,
                    BlockData::Divider
                        | BlockData::Table { .. }
                        | BlockData::Image { .. }
                        | BlockData::BibliographyEntry { .. }
                )
            {
                return None;
            }
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.replace_range(pos..pos, snippet, pos))
        });
    }

    /// Invokes `DocumentBuffer::smart_enter` at `(block_idx, byte_offset)` in the active document
    /// and routes `DocumentSignal::DocumentMutated` identically to pressing Enter in the editor.
    pub fn press_enter_at(&mut self, block_idx: usize, byte_offset: usize) {
        self.apply_active_pane_edit(true, false, |buf, _| {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.smart_enter(pos, None))
        });
    }

    /// Invokes `DocumentBuffer::smart_backspace` at `(block_idx, byte_offset)` in the active
    /// document and routes `DocumentSignal::DocumentMutated` identically to pressing Backspace.
    pub fn press_backspace_at(&mut self, block_idx: usize, byte_offset: usize) {
        self.apply_active_pane_edit(true, true, |buf, _| {
            let pos = buf.clamp_pos(DocPos::new(block_idx, byte_offset));
            Some(buf.smart_backspace(pos, None))
        });
    }

    /// Reorders block `from` to index `to` in the active document through the same path as
    /// gripper drag-and-drop (`DocumentBuffer::move_block` + `mark_document_dirty` + citations).
    pub fn move_block_in_active_pane(&mut self, from: usize, to: usize) {
        let Some(tab_entry) = self
            .workspace
            .active_tab_of(self.workspace.focused_pane)
            .cloned()
        else {
            return;
        };
        let Some(tab_arc) = self.tab_models.get(&tab_entry.tab_id).cloned() else {
            return;
        };
        let mut moved = false;
        if let Ok(mut tab) = tab_arc.lock() {
            let doc_handle = tab.doc.clone();
            moved = doc_handle.edit(EditOrigin::User, |doc| {
                let prev_ver = doc.version();
                let cur = tab.session.cursor;
                let out = doc.move_block(from, to, cur);
                if doc.version() != prev_ver {
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.selected_blocks.clear();
                    true
                } else {
                    false
                }
            });
        }
        if moved {
            self.hovered_block = None;
            self.mark_document_dirty(tab_entry.doc_id);
        }
    }

    /// Deterministically waits for active spellcheck, search, citation, and queued writeback
    /// passes to finish and pumps `ConvergenceTick`.
    pub fn flush_background_workers_sync(&mut self) {
        for _ in 0..4 {
            for _ in 0..100_000 {
                let busy = self.services.spell_worker.has_pending_work()
                    || self.services.search_worker.has_pending_work()
                    || self.services.citation_worker.has_pending_work();
                if !busy {
                    break;
                }
                thread::yield_now();
            }
            let _ = self.update(Message::ConvergenceTick);
            if !self.services.spell_worker.has_pending_work()
                && !self.services.search_worker.has_pending_work()
                && !self.services.citation_worker.has_pending_work()
                && !self.services.index_hub.has_pending_writebacks()
            {
                break;
            }
        }
    }

    fn pane_frame_params(
        &self,
        pane_id: PaneId,
        tab: &crate::doc_widget::LiveTabModel,
        viewport_w: f32,
        viewport_h: f32,
    ) -> DocumentFrameParams {
        let labels_epoch = self.services.citation_cache.labels_epoch();
        let is_focused = self.workspace.focused_pane == pane_id;
        DocumentFrameParams {
            viewport_width: viewport_w.max(1.0),
            viewport_height: viewport_h.max(1.0),
            scroll_y: tab.scroll_y,
            scale_factor: 1.0,
            theme: self.theme,
            typo: self.typo.clone(),
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            typewriter_scroll: self.typewriter_scroll,
            ime_preedit: None,
            show_caret: is_focused
                && self.input.focused_editor_pane.load(Ordering::Acquire) == pane_id.0,
            drop_indicator_y: None,
            dragging_block: None,
            selected_blocks: tab.selected_blocks.clone(),
            image_dimensions: HashMap::new(),
            labels_epoch,
            spell: SpellFrameParams {
                cache: Some(Arc::clone(&self.services.spell_cache)),
                dict_epoch: self.services.spell_worker.dict_epoch(),
                enabled: self.spellcheck_enabled,
                focused_issue: is_focused
                    .then(|| self.focused_spell_issue.clone())
                    .flatten(),
                active_ghost: None,
            },
            search_highlights: {
                let ov = self.services.search_highlights.load_full();
                (ov.doc_id == tab.doc_id && !ov.is_empty()).then_some(ov)
            },
        }
    }

    fn with_pane_render_ctx<R, F>(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
        f: F,
    ) -> Option<R>
    where
        F: FnOnce(
            &mut folio_core::DocumentBuffer,
            &crate::doc_widget::LiveTabModel,
            &mut folio_typo::ParagraphLayoutEngine,
            &mut folio_typo::GlyphAtlas,
            &DocumentFrameParams,
            &dyn Fn(&[folio_core::CitationToken]) -> Option<String>,
        ) -> R,
    {
        let active_entry = self.workspace.active_tab_of(pane_id)?;
        let tab_arc = self.tab_models.get(&active_entry.tab_id)?;
        let tab = tab_arc.lock().ok()?;
        let mut layout_engine = self.services.layout.lock().ok()?;
        let mut atlas = self.services.atlas.0.lock().ok()?;
        let labels = self.services.citation_labels_for_doc(tab.doc_id);
        let params = self.pane_frame_params(pane_id, &tab, viewport_w, viewport_h);
        let resolve = |items: &[folio_core::CitationToken]| resolve_citation_label(items, &labels);
        Some(tab.doc.edit(EditOrigin::DerivedLayout, |doc| {
            f(
                doc,
                &tab,
                &mut layout_engine,
                &mut atlas,
                &params,
                &resolve,
            )
        }))
    }

    /// Renders `pane_id` through the real shared `UiBlockCache`, `SharedSpellCache`, and
    /// `SharedCitationCache`, returning the prepared frame for differential cache checking.
    pub fn render_pane_frame(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<PreparedDocumentFrame> {
        self.with_pane_render_ctx(
            pane_id,
            viewport_w,
            viewport_h,
            |doc, tab, layout_engine, atlas, params, resolve| {
                build_document_frame_with_citations(
                    doc,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas,
                        block_cache: &self.services.block_cache,
                    },
                    params,
                    CitationFrameCtx {
                        doc_id: tab.doc_id,
                        cache: Some(&self.services.citation_cache),
                        resolve,
                    },
                )
            },
        )
    }

    /// Renders `pane_id` twice on identical copies of its `DocumentBuffer`: once through the real
    /// shared `UiBlockCache` + `GlyphAtlas`, and once through a fresh uncached `UiBlockCache` +
    /// `GlyphAtlas`. Any cross-document generation collision or stale cached quad immediately
    /// causes `(cached, uncached)` to diverge!
    pub fn render_pane_cached_vs_uncached(
        &self,
        pane_id: PaneId,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<(PreparedDocumentFrame, PreparedDocumentFrame)> {
        self.with_pane_render_ctx(
            pane_id,
            viewport_w,
            viewport_h,
            |doc, tab, layout_engine, atlas, params, resolve| {
                let make_cite_ctx = || CitationFrameCtx {
                    doc_id: tab.doc_id,
                    cache: Some(&self.services.citation_cache),
                    resolve,
                };
                // Pass 1: warm the shared UiBlockCache and settle height estimates on the live buffer.
                let _ = build_document_frame_with_citations(
                    doc,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas,
                        block_cache: &self.services.block_cache,
                    },
                    params,
                    make_cite_ctx(),
                );

                // Pass 2 & 3: compare shared-cache render vs brand-new uncached render on IDENTICAL
                // DocumentBuffer snapshots so height-estimate drift in lookahead blocks cannot create
                // false divergence while any real cache bug diverges immediately.
                let mut doc_cached = doc.clone();
                let mut doc_uncached = doc.clone();
                let cached = build_document_frame_with_citations(
                    &mut doc_cached,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas,
                        block_cache: &self.services.block_cache,
                    },
                    params,
                    make_cite_ctx(),
                );
                let mut fresh_atlas = folio_typo::GlyphAtlas::new(2048, 2048);
                let fresh_cache = UiBlockCache::new();
                let uncached = build_document_frame_with_citations(
                    &mut doc_uncached,
                    &tab.session,
                    FrameRenderResources {
                        layout_engine,
                        math_engine: self.services.math.as_ref(),
                        atlas: &mut fresh_atlas,
                        block_cache: &fresh_cache,
                    },
                    params,
                    make_cite_ctx(),
                );
                (cached, uncached)
            },
        )
    }

    /// Captures a read-only snapshot of observable UI state for stateful model-checking tests.
    pub fn inspect_ui_state(&self) -> FolioUiSnapshot {
        let panes = self
            .workspace
            .pane_rects()
            .into_iter()
            .map(|(pid, rect)| {
                let tabs = self
                    .workspace
                    .tabs_of(pid)
                    .unwrap_or(&[])
                    .iter()
                    .map(|t| (t.title.clone(), t.dirty))
                    .collect();
                let active_tab = self.workspace.active_tab_index_of(pid).unwrap_or(0);
                PaneSnapshot {
                    pane_id: pid,
                    rect,
                    tabs,
                    active_tab,
                }
            })
            .collect();
        let active_doc = self.active_document();
        let active_doc_blocks = active_doc
            .map(|d| {
                d.doc.read(|buf| {
                    (0..buf.block_count())
                        .map(|i| {
                            let data = &buf.block(i).data;
                            (data.block_type(), data.editable_text().into_owned())
                        })
                        .collect()
                })
            })
            .unwrap_or_default();
        FolioUiSnapshot {
            panes,
            focused_pane: self.workspace.focused_pane,
            is_single_pane: self.workspace.is_single_pane(),
            active_doc_id: active_doc.map(|d| d.id),
            active_doc_title: active_doc.map(|d| d.title.clone()),
            active_doc_path: active_doc.and_then(|d| d.path.clone()),
            active_doc_dirty: active_doc.is_some_and(|d| d.dirty),
            active_doc_blocks,
            active_doc_word_count: active_doc.map_or(0, |d| d.word_count),
            active_doc_paragraph_count: active_doc.map_or(0, |d| d.paragraph_count),
            active_scroll_percent: self
                .active_tab_model()
                .and_then(|arc| arc.lock().ok().map(|t| t.progress_percent()))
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
            default_citation_style: self.citation_style,
            default_placement: self.placement,
            panels: PanelSettings {
                outline_open: self.chrome.outline_open,
                right_panel_open: self.chrome.right_panel_open,
            },
            left_drawer_tab: self.chrome.left_drawer_tab,
            right_drawer_tab: self.chrome.right_drawer_tab,
            overlays: OverlaySnapshot {
                settings_open: self.chrome.settings_open(),
                file_menu_open: self.chrome.file_menu_open(),
                is_dragging_tab: self.dragging_tab.is_some(),
            },
            settings_tab: self.chrome.settings_tab,
            file_menu_sub: self.chrome.file_menu_sub,
            recent_files: self.recent_files.clone(),
            spell_issue_count: if self.spellcheck_enabled {
                self.services.spell_cache.doc_issues().len()
            } else {
                0
            },
            spell_issues: if self.spellcheck_enabled {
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

    /// Recomputes every `(block_idx, raw_range, word)` spelling issue directly from the active
    /// `DocumentBuffer`, bypassing `SharedSpellCache`, as an independent differential oracle.
    pub fn recompute_active_spell_issues(&self) -> Vec<(usize, std::ops::Range<usize>, String)> {
        if !self.spellcheck_enabled || self.services.spell_dict.is_empty() {
            return Vec::new();
        }
        let Some(open) = self.active_document() else {
            return Vec::new();
        };
        let personal = self.services.spell_worker.personal();
        let ignore = self.services.spell_worker.session_ignore();
        let authors = self.services.spell_worker.cited_authors();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        open.doc.read(|buf| {
            let mut out = Vec::new();
            for idx in 0..buf.block_count() {
                let (spans, _) = folio_spell::check_block_spelling(
                    &buf.block(idx).data,
                    &self.services.spell_dict,
                    &ctx,
                );
                for sp in spans {
                    out.push((idx, sp.raw_range, sp.word));
                }
            }
            out
        })
    }
}
