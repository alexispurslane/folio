//! Custom Iced `Widget` hosting the direct `wgpu` `DocumentPrimitive`.
//!
//! Handles click-drag selection (char, double-click word, triple-click block, Shift+click),
//! visual wrapped-line vertical navigation, hover block tracking for the Notion-style left
//! drag gripper & bottom `+` inserter, right-click context menus, external OS clipboard sync,
//! auto-scroll, and IME input on the hot path without rebuilding Iced's view tree per keystroke.

use crate::render_list::{
    DocumentFrameParams, FocusDimmingMode, SpellFrameParams, UiBlockCache, VisibleBlockRect,
    VisibleCitationRect, VisibleImageRect, block_content_insets, build_document_frame,
    citation_popup_rect,
};
use crate::theme::PaperTheme;
use crate::wgpu_doc::{DocumentPrimitive, SharedGlyphAtlas};
use arc_swap::ArcSwap;
use folio_core::{
    BlockData, CitationTrigger, CommandEffect, DocPos, DocumentBuffer, DocumentSnapshot,
    EditorCommand, EditorSession, Key, KeyOutcome, KeyPrefix, KeyStroke, KeymapDispatcher,
    KeymapMode, detect_active_citation_trigger, project_block_data, resolve_citation_label,
    word_range_at,
};
use folio_spell::{
    ActiveWordGhost, CheckContext, SharedSpellCache, SpellDictionary, SpellJob, SpellWorker,
    predict_word_ghost, word_ending_at,
};
use folio_typo::{
    AlignmentMode, ArticleFont, BlockCacheKey, MathLayoutEngine, ParagraphLayoutEngine, RasterMode,
    Rect, TypographyConfig, effective_block_typography,
};
use iced::advanced::input_method;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::keyboard::{self, key::Named};
use iced::mouse;
use iced::{Element, Event, Length, Rectangle, Size};
use iced_wgpu::primitive::Renderer as PrimitiveRenderer;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Cross-boundary events emitted from `DocumentWidget` up to the Iced shell ONLY when
/// app chrome (hover block change, right-click menu, autocomplete, drawers, splits, stats)
/// needs updating.
#[derive(Debug, Clone)]
pub enum DocumentSignal {
    Focused {
        pane_id: u64,
    },
    Unfocused {
        pane_id: u64,
    },
    HoverChanged {
        pane_id: u64,
        hovered: Option<VisibleBlockRect>,
    },
    CitationHoverChanged {
        pane_id: u64,
        hovered: Option<VisibleCitationRect>,
    },
    BlockDragMoved {
        pane_id: u64,
        window_y: f32,
    },
    BlockDragReleased {
        pane_id: u64,
    },
    BlockSelectionMenuRequested {
        pane_id: u64,
        anchor_block: usize,
    },
    BlockSelectionCleared {
        pane_id: u64,
    },
    ViewportChanged {
        pane_id: u64,
    },
    ContextMenuRequested {
        pane_id: u64,
        pane_local_x: f32,
        pane_local_y: f32,
        has_selection: bool,
        click_pos: DocPos,
    },
    StepSpellingIssue {
        pane_id: u64,
        forward: bool,
    },
    ClearSpellFocus {
        pane_id: u64,
    },
    AppCommand {
        pane_id: u64,
        command: EditorCommand,
    },
    CitationTriggerChanged {
        pane_id: u64,
        trigger: Option<CitationTrigger>,
        caret_rect: Rect,
    },
    AcceptCitationAutocomplete {
        pane_id: u64,
    },
    CloseAutocomplete {
        pane_id: u64,
    },
    AutocompleteMove {
        pane_id: u64,
        delta: isize,
    },
    DocumentMutated {
        pane_id: u64,
        doc_id: u64,
        version: u64,
        word_count: usize,
        block_count: usize,
    },
    StatusChanged {
        pane_id: u64,
        prefix: Option<KeyPrefix>,
        isearch_query: Option<String>,
    },
}

#[derive(Debug, Clone)]
enum SelectionDragMode {
    Char(DocPos),
    Word { block: usize, anchor: Range<usize> },
    Block { anchor_block: usize },
}

/// Shared mutable document & per-tab editor state manipulated directly by `DocumentWidget`
/// on the hot typing and pointer path.
pub struct LiveTabModel {
    pub doc_id: u64,
    pub doc: Arc<Mutex<DocumentBuffer>>,
    pub session: EditorSession,
    pub keymap: KeymapDispatcher,
    pub scroll_y: f64,
    pub last_viewport_width: f32,
    pub last_viewport_height: f32,
    pub canvas_origin_x: f32,
    pub canvas_origin_y: f32,
    pub last_pointer_window_y: f32,
    pub last_pointer_window_pos: iced::Point,
    pub ime_preedit: Option<String>,
    pub last_caret_rect: Rect,
    pub visible_blocks: Vec<VisibleBlockRect>,
    pub visible_images: Vec<VisibleImageRect>,
    pub visible_citations: Vec<VisibleCitationRect>,
    pub images_layout_epoch: u64,
    pub last_drawn_scroll_y: f64,
    pub selected_blocks: BTreeSet<usize>,
    pub hovered_block: Option<usize>,
    pub hovered_citation: Option<VisibleCitationRect>,
    pub active_word_ghost: Option<ActiveWordGhost>,
    drag_selection: Option<SelectionDragMode>,
    last_click_time: Option<Instant>,
    last_click_pos: (f32, f32),
    click_streak: u8,
    current_modifiers: keyboard::Modifiers,
    preferred_visual_x: Option<f32>,
}

impl LiveTabModel {
    pub fn new(doc_id: u64, doc: Arc<Mutex<DocumentBuffer>>, mode: KeymapMode) -> Self {
        Self {
            doc_id,
            doc,
            session: EditorSession::new(),
            keymap: KeymapDispatcher::new(mode),
            scroll_y: 0.0,
            last_viewport_width: 1200.0,
            last_viewport_height: 800.0,
            canvas_origin_x: 0.0,
            canvas_origin_y: 0.0,
            last_pointer_window_y: 0.0,
            last_pointer_window_pos: iced::Point::ORIGIN,
            ime_preedit: None,
            last_caret_rect: Rect {
                x: 48.0,
                y: 48.0,
                width: 2.0,
                height: 28.0,
            },
            visible_blocks: Vec::new(),
            visible_images: Vec::new(),
            visible_citations: Vec::new(),
            images_layout_epoch: 0,
            last_drawn_scroll_y: 0.0,
            selected_blocks: BTreeSet::new(),
            hovered_block: None,
            hovered_citation: None,
            active_word_ghost: None,
            drag_selection: None,
            last_click_time: None,
            last_click_pos: (0.0, 0.0),
            click_streak: 0,
            current_modifiers: keyboard::Modifiers::empty(),
            preferred_visual_x: None,
        }
    }

    /// Computes reading/editing progress through the document as `0..=100`.
    pub fn progress_percent(&self) -> u8 {
        let Ok(doc) = self.doc.lock() else {
            return 0;
        };
        let max_scroll = (doc.total_height() - f64::from(self.last_viewport_height) + 96.0).max(0.0);
        if max_scroll > 24.0 {
            ((self.scroll_y / max_scroll).clamp(0.0, 1.0) * 100.0).round() as u8
        } else {
            let n = doc.block_count();
            if n <= 1 {
                let len = doc.block_text_len(0);
                if len == 0 {
                    0
                } else {
                    ((self.session.cursor.offset.min(len) as f64 / len as f64) * 100.0).round() as u8
                }
            } else {
                let frac = self.session.cursor.block as f64 / (n - 1) as f64;
                (frac.clamp(0.0, 1.0) * 100.0).round() as u8
            }
        }
    }

    /// Computes the drop insertion index and horizontal indicator Y coordinate for gripper drag.
    pub fn compute_block_drop_target(&self, local_y: f32, total_blocks: usize) -> (usize, f32) {
        if self.visible_blocks.is_empty() {
            return (0, 48.0);
        }
        for br in &self.visible_blocks {
            let mid_y = br.y + br.height * 0.5;
            if local_y < mid_y {
                return (br.block_idx, br.y - 2.0);
            }
        }
        let last = self.visible_blocks.last().unwrap();
        let idx = (last.block_idx + 1).min(total_blocks);
        (idx, last.y + last.height - 6.0)
    }

