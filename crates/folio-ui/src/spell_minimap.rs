//! Zoomed-out miniature word-pill document map widget for the Spelling side drawer.
//!
//! Renders every prose word as a tiny rounded rectangle (headings slightly taller/darker),
//! misspelled words as vivid red rounded rectangles, and the currently focused issue with an
//! accent focus ring. Virtual viewport clipping and `tree::State` layout caching keep scrolling
//! and hit-testing fast even on 200,000-word manuscripts.

use crate::theme::ThemePalette;
use folio_spell::{DocSpellIssue, DocumentMinimap};
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::{Clipboard, Shell, Widget};
use iced::mouse;
use iced::{Background, Border, Color, Element, Event, Length, Rectangle, Shadow, Size};
use std::sync::Arc;

/// One laid-out miniature word pill inside the zoomed-out document map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapPill {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub is_heading: bool,
    pub is_error: bool,
    /// Global index into `DocSpellIssue` slice when `is_error == true`.
    pub global_issue_idx: Option<usize>,
}

/// Vertical span and pill slice for one document block inside `MinimapLayout`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapBlockSpan {
    pub block_idx: usize,
    pub y_top: f32,
    pub y_bot: f32,
    pub pill_start: usize,
    pub pill_end: usize,
}

/// Cached geometry for the miniature word-pill map at one drawer width.
#[derive(Debug, Clone, Default)]
pub struct MinimapLayout {
    pub total_height: f32,
    pub blocks: Vec<MinimapBlockSpan>,
    pub pills: Vec<MinimapPill>,
}

/// Hit-test outcome when clicking inside the zoomed-out Spelling Minimap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinimapHit {
    Issue(usize),
    Block(usize),
}

/// Pure layout function mapping a `DocumentMinimap` + ordered `DocSpellIssue`s into
/// wrapped rounded-pill coordinates inside `[0, width]`.
pub fn compute_minimap_layout(
    minimap: &DocumentMinimap,
    issues: &[DocSpellIssue],
    width: f32,
) -> MinimapLayout {
    let pad_x = 10.0_f32;
    let pad_y = 10.0_f32;
    let inner_w = (width - pad_x * 2.0).max(80.0);

    // Build block -> first global issue index map so each red pill maps in O(1) to `issues[idx]`.
    let mut block_first_issue: Vec<Option<usize>> = vec![None; minimap.blocks.len()];
    for (global_idx, issue) in issues.iter().enumerate() {
        if let Some(slot) = block_first_issue.get_mut(issue.block)
            && slot.is_none()
        {
            *slot = Some(global_idx);
        }
    }

    let mut blocks = Vec::with_capacity(minimap.blocks.len());
    let mut pills = Vec::new();
    let mut y = pad_y;

    for mb in &minimap.blocks {
        if mb.words.is_empty() {
            continue;
        }
        if mb.is_heading && !blocks.is_empty() {
            y += 4.0;
        }
        let y_top = y;
        let pill_start = pills.len();
        let pill_h = if mb.is_heading { 6.0 } else { 4.5 };
        let line_step = if mb.is_heading { 9.5 } else { 7.5 };
        let word_gap = if mb.is_heading { 3.0 } else { 2.5 };
        let max_pill_w = (inner_w * 0.45).clamp(16.0, 44.0);

        let mut x = pad_x;
        let base_issue = block_first_issue.get(mb.block_idx).copied().flatten();

        for w in mb.words.iter() {
            let pw = (f32::from(w.len) * 2.2).clamp(5.5, max_pill_w);
            if x > pad_x && x + pw > pad_x + inner_w {
                x = pad_x;
                y += line_step;
            }
            let global_issue_idx = if w.is_error {
                base_issue.and_then(|base| {
                    let cand = base + usize::from(w.error_idx);
                    (cand < issues.len() && issues[cand].block == mb.block_idx).then_some(cand)
                })
            } else {
                None
            };
            pills.push(MinimapPill {
                x,
                y,
                width: pw,
                height: pill_h,
                is_heading: mb.is_heading,
                is_error: w.is_error,
                global_issue_idx,
            });
            x += pw + word_gap;
        }

        y += pill_h;
        let y_bot = y;
        blocks.push(MinimapBlockSpan {
            block_idx: mb.block_idx,
            y_top,
            y_bot,
            pill_start,
            pill_end: pills.len(),
        });
        y += 6.5;
    }

    MinimapLayout {
        total_height: (y + pad_y).max(96.0),
        blocks,
        pills,
    }
}

