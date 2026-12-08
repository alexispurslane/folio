//! Custom Iced `Widget` hosting the direct `wgpu` `DocumentPrimitive`.
//!
//! Ordinary typing, Emacs motion/kill-ring edits, mouse clicks, and scrolling execute
//! inside `Widget::update` and trigger `shell.request_redraw()` without publishing an
//! application `Message`, so Iced skips rebuilding `Application::view()` on every keystroke.

use crate::render_list::{DocumentFrameParams, FocusDimmingMode, build_document_frame};
use crate::theme::PaperTheme;
use crate::wgpu_doc::{DocumentPrimitive, SharedGlyphAtlas};
use folio_core::{
    CitationToken, CitationTrigger, CommandEffect, DocumentBuffer, EditorCommand, EditorSession,
    Key, KeyOutcome, KeyPrefix, KeyStroke, KeymapDispatcher, KeymapMode,
    detect_active_citation_trigger, parse_block, project_block,
};
use folio_typo::{MathLayoutEngine, ParagraphLayoutEngine, RasterMode, Rect, TypographyConfig};
use iced::advanced::input_method;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::keyboard::{self, key::Named};
use iced::mouse;
use iced::{Element, Event, Length, Rectangle, Size};
use iced_wgpu::primitive::Renderer as PrimitiveRenderer;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Cross-boundary events emitted from `DocumentWidget` up to the Iced shell ONLY when
/// app chrome (autocomplete, drawers, pane splits, save/open, throttled stats) needs updating.
#[derive(Debug, Clone)]
pub enum DocumentSignal {
    Focused {
        pane_id: u64,
    },
    Unfocused {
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
    },
    StatusChanged {
        pane_id: u64,
        prefix: Option<KeyPrefix>,
        isearch_query: Option<String>,
    },
}

/// Shared mutable document & per-tab editor state manipulated directly by `DocumentWidget`
/// on the hot typing path.
pub struct LiveTabModel {
    pub doc_id: u64,
    pub doc: Arc<Mutex<DocumentBuffer>>,
    pub session: EditorSession,
    pub keymap: KeymapDispatcher,
    pub scroll_y: f64,
    pub last_viewport_height: f32,
    pub ime_preedit: Option<String>,
    pub last_caret_rect: Rect,
}

impl LiveTabModel {
    pub fn new(doc_id: u64, doc: Arc<Mutex<DocumentBuffer>>, mode: KeymapMode) -> Self {
        Self {
            doc_id,
            doc,
            session: EditorSession::new(),
            keymap: KeymapDispatcher::new(mode),
            scroll_y: 0.0,
            last_viewport_height: 800.0,
            ime_preedit: None,
            last_caret_rect: Rect {
                x: 48.0,
                y: 48.0,
                width: 2.0,
                height: 28.0,
            },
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
            let len = doc.len_bytes();
            if len == 0 {
                0
            } else {
                ((self.session.cursor.min(len) as f64 / len as f64) * 100.0).round() as u8
            }
        }
    }
}

/// Shared rendering services owned by the application and borrowed during widget draw/hit-test.
pub struct SharedRenderServices {
    pub layout: Mutex<ParagraphLayoutEngine>,
    pub math: Option<MathLayoutEngine>,
    pub atlas: SharedGlyphAtlas,
    pub inline_citation_labels: Mutex<HashMap<String, String>>,
    /// Display scale factor observed from `wgpu` viewport (stored as `f32::to_bits`).
    pub observed_scale: Arc<AtomicU32>,
}

/// Custom Iced widget rendering a 200,000-word Markdown document via direct `wgpu` `Primitive`.
pub struct DocumentWidget<Message> {
    pub pane_id: u64,
    pub is_focused: bool,
    pub accepts_keyboard: bool,
    pub autocomplete_open: bool,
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