    /// Ensures the caret remains comfortably inside `[36.0, viewport_height - 52.0]`.
    pub fn scroll_caret_into_view(&mut self, doc: &DocumentBuffer) {
        let block_y = doc.block_y_offset(self.session.cursor.block) + 48.0;
        let block_h = f64::from(doc.block(self.session.cursor.block).height());
        let vh = f64::from(self.last_viewport_height.max(120.0));
        let top_margin = 36.0;
        let bot_margin = 56.0;

        if block_y - self.scroll_y < top_margin {
            self.scroll_y = (block_y - top_margin).max(0.0);
        } else if (block_y + block_h.min(vh * 0.5)) - self.scroll_y > vh - bot_margin {
            let target = (block_y + block_h.min(vh * 0.5)) - (vh - bot_margin);
            let max_scroll = (doc.total_height() - vh + 200.0).max(0.0);
            self.scroll_y = target.clamp(0.0, max_scroll);
        }
    }
}

/// Shared rendering services owned by the application and borrowed during widget draw/hit-test.
pub struct SharedRenderServices {
    pub layout: Mutex<ParagraphLayoutEngine>,
    pub math: Option<MathLayoutEngine>,
    pub atlas: SharedGlyphAtlas,
    pub block_cache: Arc<UiBlockCache>,
    pub inline_citation_labels: ArcSwap<HashMap<u64, Arc<HashMap<String, String>>>>,
    pub labels_epoch: AtomicU64,
    pub image_dimensions: ArcSwap<HashMap<String, (u32, u32)>>,
    pub observed_scale: Arc<AtomicU32>,
    pub spell_dict: Arc<SpellDictionary>,
    pub spell_cache: Arc<SharedSpellCache>,
    pub spell_worker: SpellWorker,
    pub spell_dict_epoch: AtomicU64,
    pub spell_personal: ArcSwap<HashSet<String>>,
    pub spell_ignore: ArcSwap<HashSet<String>>,
    pub spell_cited_authors: ArcSwap<HashSet<String>>,
}

impl SharedRenderServices {
    /// Returns the resolved inline citation label map for `doc_id` (empty if none formatted yet).
    pub fn citation_labels_for_doc(&self, doc_id: u64) -> Arc<HashMap<String, String>> {
        self.inline_citation_labels
            .load()
            .get(&doc_id)
            .cloned()
            .unwrap_or_else(|| Arc::new(HashMap::new()))
    }

    /// Queues an off-UI-thread viewport-first spellcheck pass over `snapshot`.
    pub fn submit_spell_job(
        &self,
        snapshot: DocumentSnapshot,
        viewport_blocks: Range<usize>,
        enabled: bool,
    ) {
        self.spell_worker.submit(SpellJob {
            snapshot,
            viewport_blocks,
            dict_epoch: self.spell_dict_epoch.load(Ordering::Acquire),
            personal: self.spell_personal.load_full(),
            session_ignore: self.spell_ignore.load_full(),
            cited_authors: self.spell_cited_authors.load_full(),
            enabled,
        });
    }

    /// Computes an inline completion or autocorrect ghost for the word directly behind the caret.
    pub fn predict_active_ghost(
        &self,
        doc: &DocumentBuffer,
        session: &EditorSession,
        enabled: bool,
    ) -> Option<ActiveWordGhost> {
        if !enabled || self.spell_dict.is_empty() || session.selection().is_some() {
            return None;
        }
        let pos = doc.clamp_pos(session.cursor);
        let block = doc.block(pos.block);
        let (prev_word, cur_word) = word_ending_at(&block.data, pos.offset)?;
        let personal = self.spell_personal.load();
        let ignore = self.spell_ignore.load();
        let authors = self.spell_cited_authors.load();
        let ctx = CheckContext {
            personal: &personal,
            session_ignore: &ignore,
            cited_authors: &authors,
        };
        let ngrams = self.spell_cache.ngrams();
        predict_word_ghost(
            pos.block,
            prev_word.as_deref(),
            &cur_word,
            &self.spell_dict,
            &ngrams,
            &ctx,
        )
    }
}