/// Returns the hit-tested spelling issue (preferring red pills with a 3 px forgiving apron)
/// or fallback block index at `(local_x, local_y)`.
pub fn hit_test_minimap(layout: &MinimapLayout, local_x: f32, local_y: f32) -> Option<MinimapHit> {
    if layout.blocks.is_empty() {
        return None;
    }
    let idx = layout.blocks.partition_point(|b| b.y_bot + 4.0 < local_y);
    let lo = idx.saturating_sub(1);
    let hi = (idx + 1).min(layout.blocks.len());

    // First pass: check red error pills with a generous 3 px hit apron so small pills are easy to click.
    for b in &layout.blocks[lo..hi] {
        for pill in &layout.pills[b.pill_start..b.pill_end] {
            if let Some(issue_idx) = pill.global_issue_idx
                && local_x >= pill.x - 3.0
                && local_x <= pill.x + pill.width + 3.0
                && local_y >= pill.y - 3.0
                && local_y <= pill.y + pill.height + 3.0
            {
                return Some(MinimapHit::Issue(issue_idx));
            }
        }
    }

    // Second pass: click anywhere on a paragraph block jumps to that block.
    for b in &layout.blocks[lo..hi] {
        if local_y >= b.y_top - 3.0 && local_y <= b.y_bot + 3.0 {
            return Some(MinimapHit::Block(b.block_idx));
        }
    }
    None
}

/// Computes the Y position of `focused_issue_idx` inside the minimap for scroll-into-view.
pub fn focused_issue_minimap_y(
    minimap: &DocumentMinimap,
    issues: &[DocSpellIssue],
    focused_issue_idx: usize,
    width: f32,
) -> Option<f32> {
    let layout = compute_minimap_layout(minimap, issues, width);
    layout
        .pills
        .iter()
        .find(|p| p.global_issue_idx == Some(focused_issue_idx))
        .map(|p| p.y)
}

#[derive(Default)]
struct MinimapWidgetState {
    cached_minimap: Option<Arc<DocumentMinimap>>,
    cached_issues: Option<Arc<Vec<DocSpellIssue>>>,
    cached_width_q: u32,
    layout: MinimapLayout,
}

impl MinimapWidgetState {
    fn ensure_layout(
        &mut self,
        minimap: &Arc<DocumentMinimap>,
        issues: &Arc<Vec<DocSpellIssue>>,
        width: f32,
    ) -> &MinimapLayout {
        let w_q = (width.max(80.0) * 2.0).round() as u32;
        let minimap_same = self
            .cached_minimap
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, minimap));
        let issues_same = self
            .cached_issues
            .as_ref()
            .is_some_and(|prev| Arc::ptr_eq(prev, issues));
        if !minimap_same || !issues_same || self.cached_width_q != w_q {
            self.layout = compute_minimap_layout(minimap, issues, width);
            self.cached_minimap = Some(Arc::clone(minimap));
            self.cached_issues = Some(Arc::clone(issues));
            self.cached_width_q = w_q;
        }
        &self.layout
    }
}

/// Immutable snapshot of document minimap geometry and spelling issues for `SpellingMinimap`.
#[derive(Debug, Clone)]
pub struct MinimapSnapshot {
    pub minimap: Arc<DocumentMinimap>,
    pub issues: Arc<Vec<DocSpellIssue>>,
    pub focused_issue_idx: Option<usize>,
}

/// Custom Iced widget painting the zoomed-out miniature word-pill map with virtual clipping.
pub struct SpellingMinimap<Message> {
    minimap: Arc<DocumentMinimap>,
    issues: Arc<Vec<DocSpellIssue>>,
    focused_issue_idx: Option<usize>,
    palette: ThemePalette,
    on_select_issue: Box<dyn Fn(usize) -> Message>,
    on_select_block: Box<dyn Fn(usize) -> Message>,
}

impl<Message> SpellingMinimap<Message> {
    pub fn new(
        snapshot: MinimapSnapshot,
        palette: ThemePalette,
        on_select_issue: impl Fn(usize) -> Message + 'static,
        on_select_block: impl Fn(usize) -> Message + 'static,
    ) -> Self {
        Self {
            minimap: snapshot.minimap,
            issues: snapshot.issues,
            focused_issue_idx: snapshot.focused_issue_idx,
            palette,
            on_select_issue: Box::new(on_select_issue),
            on_select_block: Box::new(on_select_block),
        }
    }
}

struct MinimapDrawColors {
    normal: Color,
    heading: Color,
    error: Color,
    focus_bg: Color,
    focus_ring: Color,
}