        // Always keep OS IME cursor area synced when this pane owns keyboard focus.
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
            Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                if !cursor.is_over(bounds) {
                    return;
                }
                let dy = match *delta {
                    mouse::ScrollDelta::Lines { y, .. } => -f64::from(y) * 54.0,
                    mouse::ScrollDelta::Pixels { y, .. } => -f64::from(y),
                };
                if let Ok(mut tab) = self.tab.lock() {
                    let doc_arc = Arc::clone(&tab.doc);
                    if let Ok(doc) = doc_arc.lock() {
                        let max_scroll =
                            (doc.total_height() - f64::from(bounds.height) + 200.0).max(0.0);
                        tab.scroll_y = (tab.scroll_y + dy).clamp(0.0, max_scroll);
                        // Hot path: scroll never rebuilds Iced's view tree.
                        shell.request_redraw();
                        shell.capture_event();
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
                    self.handle_click(pos.x, pos.y, bounds.width);
                    shell.request_redraw();
                    shell.capture_event();
                } else if self.accepts_keyboard
                    && cursor
                        .position()
                        .is_some_and(|pt| pt.x >= bounds.x + bounds.width && pt.y >= bounds.y)
                {
                    // Click landed in the right side drawer; release editor keyboard capture
                    // without consuming the event so drawer inputs receive the click cleanly.
                    shell.publish((self.on_signal)(DocumentSignal::Unfocused {
                        pane_id: self.pane_id,
                    }));
                }
            }
            Event::InputMethod(ime_ev) if self.accepts_keyboard => {
                match ime_ev {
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
                }
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modifiers,
                text,
                ..
            }) if self.accepts_keyboard => {
                // Route Tab / Up / Down / Escape to the citation autocomplete popup when open.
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

                let Some(stroke) = translate_iced_key(key, *modifiers, text.as_deref()) else {
                    return;
                };

                self.handle_key_stroke(stroke, clipboard, shell);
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
        let labels = self
            .services
            .inline_citation_labels
            .lock()
            .map(|m| m.clone())
            .unwrap_or_default();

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
        };

        let prepared = build_document_frame(
            &mut doc,
            &tab.session,
            &mut layout_engine,
            self.services.math.as_ref(),
            &mut atlas,
            &params,
            |items| resolve_label_from_map(items, &labels),
        );

        tab.last_viewport_height = bounds.height.max(1.0);
        tab.last_caret_rect = prepared.caret_viewport_rect;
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
    fn handle_click(&self, local_x: f32, local_y: f32, viewport_width: f32) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(doc) = doc_arc.lock() else {
            return;
        };
        let Ok(mut layout_engine) = self.services.layout.lock() else {
            return;
        };

        let top_pad = 48.0_f64;
        let doc_y = (tab.scroll_y + f64::from(local_y) - top_pad).max(0.0);
        let block_idx = doc.visible_blocks(doc_y, 2.0).start.min(doc.block_count().saturating_sub(1));
        let block_meta = &doc.blocks()[block_idx];
        let block_top = doc.block_y_offset(block_idx);
        let rel_y = (doc_y - block_top).max(0.0) as f32;

        let measure = self.typo.measure_px.min((viewport_width - 64.0).max(240.0));
        let margin_x = ((viewport_width - measure) * 0.5).max(32.0);
        let rel_x = (local_x - margin_x).max(0.0);

        let raw_text = doc.slice_block(block_idx);
        let parsed = parse_block(&raw_text);
        let proj = project_block(&raw_text, &parsed, None, |_| None);
        let mut frame_typo = self.typo.clone();
        frame_typo.measure_px = measure;
        let laid = layout_engine.layout_projection_cached(&proj, &frame_typo);
        let disp_byte = laid.display_byte_at_point(rel_x, rel_y);
        let raw_in_block = proj.display_to_raw(disp_byte);
        tab.session.cursor = (block_meta.byte_range.start + raw_in_block).min(doc.len_bytes());
        tab.session.mark = None;
    }

    fn apply_text_insert(&self, text: &str, shell: &mut Shell<'_, Message>) {
        let Ok(mut tab) = self.tab.lock() else {
            return;
        };
        tab.ime_preedit = None;
        let doc_arc = Arc::clone(&tab.doc);
        let Ok(mut doc) = doc_arc.lock() else {
            return;
        };
        tab.session.insert_text(&mut doc, text);
        let doc_id = tab.doc_id;
        let version = doc.version();
        let word_count = doc.total_words();
        let trigger = check_trigger(&doc, tab.session.cursor);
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
        // Only notify shell for citation/stats refresh when punctuation/brackets/newlines are typed
        // so ordinary letters never rebuild Iced's view tree.
        if text.contains(']') || text.contains('\n') || text.contains(' ') {
            shell.publish((self.on_signal)(DocumentSignal::DocumentMutated {
                pane_id: self.pane_id,
                doc_id,
                version,
                word_count,
            }));
        }
    }

    fn handle_key_stroke(
        &self,
        stroke: KeyStroke,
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

        // Route typing directly into active incremental search (`C-s` / `C-r`).
        if tab.session.isearch.is_some() {
            match stroke.key {
                Key::Char(c) if !stroke.mods.ctrl && !stroke.mods.alt && !stroke.mods.meta => {
                    tab.session.isearch_push_char(&doc, c);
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
        let had_prefix = tab.keymap.pending_prefix();
        let outcome = tab.keymap.dispatch(stroke);
        let now_prefix = tab.keymap.pending_prefix();

        let mut app_cmd: Option<EditorCommand> = None;
        match outcome {
            KeyOutcome::InsertText(ref s) => {
                tab.session.insert_text(&mut doc, s);
            }
            KeyOutcome::PendingPrefix(_) => {}
            KeyOutcome::Command(EditorCommand::Yank) => {
                // If the kill ring is empty, fall back to the OS clipboard cleanly.
                if tab.session.kill_ring.is_empty()
                    && let Some(clip) = clipboard.read(iced::advanced::clipboard::Kind::Standard)
                {
                    tab.session.kill_ring.push(clip, false, false);
                }
                let _ = tab.session.execute(&mut doc, EditorCommand::Yank);
            }
            KeyOutcome::Command(cmd) => match tab.session.execute(&mut doc, cmd) {
                CommandEffect::Handled => {}
                CommandEffect::CopiedToClipboard(copied) => {
                    clipboard.write(iced::advanced::clipboard::Kind::Standard, copied);
                }
                CommandEffect::AppAction(action) => {
                    app_cmd = Some(action);
                }
            },
            KeyOutcome::Unhandled => {}
        }

        let mutated = doc.version() != prev_version;
        let doc_id = tab.doc_id;
        let version = doc.version();
        let word_count = doc.total_words();
        let trigger = check_trigger(&doc, tab.session.cursor);
        let caret_rect = tab.last_caret_rect;
        let isearch_q = tab.session.isearch.as_ref().map(|s| s.query.clone());
        drop(doc);
        drop(tab);

        // Always repaint the custom wgpu canvas immediately without forcing Elm view rebuilds.
        shell.request_redraw();

        if let Some(command) = app_cmd {
            shell.publish((self.on_signal)(DocumentSignal::AppCommand {
                pane_id: self.pane_id,
                command,
            }));
        }
        if had_prefix != now_prefix || isearch_q.is_some() {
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
                || prev_version == 0
                || matches!(&outcome, KeyOutcome::InsertText(s) if s.contains('\n') || s.contains(']')))
        {
            shell.publish((self.on_signal)(DocumentSignal::DocumentMutated {
                pane_id: self.pane_id,
                doc_id,
                version,
                word_count,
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

fn check_trigger(doc: &DocumentBuffer, cursor: usize) -> Option<CitationTrigger> {
    let b_idx = doc.block_at_byte(cursor);
    let block = &doc.blocks()[b_idx];
    let slice = doc.slice_block(b_idx);
    let rel = cursor.saturating_sub(block.byte_range.start);
    let mut trig = detect_active_citation_trigger(&slice, rel)?;
    trig.replace_range = (block.byte_range.start + trig.replace_range.start)
        ..(block.byte_range.start + trig.replace_range.end);
    Some(trig)
}

fn resolve_label_from_map(
    items: &[CitationToken],
    map: &HashMap<String, String>,
) -> Option<String> {
    let sig: String = items
        .iter()
        .map(|i| i.key.as_str())
        .collect::<Vec<_>>()
        .join(";");
    map.get(&sig).cloned()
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
            if !m.ctrl && !m.alt && !m.meta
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