/// Custom Iced widget rendering a two-level typed-block document via direct `wgpu` `Primitive`.
pub struct DocumentWidget<Message> {
    pub pane_id: u64,
    pub is_focused: bool,
    pub accepts_keyboard: bool,
    pub autocomplete_open: bool,
    pub block_menu_open: bool,
    pub block_drag_pending: bool,
    pub block_drag_active: Option<usize>,
    pub drop_indicator_y: Option<f32>,
    pub spellcheck_enabled: bool,
    pub focused_spell_issue: Option<(usize, Range<usize>)>,
    pub tab: Arc<Mutex<LiveTabModel>>,
    pub services: Arc<SharedRenderServices>,
    pub theme: PaperTheme,
    pub typo: TypographyConfig,
    pub raster_mode: RasterMode,
    pub focus_dimming: FocusDimmingMode,
    pub typewriter_scroll: bool,
    pub on_signal: Box<dyn Fn(DocumentSignal) -> Message>,
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for DocumentWidget<Message>
where
    Renderer: iced::advanced::graphics::core::Renderer + PrimitiveRenderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fill)
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();

        if self.accepts_keyboard
            && let Ok(tab) = self.tab.lock()
        {
            let r = tab.last_caret_rect;
            shell.request_input_method(&input_method::InputMethod::Enabled {
                cursor: Rectangle {
                    x: bounds.x + r.x,
                    y: bounds.y + r.y,
                    width: r.width.max(2.0),
                    height: r.height.max(16.0),
                },
                purpose: input_method::Purpose::Normal,
                preedit: tab.ime_preedit.as_ref().map(|content| input_method::Preedit {
                    content: content.clone(),
                    selection: None,
                    text_size: Some(iced::Pixels(self.typo.font_size_px)),
                }),
            });
        }

        match event {
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                if let Ok(mut tab) = self.tab.lock() {
                    tab.current_modifiers = *mods;
                }
            }

            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let pointer_in_pane = cursor.is_over(bounds)
                    || self
                        .tab
                        .lock()
                        .ok()
                        .is_some_and(|t| bounds.contains(t.last_pointer_window_pos));
                if !pointer_in_pane {
                    return;
                }
                let dy = match *delta {
                    mouse::ScrollDelta::Lines { y, .. } => -f64::from(y) * 54.0,
                    mouse::ScrollDelta::Pixels { y, .. } => -f64::from(y),
                };
                let (hovered_after, cit_hovered_after, needs_viewport_sync) =
                    if let Ok(mut tab) = self.tab.lock() {
                        let doc_arc = Arc::clone(&tab.doc);
                        let mut sync_images = false;
                        if let Ok(doc) = doc_arc.lock() {
                            let old_scroll = tab.scroll_y;
                            let max_scroll =
                                (doc.total_height() - f64::from(bounds.height) + 200.0).max(0.0);
                            tab.scroll_y = (tab.scroll_y + dy).clamp(0.0, max_scroll);
                            let applied_dy = (tab.scroll_y - old_scroll) as f32;
                            if applied_dy.abs() > 0.01 {
                                for img in &mut tab.visible_images {
                                    img.y -= applied_dy;
                                }
                                for br in &mut tab.visible_blocks {
                                    br.y -= applied_dy;
                                    br.grip_y -= applied_dy;
                                }
                                for cit in &mut tab.visible_citations {
                                    cit.y -= applied_dy;
                                }
                                let doc_top = (tab.scroll_y - 48.0).max(0.0);
                                let vis =
                                    doc.visible_blocks(doc_top, f64::from(bounds.height) + 180.0);
                                let has_vis_image = vis.into_iter().any(|idx| {
                                    matches!(doc.block(idx).data, BlockData::Image { .. })
                                });
                                sync_images = !tab.visible_images.is_empty() || has_vis_image;
                            }
                            shell.request_redraw();
                            shell.capture_event();
                        }
                        (
                            tab.hovered_block.take(),
                            tab.hovered_citation.take(),
                            sync_images,
                        )
                    } else {
                        (None, None, false)
                    };
                if hovered_after.is_some() {
                    shell.publish((self.on_signal)(DocumentSignal::HoverChanged {
                        pane_id: self.pane_id,
                        hovered: None,
                    }));
                }
                if cit_hovered_after.is_some() {
                    shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                        pane_id: self.pane_id,
                        hovered: None,
                    }));
                }
                if needs_viewport_sync {
                    shell.publish((self.on_signal)(DocumentSignal::ViewportChanged {
                        pane_id: self.pane_id,
                    }));
                }
            }

            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                if let Ok(mut tab) = self.tab.lock() {
                    tab.last_pointer_window_y = position.y;
                    tab.last_pointer_window_pos = *position;
                }
                if self.block_drag_pending {
                    shell.publish((self.on_signal)(DocumentSignal::BlockDragMoved {
                        pane_id: self.pane_id,
                        window_y: position.y,
                    }));
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
                // Check if currently drag-selecting text.
                let is_dragging = self
                    .tab
                    .lock()
                    .ok()
                    .is_some_and(|t| t.drag_selection.is_some());
                if is_dragging {
                    if let Some(abs_pos) = cursor.position() {
                        let local_x = abs_pos.x - bounds.x;
                        let local_y = abs_pos.y - bounds.y;
                        self.handle_drag_move(local_x, local_y, bounds.width, bounds.height);
                        shell.request_redraw();
                        shell.capture_event();
                    }
                    return;
                }

                // Update hovered block and inline citation only when crossing boundaries.
                if let Some(pos) = cursor.position_in(bounds) {
                    let mut emit_change: Option<Option<VisibleBlockRect>> = None;
                    let mut emit_cit_change: Option<Option<VisibleCitationRect>> = None;
                    if let Ok(mut tab) = self.tab.lock() {
                        // Sticky control apron: keep the currently hovered block active while
                        // the pointer is moving onto its left drag gripper OR its bottom `+` bar
                        // so moving down to click `+` never flips hover to the next block early.
                        let sticky_current = tab.hovered_block.and_then(|cur_idx| {
                            tab.visible_blocks
                                .iter()
                                .copied()
                                .find(|br| br.block_idx == cur_idx)
                                .filter(|br| {
                                    let on_left_grip = pos.x >= (br.x - 52.0).max(0.0)
                                        && pos.x <= br.x + 8.0
                                        && pos.y >= br.y - 4.0
                                        && pos.y <= br.y + br.height + 4.0;
                                    let on_bottom_plus = pos.x >= br.x
                                        && pos.x <= br.x + br.width
                                        && pos.y >= br.y + br.height - 16.0
                                        && pos.y <= br.y + br.height + 12.0;
                                    on_left_grip || on_bottom_plus
                                })
                        });

                        let found = sticky_current.or_else(|| {
                            let last_idx = tab.visible_blocks.len().saturating_sub(1);
                            tab.visible_blocks
                                .iter()
                                .enumerate()
                                .find_map(|(i, &br)| {
                                    let extra_bot = if i == last_idx { 16.0 } else { 0.0 };
                                    let in_x = pos.x >= (br.x - 52.0).max(0.0)
                                        && pos.x <= br.x + br.width + 20.0;
                                    let in_y =
                                        pos.y >= br.y && pos.y < br.y + br.height + extra_bot;
                                    (in_x && in_y).then_some(br)
                                })
                        });
                        let new_idx = found.map(|b| b.block_idx);
                        if new_idx != tab.hovered_block {
                            tab.hovered_block = new_idx;
                            emit_change = Some(found);
                        }

                        // Wikipedia-style inline citation hover card hit-testing with sticky
                        // bridge apron so moving the pointer onto the card keeps it open.
                        let direct_cit = tab
                            .visible_citations
                            .iter()
                            .find(|c| {
                                pos.x >= c.x - 2.0
                                    && pos.x <= c.x + c.width + 2.0
                                    && pos.y >= c.y - 2.0
                                    && pos.y <= c.y + c.height + 2.0
                            })
                            .cloned();

                        let next_cit = direct_cit.or_else(|| {
                            tab.hovered_citation.as_ref().and_then(|cur| {
                                let (cx, cy, cw, ch) =
                                    citation_popup_rect(cur, bounds.width, bounds.height);
                                let in_card = pos.x >= cx - 6.0
                                    && pos.x <= cx + cw + 6.0
                                    && pos.y >= cy - 10.0
                                    && pos.y <= cy + ch + 10.0;
                                let min_y = cy.min(cur.y);
                                let max_y = (cy + ch).max(cur.y + cur.height);
                                let in_bridge = pos.x >= cur.x.min(cx) - 4.0
                                    && pos.x <= (cur.x + cur.width).max(cx + cw) + 4.0
                                    && pos.y >= min_y - 4.0
                                    && pos.y <= max_y + 4.0;
                                (in_card || in_bridge).then(|| cur.clone())
                            })
                        });

                        let cit_changed = match (&next_cit, &tab.hovered_citation) {
                            (None, None) => false,
                            (Some(a), Some(b)) => a.block_idx != b.block_idx || a.keys != b.keys,
                            _ => true,
                        };
                        if cit_changed {
                            tab.hovered_citation = next_cit.clone();
                            emit_cit_change = Some(next_cit);
                        }
                    }
                    if let Some(hovered) = emit_change {
                        shell.publish((self.on_signal)(DocumentSignal::HoverChanged {
                            pane_id: self.pane_id,
                            hovered,
                        }));
                    }
                    if let Some(hovered) = emit_cit_change {
                        shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                            pane_id: self.pane_id,
                            hovered,
                        }));
                    }
                }
            }

            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    if !self.is_focused || !self.accepts_keyboard {
                        shell.publish((self.on_signal)(DocumentSignal::Focused {
                            pane_id: self.pane_id,
                        }));
                    }
                    let cleared_cit = self
                        .tab
                        .lock()
                        .ok()
                        .is_some_and(|mut t| t.hovered_citation.take().is_some());
                    if cleared_cit {
                        shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                            pane_id: self.pane_id,
                            hovered: None,
                        }));
                    }
                    let cleared_blocks = self.handle_left_press(pos.x, pos.y, bounds.width);
                    if cleared_blocks || self.block_menu_open {
                        shell.publish((self.on_signal)(DocumentSignal::BlockSelectionCleared {
                            pane_id: self.pane_id,
                        }));
                    }
                    if self.focused_spell_issue.is_some() {
                        shell.publish((self.on_signal)(DocumentSignal::ClearSpellFocus {
                            pane_id: self.pane_id,
                        }));
                    }
                    shell.request_redraw();
                    shell.capture_event();
                } else if self.accepts_keyboard
                    && cursor
                        .position()
                        .is_some_and(|pt| pt.x >= bounds.x + bounds.width && pt.y >= bounds.y)
                {
                    shell.publish((self.on_signal)(DocumentSignal::Unfocused {
                        pane_id: self.pane_id,
                    }));
                }
            }

            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if self.block_drag_pending {
                    shell.publish((self.on_signal)(DocumentSignal::BlockDragReleased {
                        pane_id: self.pane_id,
                    }));
                    shell.request_redraw();
                    shell.capture_event();
                    return;
                }
                let mut open_block_menu_anchor: Option<usize> = None;
                if let Ok(mut tab) = self.tab.lock()
                    && tab.drag_selection.take().is_some()
                {
                    if !tab.selected_blocks.is_empty() {
                        open_block_menu_anchor = tab.selected_blocks.iter().next_back().copied();
                        if let Some(anchor) = open_block_menu_anchor {
                            tab.hovered_block = Some(anchor);
                        }
                    } else if tab.session.mark == Some(tab.session.cursor) {
                        tab.session.clear_selection();
                    }
                    shell.request_redraw();
                }
                if let Some(anchor_block) = open_block_menu_anchor {
                    shell.publish((self.on_signal)(
                        DocumentSignal::BlockSelectionMenuRequested {
                            pane_id: self.pane_id,
                            anchor_block,
                        },
                    ));
                }
            }

            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) => {
                if let Some(pos) = cursor.position_in(bounds) {
                    if !self.is_focused || !self.accepts_keyboard {
                        shell.publish((self.on_signal)(DocumentSignal::Focused {
                            pane_id: self.pane_id,
                        }));
                    }
                    let (has_selection, click_pos) =
                        self.handle_right_press(pos.x, pos.y, bounds.width);
                    shell.request_redraw();
                    shell.publish((self.on_signal)(DocumentSignal::ContextMenuRequested {
                        pane_id: self.pane_id,
                        pane_local_x: pos.x,
                        pane_local_y: pos.y,
                        has_selection,
                        click_pos,
                    }));
                    shell.capture_event();
                }
            }

            Event::InputMethod(ime_ev) if self.accepts_keyboard => match ime_ev {
                input_method::Event::Preedit(text, _) => {
                    if let Ok(mut tab) = self.tab.lock() {
                        tab.ime_preedit = (!text.is_empty()).then(|| text.clone());
                        shell.request_redraw();
                        shell.capture_event();
                    }
                }
                input_method::Event::Commit(text) => {
                    if !text.is_empty() {
                        self.apply_text_insert(text, shell);
                        shell.request_redraw();
                        shell.capture_event();
                    }
                }
                input_method::Event::Closed => {
                    if let Ok(mut tab) = self.tab.lock() {
                        tab.ime_preedit = None;
                        shell.request_redraw();
                    }
                }
                input_method::Event::Opened => {}
            },

            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) if self.accepts_keyboard => {
                let cleared_cit = if let Ok(mut tab) = self.tab.lock() {
                    tab.current_modifiers = *modifiers;
                    tab.hovered_citation.take().is_some()
                } else {
                    false
                };
                if cleared_cit {
                    shell.publish((self.on_signal)(DocumentSignal::CitationHoverChanged {
                        pane_id: self.pane_id,
                        hovered: None,
                    }));
                }
                if self.autocomplete_open {
                    match key {
                        keyboard::Key::Named(Named::Tab) | keyboard::Key::Named(Named::Enter) => {
                            shell.publish((self.on_signal)(
                                DocumentSignal::AcceptCitationAutocomplete {
                                    pane_id: self.pane_id,
                                },
                            ));
                            shell.capture_event();
                            return;
                        }
                        keyboard::Key::Named(Named::Escape) => {
                            shell.publish((self.on_signal)(DocumentSignal::CloseAutocomplete {
                                pane_id: self.pane_id,
                            }));
                            shell.capture_event();
                            return;
                        }
                        keyboard::Key::Named(Named::ArrowDown) => {
                            shell.publish((self.on_signal)(DocumentSignal::AutocompleteMove {
                                pane_id: self.pane_id,
                                delta: 1,
                            }));
                            shell.capture_event();
                            return;
                        }
                        keyboard::Key::Named(Named::ArrowUp) => {
                            shell.publish((self.on_signal)(DocumentSignal::AutocompleteMove {
                                pane_id: self.pane_id,
                                delta: -1,
                            }));
                            shell.capture_event();
                            return;
                        }
                        _ => {}
                    }
                }

                if !self.autocomplete_open {
                    if matches!(key, keyboard::Key::Named(Named::F7)) {
                        shell.publish((self.on_signal)(DocumentSignal::StepSpellingIssue {
                            pane_id: self.pane_id,
                            forward: !modifiers.shift(),
                        }));
                        shell.capture_event();
                        return;
                    }
                    if matches!(key, keyboard::Key::Named(Named::Tab))
                        && !modifiers.shift()
                        && !modifiers.control()
                        && !modifiers.alt()
                        && !modifiers.logo()
                        && self.try_accept_active_word_ghost(shell)
                    {
                        shell.capture_event();
                        return;
                    }
                }

                let Some(stroke) = translate_iced_key(key, *modifiers, text.as_deref()) else {
                    return;
                };

                self.handle_key_stroke(stroke, bounds.width, clipboard, shell);
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.block_drag_active.is_some() {
            return mouse::Interaction::Grabbing;
        }
        if cursor.is_over(layout.bounds()) {
            mouse::Interaction::Text
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return;
        };
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return;
        };
        let Ok(mut atlas) = self.services.atlas.0.lock() else {
            return;
        };
        let labels = self.services.citation_labels_for_doc(tab.doc_id);
        let labels_epoch = self.services.labels_epoch.load(Ordering::Relaxed);
        let img_dims_guard = self.services.image_dimensions.load();
        let image_dimensions = if img_dims_guard.is_empty() {
            HashMap::new()
        } else {
            (**img_dims_guard).clone()
        };

        let scale_factor = f32::from_bits(self.services.observed_scale.load(Ordering::Relaxed))
            .clamp(0.5, 4.0);
        let params = DocumentFrameParams {
            viewport_width: bounds.width.max(1.0),
            viewport_height: bounds.height.max(1.0),
            scroll_y: tab.scroll_y,
            scale_factor,
            theme: self.theme,
            typo: self.typo.clone(),
            raster_mode: self.raster_mode,
            focus_dimming: self.focus_dimming,
            typewriter_scroll: self.typewriter_scroll,
            ime_preedit: tab.ime_preedit.clone(),
            show_caret: self.accepts_keyboard,
            drop_indicator_y: self.drop_indicator_y,
            dragging_block: self.block_drag_active,
            selected_blocks: tab.selected_blocks.clone(),
            image_dimensions,
            labels_epoch,
            spell: SpellFrameParams {
                cache: Some(Arc::clone(&self.services.spell_cache)),
                dict_epoch: self.services.spell_dict_epoch.load(Ordering::Acquire),
                enabled: self.spellcheck_enabled,
                focused_issue: self.focused_spell_issue.clone(),
                active_ghost: if self.accepts_keyboard && !self.autocomplete_open {
                    tab.active_word_ghost.clone()
                } else {
                    None
                },
            },
        };

        let prepared = build_document_frame(
            &mut doc,
            &tab.session,
            &mut layout_engine,
            self.services.math.as_ref(),
            &mut atlas,
            &self.services.block_cache,
            &params,
            |items| resolve_citation_label(items, &labels),
        );

        tab.last_viewport_width = bounds.width.max(1.0);
        tab.last_viewport_height = bounds.height.max(1.0);
        tab.canvas_origin_x = bounds.x;
        tab.canvas_origin_y = bounds.y;
        tab.last_caret_rect = prepared.caret_viewport_rect;
        tab.visible_blocks = prepared.block_rects;
        tab.visible_citations = prepared.citation_rects;
        if tab.visible_images != prepared.image_rects {
            tab.visible_images = prepared.image_rects;
            tab.images_layout_epoch = tab.images_layout_epoch.wrapping_add(1);
        }
        tab.last_drawn_scroll_y = tab.scroll_y;
        if self.typewriter_scroll {
            tab.scroll_y = prepared.target_scroll_y;
        }
        drop(atlas);
        drop(layout_engine);
        drop(doc);
        drop(tab);

        renderer.draw_primitive(
            bounds,
            DocumentPrimitive {
                pane_id: self.pane_id,
                scale_factor,
                observed_scale: Arc::clone(&self.services.observed_scale),
                quads: Arc::from(prepared.quads),
                atlas: self.services.atlas.clone(),
                atlas_generation: 0,
            },
        );
    }
}