fn draw_minimap_pill<Renderer>(
    renderer: &mut Renderer,
    pill: &MinimapPill,
    origin: (f32, f32),
    is_focused: bool,
    colors: &MinimapDrawColors,
) where
    Renderer: iced::advanced::graphics::core::Renderer,
{
    let rect = Rectangle {
        x: origin.0 + pill.x,
        y: origin.1 + pill.y,
        width: pill.width,
        height: pill.height,
    };

    if is_focused {
        // Accent focus ring + soft halo around the currently active red pill.
        renderer.fill_quad(
            Quad {
                bounds: Rectangle {
                    x: rect.x - 2.5,
                    y: rect.y - 2.5,
                    width: rect.width + 5.0,
                    height: rect.height + 5.0,
                },
                border: Border {
                    color: colors.focus_ring,
                    width: 1.5,
                    radius: 4.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(colors.focus_bg),
        );
    }

    let fill = if pill.is_error {
        colors.error
    } else if pill.is_heading {
        colors.heading
    } else {
        colors.normal
    };

    renderer.fill_quad(
        Quad {
            bounds: rect,
            border: Border {
                radius: (pill.height * 0.5).into(),
                ..Border::default()
            },
            shadow: Shadow::default(),
            snap: true,
        },
        Background::Color(fill),
    );
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for SpellingMinimap<Message>
where
    Renderer: iced::advanced::graphics::core::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<MinimapWidgetState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(MinimapWidgetState::default())
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: Length::Fill,
            height: Length::Shrink,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<MinimapWidgetState>();
        let w = limits.max().width.clamp(120.0, 600.0);
        let computed = state.ensure_layout(&self.minimap, &self.issues, w);
        let h = computed.total_height;
        layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(h), Size::new(w, h)))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) = event {
            let bounds = layout.bounds();
            if let Some(pos) = cursor.position_in(bounds) {
                let state = tree.state.downcast_mut::<MinimapWidgetState>();
                let computed = state.ensure_layout(&self.minimap, &self.issues, bounds.width);
                if let Some(hit) = hit_test_minimap(computed, pos.x, pos.y) {
                    match hit {
                        MinimapHit::Issue(idx) => shell.publish((self.on_select_issue)(idx)),
                        MinimapHit::Block(blk) => shell.publish((self.on_select_block)(blk)),
                    }
                    shell.capture_event();
                }
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        if let Some(pos) = cursor.position_in(bounds) {
            let state = tree.state.downcast_ref::<MinimapWidgetState>();
            if hit_test_minimap(&state.layout, pos.x, pos.y).is_some() {
                return mouse::Interaction::Pointer;
            }
        }
        mouse::Interaction::default()
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(visible) = bounds.intersection(viewport) else {
            return;
        };

        let p = self.palette;
        let to_color = |c: [f32; 4], alpha: f32| Color::from_rgba(c[0], c[1], c[2], c[3] * alpha);

        // Paper-tinted sheet backing for the zoomed-out document map.
        renderer.fill_quad(
            Quad {
                bounds,
                border: Border {
                    color: to_color(p.border, 1.0),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                shadow: Shadow::default(),
                snap: true,
            },
            Background::Color(to_color(p.paper, 1.0)),
        );

        let state = tree.state.downcast_ref::<MinimapWidgetState>();
        let computed = &state.layout;
        if computed.blocks.is_empty() {
            return;
        }

        let vis_top = (visible.y - bounds.y - 12.0).max(0.0);
        let vis_bot = (visible.y + visible.height - bounds.y + 12.0).max(vis_top);

        let start_block = computed.blocks.partition_point(|b| b.y_bot < vis_top);
        let colors = MinimapDrawColors {
            normal: to_color(p.muted_ink, 0.28),
            heading: to_color(p.muted_ink, 0.50),
            error: to_color(p.spell_error, 0.96),
            focus_bg: to_color(p.spell_focus_bg, 1.0),
            focus_ring: to_color(p.accent, 1.0),
        };
        let origin = (bounds.x, bounds.y);

        renderer.with_layer(visible, |renderer| {
            for b in &computed.blocks[start_block..] {
                if b.y_top > vis_bot {
                    break;
                }
                for pill in &computed.pills[b.pill_start..b.pill_end] {
                    let is_focused = self.focused_issue_idx.is_some()
                        && pill.global_issue_idx == self.focused_issue_idx;
                    draw_minimap_pill(renderer, pill, origin, is_focused, &colors);
                }
            }
        });
    }
}

impl<'a, Message: 'a, Theme: 'a, Renderer> From<SpellingMinimap<Message>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::graphics::core::Renderer + 'a,
{
    fn from(w: SpellingMinimap<Message>) -> Self {
        Self::new(w)
    }
}