impl<Message> DocumentWidget<Message> {
    fn hit_test_pos(
        &self,
        doc: &DocumentBuffer,
        tab: &LiveTabModel,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
    ) -> DocPos {
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return tab.session.cursor;
        };
        let labels = self.services.citation_labels_for_doc(tab.doc_id);

        // Prefer the exact rendered geometry from `tab.visible_blocks` so hit-testing on wrapped
        // lines 2, 3, 4+ always matches the pixels drawn on screen regardless of HiDPI scale.
        let total_blocks = doc.block_count();
        let (block_idx, block_origin_x, block_origin_y, measure) = if let Some(br) = tab
            .visible_blocks
            .iter()
            .find(|br| br.block_idx < total_blocks && local_y >= br.y && local_y < br.y + br.height)
            .or_else(|| {
                if let Some(first) = tab.visible_blocks.first()
                    && first.block_idx == 0
                    && local_y < first.y
                {
                    Some(first)
                } else if let Some(last) = tab.visible_blocks.last()
                    && last.block_idx + 1 == total_blocks
                    && local_y >= last.y + last.height
                {
                    Some(last)
                } else {
                    None
                }
            }) {
            (br.block_idx, br.x, br.y, br.width)
        } else {
            let top_pad = 48.0_f64;
            let doc_y = (tab.scroll_y + f64::from(local_y) - top_pad).max(0.0);
            let idx = doc.block_at_y(doc_y).min(total_blocks.saturating_sub(1));
            let top = (doc.block_y_offset(idx) + top_pad - tab.scroll_y) as f32;
            let m = self.typo.measure_px.min((viewport_width - 96.0).max(240.0));
            let mx = ((viewport_width - m) * 0.5).max(48.0);
            (idx, mx, top, m)
        };

        let block = doc.block(block_idx);
        let data = &block.data;
        if matches!(
            data,
            BlockData::Divider | BlockData::Image { .. } | BlockData::BibliographyEntry { .. }
        ) {
            return DocPos::new(block_idx, 0);
        }

        let is_active = block_idx == tab.session.cursor.block;
        if !is_active && matches!(data, BlockData::Latex { .. } | BlockData::Table { .. }) {
            return DocPos::new(block_idx, 0);
        }

        let (indent_x, top_inner_y) = block_content_insets(data, is_active);
        let rel_x = (local_x - (block_origin_x + indent_x)).max(0.0);
        let rel_y = (local_y - (block_origin_y + top_inner_y)).max(0.0);

        let cursor_in_block = is_active.then_some(tab.session.cursor.offset);
        let typo = block_typography_for_hit_test(data, &self.typo, measure, indent_x, is_active);
        let (proj, laid) = if cursor_in_block.is_none() {
            let block_ref = doc.block(block_idx);
            let eff_epoch = if block_ref.citations.is_empty() {
                0
            } else {
                self.services.labels_epoch.load(Ordering::Relaxed)
            };
            let key = BlockCacheKey::new(block_ref.generation, eff_epoch, &typo);
            if let Some(hit) = self.services.block_cache.lookup_shaped(key) {
                hit
            } else {
                let p = Arc::new(project_block_data(data, None, |items| {
                    resolve_citation_label(items, &labels)
                }));
                let l = layout_engine.layout_projection_cached(&p, &typo);
                (p, l)
            }
        } else {
            let p = Arc::new(project_block_data(data, cursor_in_block, |items| {
                resolve_citation_label(items, &labels)
            }));
            let l = layout_engine.layout_projection_cached(&p, &typo);
            (p, l)
        };
        let disp_byte = laid.display_byte_at_point(rel_x, rel_y);
        let raw_in_block = proj.display_to_raw(disp_byte);
        doc.clamp_pos(DocPos::new(block_idx, raw_in_block))
    }

    fn handle_left_press(&self, local_x: f32, local_y: f32, viewport_width: f32) -> bool {
        let Ok(mut tab) = self.tab.lock() else {
            return false;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return false;
        };

        let had_block_sel = !tab.selected_blocks.is_empty();
        tab.selected_blocks.clear();

        let prev_block = tab.session.cursor.block;
        let pos = self.hit_test_pos(&doc, &tab, local_x, local_y, viewport_width);
        tab.preferred_visual_x = None;

        // Detect double-click (word) and triple-click (whole block).
        let now = Instant::now();
        let is_multi = tab.last_click_time.is_some_and(|t| {
            now.duration_since(t) <= Duration::from_millis(500)
                && (local_x - tab.last_click_pos.0).hypot(local_y - tab.last_click_pos.1) <= 6.0
        });
        tab.click_streak = if is_multi {
            (tab.click_streak % 3) + 1
        } else {
            1
        };
        tab.last_click_time = Some(now);
        tab.last_click_pos = (local_x, local_y);

        if tab.current_modifiers.shift() {
            tab.session.ensure_shift_mark();
            let anchor = tab.session.mark.unwrap_or(tab.session.cursor);
            if pos.block != anchor.block {
                let lo = anchor.block.min(pos.block);
                let hi = anchor.block.max(pos.block);
                tab.selected_blocks = (lo..=hi).collect();
                tab.session.clear_selection();
                tab.session.cursor = DocPos::new(pos.block, 0);
            } else {
                tab.session.cursor = pos;
            }
            tab.drag_selection = Some(SelectionDragMode::Char(anchor));
        } else {
            match tab.click_streak {
                2 => {
                    let text = doc.block_text(pos.block).into_owned();
                    let wr = word_range_at(&text, pos.offset);
                    tab.session.mark = Some(DocPos::new(pos.block, wr.start));
                    tab.session.mark_from_shift = true;
                    tab.session.cursor = DocPos::new(pos.block, wr.end);
                    tab.drag_selection = Some(SelectionDragMode::Word {
                        block: pos.block,
                        anchor: wr,
                    });
                }
                3 => {
                    let len = doc.block_text_len(pos.block);
                    tab.session.mark = Some(DocPos::new(pos.block, 0));
                    tab.session.mark_from_shift = true;
                    tab.session.cursor = DocPos::new(pos.block, len);
                    tab.drag_selection = Some(SelectionDragMode::Block {
                        anchor_block: pos.block,
                    });
                }
                _ => {
                    tab.session.cursor = pos;
                    tab.session.clear_selection();
                    tab.drag_selection = Some(SelectionDragMode::Char(pos));
                }
            }
        }

        if tab.session.cursor.block != prev_block && prev_block < doc.block_count() {
            doc.commit_transient_edit(prev_block);
        }
        tab.active_word_ghost = self.services.predict_active_ghost(
            &doc,
            &tab.session,
            self.spellcheck_enabled && !self.autocomplete_open,
        );
        had_block_sel && tab.selected_blocks.is_empty()
    }

    fn handle_drag_move(
        &self,
        local_x: f32,
        local_y: f32,
        viewport_width: f32,
        viewport_height: f32,
    ) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        let Some(mode) = tab.drag_selection.clone() else {
            return;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(doc) = doc_arc.lock() else {
            return;
        };

        // Gentle edge auto-scroll when dragging past top/bottom of viewport.
        if local_y < 16.0 {
            tab.scroll_y = (tab.scroll_y - 24.0).max(0.0);
        } else if local_y > viewport_height - 16.0 {
            let max_s = (doc.total_height() - f64::from(viewport_height) + 200.0).max(0.0);
            tab.scroll_y = (tab.scroll_y + 24.0).min(max_s);
        }

        let pos = self.hit_test_pos(
            &doc,
            &tab,
            local_x,
            local_y.clamp(0.0, viewport_height),
            viewport_width,
        );

        match mode {
            SelectionDragMode::Char(anchor) => {
                if pos.block != anchor.block {
                    // Dragging across block boundaries promotes cleanly to whole-block selection
                    // so releasing opens the Block Action Menu just like Shift-clicking handles.
                    let lo = anchor.block.min(pos.block);
                    let hi = anchor.block.max(pos.block);
                    tab.selected_blocks = (lo..=hi).collect();
                    tab.session.clear_selection();
                    tab.session.cursor = DocPos::new(pos.block, 0);
                } else {
                    tab.selected_blocks.clear();
                    if pos != anchor {
                        tab.session.mark = Some(anchor);
                        tab.session.mark_from_shift = true;
                        tab.session.cursor = pos;
                    } else {
                        tab.session.cursor = pos;
                        tab.session.clear_selection();
                    }
                }
            }
            SelectionDragMode::Word { block, anchor } => {
                if pos.block != block {
                    let lo = block.min(pos.block);
                    let hi = block.max(pos.block);
                    tab.selected_blocks = (lo..=hi).collect();
                    tab.session.clear_selection();
                    tab.session.cursor = DocPos::new(pos.block, 0);
                } else {
                    tab.selected_blocks.clear();
                    let text = doc.block_text(pos.block).into_owned();
                    let cur_wr = word_range_at(&text, pos.offset);
                    let anchor_start = DocPos::new(block, anchor.start);
                    let anchor_end = DocPos::new(block, anchor.end);
                    let cur_start = DocPos::new(pos.block, cur_wr.start);
                    let cur_end = DocPos::new(pos.block, cur_wr.end);
                    if cur_end >= anchor_end {
                        tab.session.mark = Some(anchor_start);
                        tab.session.cursor = cur_end;
                    } else {
                        tab.session.mark = Some(anchor_end);
                        tab.session.cursor = cur_start;
                    }
                    tab.session.mark_from_shift = true;
                }
            }
            SelectionDragMode::Block { anchor_block } => {
                if pos.block != anchor_block {
                    let lo = anchor_block.min(pos.block);
                    let hi = anchor_block.max(pos.block);
                    tab.selected_blocks = (lo..=hi).collect();
                    tab.session.clear_selection();
                    tab.session.cursor = DocPos::new(pos.block, 0);
                } else {
                    tab.selected_blocks.clear();
                    let hi_len = doc.block_text_len(anchor_block);
                    tab.session.mark = Some(DocPos::new(anchor_block, 0));
                    tab.session.cursor = DocPos::new(anchor_block, hi_len);
                    tab.session.mark_from_shift = true;
                }
            }
        }
    }

    fn handle_right_press(&self, local_x: f32, local_y: f32, viewport_width: f32) -> (bool, DocPos) {
        let Ok(mut tab) = self.tab.lock() else {
            return (false, DocPos::new(0, 0));
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(doc) = doc_arc.lock() else {
            return (false, DocPos::new(0, 0));
        };
        let pos = self.hit_test_pos(&doc, &tab, local_x, local_y, viewport_width);
        let inside_existing = tab
            .session
            .selection()
            .is_some_and(|sel| pos >= sel.start && pos <= sel.end);
        if !inside_existing {
            tab.session.cursor = pos;
            tab.session.clear_selection();
        }
        (tab.session.selection().is_some(), pos)
    }

    fn visible_block_range_for(tab: &LiveTabModel, doc: &DocumentBuffer) -> Range<usize> {
        let total = doc.block_count();
        if let (Some(first), Some(last)) = (tab.visible_blocks.first(), tab.visible_blocks.last()) {
            first.block_idx..(last.block_idx + 1).min(total)
        } else {
            let cur = doc.clamp_pos(tab.session.cursor).block;
            cur.saturating_sub(10)..(cur + 30).min(total)
        }
    }

    fn try_accept_active_word_ghost(&self, shell: &mut Shell<'_, Message>) -> bool {
        let Ok(mut tab) = self.tab.lock() else {
            return false;
        };
        let Some(ghost) = tab.active_word_ghost.clone() else {
            return false;
        };
        if tab.session.selection().is_some()
            || tab.session.cursor != DocPos::new(ghost.block, ghost.word_raw_range.end)
        {
            return false;
        }
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return false;
        };
        if ghost.block >= doc.block_count() {
            return false;
        }
        let current_text = doc.block_text(ghost.block);
        if current_text.get(ghost.word_raw_range.clone()) != Some(ghost.typed.as_str()) {
            tab.active_word_ghost = None;
            return false;
        }
        let range = DocPos::new(ghost.block, ghost.word_raw_range.start)
            ..DocPos::new(ghost.block, ghost.word_raw_range.end);
        let out = doc.replace_range(range, &ghost.replacement, tab.session.cursor);
        tab.session.cursor = out.new_cursor;
        tab.session.clear_selection();
        tab.active_word_ghost = None;
        if !self.typewriter_scroll {
            tab.scroll_caret_into_view(&doc);
        }
        let vis = Self::visible_block_range_for(&tab, &doc);
        self.services
            .submit_spell_job(doc.snapshot(), vis, self.spellcheck_enabled);
        let doc_id = tab.doc_id;
        let version = doc.version();
        let word_count = doc.total_words();
        let block_count = doc.non_empty_block_count();
        drop(doc);
        drop(tab);

        shell.request_redraw();
        shell.publish((self.on_signal)(DocumentSignal::DocumentMutated {
            pane_id: self.pane_id,
            doc_id,
            version,
            word_count,
            block_count,
        }));
        true
    }

    fn move_visual_vertical(
        &self,
        doc: &mut DocumentBuffer,
        tab: &mut LiveTabModel,
        delta: isize,
        extend_selection: bool,
        viewport_width: f32,
    ) {
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return;
        };
        let labels = self.services.citation_labels_for_doc(tab.doc_id);

        if extend_selection {
            tab.session.ensure_shift_mark();
        } else if tab.session.mark_from_shift {
            tab.session.clear_selection();
        }

        let cur = doc.clamp_pos(tab.session.cursor);
        let prev_block = cur.block;
        let measure = self.typo.measure_px.min((viewport_width - 96.0).max(240.0));
        let cur_data = &doc.block(cur.block).data;
        let (indent_x, _) = block_content_insets(cur_data, true);
        let proj = project_block_data(cur_data, Some(cur.offset), |items| {
            resolve_citation_label(items, &labels)
        });
        let typo = block_typography_for_hit_test(cur_data, &self.typo, measure, indent_x, true);
        let laid = layout_engine.layout_projection_cached(&proj, &typo);
        let disp_cur = proj.raw_to_display(cur.offset);
        let caret_local = laid.caret_rect_for_display_byte(disp_cur);
        let pref_x = *tab.preferred_visual_x.get_or_insert(caret_local.x);

        if let Some(next_disp) = laid.move_vertical_visual(disp_cur, delta, pref_x) {
            let next_raw = proj.display_to_raw(next_disp);
            tab.session.cursor = doc.clamp_pos(DocPos::new(cur.block, next_raw));
            return;
        }

        // Cross into the previous or next block preserving horizontal visual X.
        let next_block = if delta < 0 {
            if cur.block == 0 {
                return;
            }
            cur.block - 1
        } else {
            if cur.block + 1 >= doc.block_count() {
                return;
            }
            cur.block + 1
        };

        let next_data = &doc.block(next_block).data;
        let (next_indent, _) = block_content_insets(next_data, true);
        let next_proj = project_block_data(next_data, Some(0), |items| {
            resolve_citation_label(items, &labels)
        });
        let next_typo =
            block_typography_for_hit_test(next_data, &self.typo, measure, next_indent, true);
        let next_laid = layout_engine.layout_projection_cached(&next_proj, &next_typo);
        let from_top = delta > 0;
        let disp_target = next_laid.display_byte_on_edge_line(from_top, pref_x);
        let raw_target = next_proj.display_to_raw(disp_target);
        tab.session.cursor = doc.clamp_pos(DocPos::new(next_block, raw_target));
        if prev_block != next_block && prev_block < doc.block_count() {
            doc.commit_transient_edit(prev_block);
        }
    }

    fn apply_text_insert(&self, text: &str, shell: &mut Shell<'_, Message>) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        tab.ime_preedit = None;
        tab.preferred_visual_x = None;
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return;
        };
        let cur = doc.clamp_pos(tab.session.cursor);
        if matches!(doc.block(cur.block).data, BlockData::BibliographyEntry { .. }) {
            return;
        }
        tab.session.insert_text(&mut doc, text);
        if !self.typewriter_scroll {
            tab.scroll_caret_into_view(&doc);
        }
        let trigger = check_trigger(&doc, tab.session.cursor);
        tab.active_word_ghost = self.services.predict_active_ghost(
            &doc,
            &tab.session,
            self.spellcheck_enabled && trigger.is_none(),
        );
        let vis = Self::visible_block_range_for(&tab, &doc);
        self.services
            .submit_spell_job(doc.snapshot(), vis, self.spellcheck_enabled);
        let doc_id = tab.doc_id;
        let version = doc.version();
        let word_count = doc.total_words();
        let block_count = doc.non_empty_block_count();
        let caret_rect = tab.last_caret_rect;
        drop(doc);
        drop(tab);

        if trigger.is_some() || self.autocomplete_open {
            shell.publish((self.on_signal)(DocumentSignal::CitationTriggerChanged {
                pane_id: self.pane_id,
                trigger,
                caret_rect,
            }));
        }
        shell.publish((self.on_signal)(DocumentSignal::DocumentMutated {
            pane_id: self.pane_id,
            doc_id,
            version,
            word_count,
            block_count,
        }));
    }

    fn handle_key_stroke(
        &self,
        stroke: KeyStroke,
        viewport_width: f32,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return;
        };

        // Route typing, Enter, and Escape directly inside active incremental search (`C-s` / `C-r`).
        let had_isearch = tab.session.isearch.is_some();
        if had_isearch {
            match stroke.key {
                Key::Enter if !stroke.mods.ctrl && !stroke.mods.alt => {
                    // Accept the current match and exit I-search without inserting a newline.
                    tab.session.isearch = None;
                    shell.request_redraw();
                    shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                        pane_id: self.pane_id,
                        prefix: None,
                        isearch_query: None,
                    }));
                    return;
                }
                Key::Escape => {
                    if let Some(st) = tab.session.isearch.take() {
                        tab.session.cursor = doc.clamp_pos(st.origin_cursor);
                        tab.scroll_caret_into_view(&doc);
                    }
                    shell.request_redraw();
                    shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                        pane_id: self.pane_id,
                        prefix: None,
                        isearch_query: None,
                    }));
                    return;
                }
                Key::Char(c) if !stroke.mods.ctrl && !stroke.mods.alt && !stroke.mods.meta => {
                    tab.session.isearch_push_char(&doc, c);
                    tab.scroll_caret_into_view(&doc);
                    let q = tab.session.isearch.as_ref().map(|s| s.query.clone());
                    shell.request_redraw();
                    shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                        pane_id: self.pane_id,
                        prefix: None,
                        isearch_query: q,
                    }));
                    return;
                }
                Key::Space if !stroke.mods.ctrl && !stroke.mods.alt => {
                    tab.session.isearch_push_char(&doc, ' ');
                    tab.scroll_caret_into_view(&doc);
                    let q = tab.session.isearch.as_ref().map(|s| s.query.clone());
                    shell.request_redraw();
                    shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                        pane_id: self.pane_id,
                        prefix: None,
                        isearch_query: q,
                    }));
                    return;
                }
                Key::Backspace => {
                    tab.session.isearch_backspace(&doc);
                    tab.scroll_caret_into_view(&doc);
                    let q = tab.session.isearch.as_ref().map(|s| s.query.clone());
                    shell.request_redraw();
                    shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                        pane_id: self.pane_id,
                        prefix: None,
                        isearch_query: q,
                    }));
                    return;
                }
                _ => {}
            }
        }

        let prev_version = doc.version();
        let prev_words = doc.total_words();
        let prev_blocks = doc.non_empty_block_count();
        let prev_citations = doc.citation_count();
        let prev_block_had_citations = {
            let c = doc.clamp_pos(tab.session.cursor);
            !doc.block(c.block).citations.is_empty()
        };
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
        if had_isearch
            && !matches!(
                outcome,
                KeyOutcome::Command(
                    EditorCommand::ISearchForward
                        | EditorCommand::ISearchBackward
                        | EditorCommand::KeyboardQuit
                ) | KeyOutcome::PendingPrefix(_)
            )
        {
            tab.session.isearch = None;
        }

        let mut app_cmd: Option<EditorCommand> = None;
        let mut cleared_block_sel = false;

        if !tab.selected_blocks.is_empty() {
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
                    cleared_block_sel = true;
                }
                KeyOutcome::Command(EditorCommand::KeyboardQuit) => {
                    tab.selected_blocks.clear();
                    cleared_block_sel = true;
                }
                KeyOutcome::Unhandled if matches!(stroke.key, Key::Escape) => {
                    tab.selected_blocks.clear();
                    cleared_block_sel = true;
                }
                KeyOutcome::Command(EditorCommand::CopyRegion) => {
                    let md = selected_blocks_to_markdown(&doc, &indices);
                    tab.session.kill_ring.push(md.clone(), false, false);
                    clipboard.write(iced::advanced::clipboard::Kind::Standard, md);
                }
                KeyOutcome::Command(EditorCommand::KillRegion) => {
                    let md = selected_blocks_to_markdown(&doc, &indices);
                    tab.session.kill_ring.push(md.clone(), false, false);
                    clipboard.write(iced::advanced::clipboard::Kind::Standard, md);
                    let cur = tab.session.cursor;
                    let out = doc.delete_blocks(&indices, cur);
                    tab.session.cursor = out.new_cursor;
                    tab.session.clear_selection();
                    tab.selected_blocks.clear();
                    cleared_block_sel = true;
                }
                _ => {}
            }
        } else {
            match outcome {
                KeyOutcome::InsertText(ref s) => {
                    let cur = doc.clamp_pos(tab.session.cursor);
                    if matches!(doc.block(cur.block).data, BlockData::BibliographyEntry { .. }) {
                        // Derived bibliography entries are read-only; edits happen in prose citations.
                    } else if matches!(doc.block(cur.block).data, BlockData::Image { .. }) {
                        // Typing while an Image block is focused creates a Text block right below
                        // instead of corrupting the image path.
                        let out = doc.insert_block(cur.block + 1, BlockData::text(s), cur);
                        tab.session.cursor = DocPos::new(out.new_cursor.block, s.len());
                        tab.session.clear_selection();
                    } else {
                        tab.session.insert_text(&mut doc, s);
                    }
                }
                KeyOutcome::PendingPrefix(_) => {}
                KeyOutcome::Command(EditorCommand::NextLine) => {
                    doc.break_undo_chain();
                    self.move_visual_vertical(&mut doc, &mut tab, 1, false, viewport_width);
                }
                KeyOutcome::Command(EditorCommand::PreviousLine) => {
                    doc.break_undo_chain();
                    self.move_visual_vertical(&mut doc, &mut tab, -1, false, viewport_width);
                }
                KeyOutcome::Command(EditorCommand::SelectNextLine) => {
                    doc.break_undo_chain();
                    self.move_visual_vertical(&mut doc, &mut tab, 1, true, viewport_width);
                }
                KeyOutcome::Command(EditorCommand::SelectPreviousLine) => {
                    doc.break_undo_chain();
                    self.move_visual_vertical(&mut doc, &mut tab, -1, true, viewport_width);
                }
                KeyOutcome::Command(EditorCommand::Yank) => {
                    let cur = doc.clamp_pos(tab.session.cursor);
                    if !matches!(doc.block(cur.block).data, BlockData::BibliographyEntry { .. }) {
                        // Sync external OS clipboard changes into the top of the kill ring (Emacs
                        // `interprogram-paste-function` semantics) before yanking. When pasting a
                        // single-line link into active `[@` citation autocomplete, strip trailing
                        // newlines/spaces so the trigger does not split across blocks.
                        if let Some(raw_clip) =
                            clipboard.read(iced::advanced::clipboard::Kind::Standard)
                            && !raw_clip.is_empty()
                        {
                            let clip = if self.autocomplete_open && !raw_clip.trim().contains('\n') {
                                raw_clip.trim().to_owned()
                            } else {
                                raw_clip
                            };
                            if !clip.is_empty()
                                && tab.session.kill_ring.current() != Some(clip.as_str())
                            {
                                tab.session.kill_ring.push(clip, false, false);
                            }
                        }
                        let _ = tab.session.execute(&mut doc, EditorCommand::Yank);
                    }
                }
                KeyOutcome::Command(cmd) => {
                    let cur = doc.clamp_pos(tab.session.cursor);
                    let on_read_only_bib = matches!(
                        doc.block(cur.block).data,
                        BlockData::BibliographyEntry { .. }
                    );
                    if on_read_only_bib && is_buffer_mutating_command(cmd) {
                        // Derived bibliography entries are read-only; allow navigation, copy, undo,
                        // search, and app actions while ignoring local text edits.
                    } else {
                        match tab.session.execute(&mut doc, cmd) {
                            CommandEffect::Handled => {}
                            CommandEffect::CopiedToClipboard(copied) => {
                                clipboard
                                    .write(iced::advanced::clipboard::Kind::Standard, copied);
                            }
                            CommandEffect::AppAction(action) => {
                                app_cmd = Some(action);
                            }
                        }
                    }
                }
                KeyOutcome::Unhandled => {}
            }
        }

        if !self.typewriter_scroll {
            tab.scroll_caret_into_view(&doc);
        }

        let mutated = doc.version() != prev_version;
        let doc_id = tab.doc_id;
        let version = doc.version();
        let word_count = doc.total_words();
        let block_count = doc.non_empty_block_count();
        let cur_citations = doc.citation_count();
        let cur_block_has_citations = {
            let c = doc.clamp_pos(tab.session.cursor);
            !doc.block(c.block).citations.is_empty()
        };
        let citation_touched = cur_citations != prev_citations
            || prev_block_had_citations
            || cur_block_has_citations;
        let trigger = check_trigger(&doc, tab.session.cursor);
        tab.active_word_ghost = self.services.predict_active_ghost(
            &doc,
            &tab.session,
            self.spellcheck_enabled && trigger.is_none(),
        );
        if mutated {
            let vis = Self::visible_block_range_for(&tab, &doc);
            self.services
                .submit_spell_job(doc.snapshot(), vis, self.spellcheck_enabled);
        }
        let caret_rect = tab.last_caret_rect;
        let isearch_q = tab.session.isearch.as_ref().map(|s| s.query.clone());
        drop(doc);
        drop(tab);

        shell.request_redraw();

        if self.focused_spell_issue.is_some() {
            shell.publish((self.on_signal)(DocumentSignal::ClearSpellFocus {
                pane_id: self.pane_id,
            }));
        }

        if cleared_block_sel {
            shell.publish((self.on_signal)(DocumentSignal::BlockSelectionCleared {
                pane_id: self.pane_id,
            }));
        }

        if let Some(command) = app_cmd {
            shell.publish((self.on_signal)(DocumentSignal::AppCommand {
                pane_id: self.pane_id,
                command,
            }));
        }
        if had_prefix != now_prefix || had_isearch != isearch_q.is_some() || isearch_q.is_some() {
            shell.publish((self.on_signal)(DocumentSignal::StatusChanged {
                pane_id: self.pane_id,
                prefix: now_prefix,
                isearch_query: isearch_q,
            }));
        }
        if trigger.is_some() || self.autocomplete_open {
            shell.publish((self.on_signal)(DocumentSignal::CitationTriggerChanged {
                pane_id: self.pane_id,
                trigger,
                caret_rect,
            }));
        }
        if mutated
            && (matches!(outcome, KeyOutcome::Command(_))
                || word_count != prev_words
                || block_count != prev_blocks
                || citation_touched
                || prev_version <= 1
                || matches!(&outcome, KeyOutcome::InsertText(s) if s.contains('\n') || s.contains(']')))
        {
            shell.publish((self.on_signal)(DocumentSignal::DocumentMutated {
                pane_id: self.pane_id,
                doc_id,
                version,
                word_count,
                block_count,
            }));
        }
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<DocumentWidget<Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer + PrimitiveRenderer + 'a,
{
    fn from(w: DocumentWidget<Message>) -> Self {
        Self::new(w)
    }
}

/// Positions a passive visual overlay (such as a rendered document image) at exact `(x, y)`
/// with fixed `(width, height)` WITHOUT shrinking layout limits when it extends past the top
/// (`y < 0`) or bottom (`y + height > pane_height`) of the pane, while hardware-clipping
/// drawing strictly inside the parent pane bounds.
pub struct UnclampedPin<'a, Message, Theme = iced::Theme, Renderer = iced::Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl<'a, Message, Theme, Renderer> UnclampedPin<'a, Message, Theme, Renderer> {
    pub fn new(
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) -> Self {
        Self {
            content: content.into(),
            x,
            y,
            width,
            height,
        }
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for UnclampedPin<'_, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer,
{
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Fill,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let exact = Size::new(self.width.max(1.0), self.height.max(1.0));
        let child_limits = layout::Limits::new(exact, exact);
        let child = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &child_limits)
            .move_to(iced::Point::new(self.x, self.y));
        layout::Node::with_children(limits.max(), vec![child])
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        if let Some(clip) = bounds.intersection(viewport)
            && let Some(child_layout) = layout.children().next()
        {
            renderer.with_layer(clip, |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    &clip,
                );
            });
        }
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer: iced::advanced::graphics::core::Renderer + 'a>
    From<UnclampedPin<'a, Message, Theme, Renderer>> for Element<'a, Message, Theme, Renderer>
{
    fn from(p: UnclampedPin<'a, Message, Theme, Renderer>) -> Self {
        Self::new(p)
    }
}

fn block_typography_for_hit_test(
    data: &BlockData,
    base: &TypographyConfig,
    measure: f32,
    indent_x: f32,
    is_active: bool,
) -> TypographyConfig {
    let mut frame_typo = base.clone();
    frame_typo.measure_px = measure;
    frame_typo.display_scale = 1.0;
    if let Some(prose_typo) = effective_block_typography(data, &frame_typo) {
        return prose_typo;
    }
    let mut t = frame_typo;
    match data {
        BlockData::Code { .. } => {
            t.article_font = ArticleFont::IaWriterMono;
            t.font_size_px = (base.font_size_px * 0.86).max(12.0);
            t.alignment = AlignmentMode::RaggedRight;
            t.enable_hyphenation = false;
            t.enable_ligatures = false;
            t.measure_px = (measure - 28.0).max(160.0);
        }
        BlockData::Latex { .. } if is_active => {
            t.article_font = ArticleFont::IaWriterMono;
            t.font_size_px = (base.font_size_px * 0.88).max(12.0);
            t.alignment = AlignmentMode::RaggedRight;
            t.enable_hyphenation = false;
            t.enable_ligatures = false;
            t.measure_px = (measure - 28.0).max(160.0);
        }
        BlockData::Table { .. } if is_active => {
            t.article_font = ArticleFont::IaWriterMono;
            t.font_size_px = (base.font_size_px * 0.84).max(12.0);
            t.alignment = AlignmentMode::RaggedRight;
            t.enable_hyphenation = false;
            t.enable_ligatures = false;
            t.measure_px = (measure - 28.0).max(160.0);
        }
        _ => {
            t.measure_px = (measure - indent_x).max(160.0);
        }
    }
    t
}

fn selected_blocks_to_markdown(doc: &DocumentBuffer, indices: &[usize]) -> String {
    let mut parts = Vec::with_capacity(indices.len());
    for &idx in indices {
        if idx < doc.block_count() {
            let ord = doc.numbered_ordinal(idx);
            parts.push(doc.block(idx).data.to_markdown(ord));
        }
    }
    parts.join("\n\n")
}

fn check_trigger(doc: &DocumentBuffer, cursor: DocPos) -> Option<CitationTrigger> {
    let pos = doc.clamp_pos(cursor);
    if !doc.block(pos.block).data.supports_inline_markdown() {
        return None;
    }
    let slice = doc.block_text(pos.block);
    let mut trig = detect_active_citation_trigger(&slice, pos.offset)?;
    trig.block_idx = pos.block;
    Some(trig)
}

fn is_buffer_mutating_command(cmd: EditorCommand) -> bool {
    matches!(
        cmd,
        EditorCommand::InsertNewline
            | EditorCommand::ExitBlockNewline
            | EditorCommand::InsertTab
            | EditorCommand::DeleteBackwardChar
            | EditorCommand::DeleteForwardChar
            | EditorCommand::KillLine
            | EditorCommand::KillRegion
            | EditorCommand::KillForwardWord
            | EditorCommand::KillBackwardWord
            | EditorCommand::Yank
            | EditorCommand::YankPop
    )
}

fn translate_iced_key(
    key: &keyboard::Key,
    mods: keyboard::Modifiers,
    text: Option<&str>,
) -> Option<KeyStroke> {
    let m = folio_core::Modifiers {
        ctrl: mods.control(),
        alt: mods.alt(),
        shift: mods.shift(),
        meta: mods.logo(),
    };

    let k = match key {
        keyboard::Key::Named(named) => match named {
            Named::Space => Key::Space,
            Named::Enter => Key::Enter,
            Named::Tab => Key::Tab,
            Named::Backspace => Key::Backspace,
            Named::Delete => Key::Delete,
            Named::Escape => Key::Escape,
            Named::ArrowLeft => Key::ArrowLeft,
            Named::ArrowRight => Key::ArrowRight,
            Named::ArrowUp => Key::ArrowUp,
            Named::ArrowDown => Key::ArrowDown,
            Named::Home => Key::Home,
            Named::End => Key::End,
            Named::PageUp => Key::PageUp,
            Named::PageDown => Key::PageDown,
            _ => return None,
        },
        keyboard::Key::Character(s) => {
            if !m.ctrl
                && !m.alt
                && !m.meta
                && let Some(t) = text
                && let Some(ch) = t.chars().next()
                && !ch.is_control()
            {
                Key::Char(ch)
            } else {
                let ch = s.chars().next()?;
                Key::Char(ch)
            }
        }
        keyboard::Key::Unidentified => return None,
    };

    Some(KeyStroke::new(k, m))
}
