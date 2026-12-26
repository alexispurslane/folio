//! Unified button-turns-into-dropdown widget (`PopoverDropdown`).
//!
//! Renders a rounded trigger button with a trailing `▾` chevron that morphs in place into an
//! elevated popover card (`p.paper`, `p.border`, drop shadow) whose top header shows the active
//! label and `▴` in `p.accent` above a hairline and selectable option rows.

use crate::{icons, kit};
use crate::theme::ThemePalette;
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::text::{self as adv_text, Paragraph as _};
use iced::advanced::widget::operation::{self, Focusable, Scrollable};
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::widget::{button, column, container, row, text};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Length, Point, Rectangle, Size, Task,
    Vector, keyboard, mouse,
};
use std::any::Any;

use crate::kit::POPOVER_MARGIN_PX;
const DEFAULT_MAX_MENU_HEIGHT_PX: f32 = 300.0;
const ROW_MARKER_ID: &str = "__folio_popover_option_row__";

/// Stable widget ID for the downward chevron on a closed [`PopoverDropdown`] trigger.
pub const POPOVER_CHEVRON_DOWN_ID: &str = "popover-chevron-down";
/// Stable widget ID for the morphing top header button on an open [`PopoverDropdown`] card.
pub const POPOVER_OPEN_HEADER_ID: &str = "popover-open-header";
/// Stable widget ID for the checkmark icon on the currently selected option row.
pub const POPOVER_SELECTED_CHECK_ID: &str = "popover-selected-check";

/// One selectable option inside a [`PopoverDropdown`].
#[derive(Debug, Clone)]
pub struct PopoverOption<T> {
    pub value: T,
    pub label: String,
    pub badge: Option<String>,
    pub badge_color: Option<[f32; 4]>,
    pub selected: bool,
    pub id: Option<&'static str>,
}

impl<T> PopoverOption<T> {
    /// Creates a plain text option with no badge.
    pub fn plain(value: T, label: impl Into<String>, selected: bool) -> Self {
        Self {
            value,
            label: label.into(),
            badge: None,
            badge_color: None,
            selected,
            id: None,
        }
    }

    /// Attaches a leading short badge (such as `H2` or `!`) and optional semantic color.
    pub fn with_badge(mut self, badge: impl Into<String>, color: Option<[f32; 4]>) -> Self {
        self.badge = Some(badge.into());
        self.badge_color = color;
        self
    }

    /// Attaches a stable widget ID to this option row.
    pub fn with_id(mut self, id: &'static str) -> Self {
        self.id = Some(id);
        self
    }
}

/// Visual role of the closed trigger button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopoverTriggerStyle {
    /// Form control button matching [`kit::dropdown_trigger_style`].
    Control,
    /// Block Picker / Turn Into tile button, optionally highlighted when its group is active.
    PickerTile { active: bool },
}

/// Layout and visual settings for a [`PopoverDropdown`].
#[derive(Debug, Clone)]
pub struct PopoverTriggerConfig {
    pub label: String,
    pub badge: Option<String>,
    pub badge_color: Option<[f32; 4]>,
    pub style: PopoverTriggerStyle,
    pub width: Length,
    pub min_menu_width: f32,
    pub max_menu_height: f32,
}

impl PopoverTriggerConfig {
    /// Default full-width form control trigger displaying `label`.
    pub fn control(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            badge: None,
            badge_color: None,
            style: PopoverTriggerStyle::Control,
            width: Length::Fill,
            min_menu_width: 0.0,
            max_menu_height: DEFAULT_MAX_MENU_HEIGHT_PX,
        }
    }

    /// Block Picker / Turn Into grouped tile trigger displaying `badge` + `label` + `▾`.
    pub fn picker_tile(
        label: impl Into<String>,
        badge: impl Into<String>,
        badge_color: Option<[f32; 4]>,
        active: bool,
    ) -> Self {
        Self {
            label: label.into(),
            badge: Some(badge.into()),
            badge_color,
            style: PopoverTriggerStyle::PickerTile { active },
            width: Length::Fill,
            min_menu_width: 176.0,
            max_menu_height: DEFAULT_MAX_MENU_HEIGHT_PX,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum MenuAction {
    Toggle,
    Close,
    Select(usize),
    Scrolled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum DropdownOpenState {
    #[default]
    Closed,
    Open {
        highlighted: Option<usize>,
        keyboard_nav: bool,
        pending_scroll: bool,
    },
}

#[derive(Debug, Default)]
struct DropdownState {
    open: DropdownOpenState,
    is_focused: bool,
    default_highlight: Option<usize>,
    focus_ring_rect: Option<Rectangle>,
}

impl DropdownState {
    fn is_open(&self) -> bool {
        matches!(self.open, DropdownOpenState::Open { .. })
    }

    fn open_with(&mut self, highlighted: Option<usize>, keyboard_nav: bool) {
        self.open = DropdownOpenState::Open {
            highlighted,
            keyboard_nav,
            pending_scroll: true,
        };
        self.focus_ring_rect = None;
    }

    fn close(&mut self) {
        self.open = DropdownOpenState::Closed;
        self.focus_ring_rect = None;
    }

    fn highlighted(&self) -> Option<usize> {
        match self.open {
            DropdownOpenState::Closed => None,
            DropdownOpenState::Open { highlighted, .. } => highlighted,
        }
    }

    fn keyboard_nav(&self) -> bool {
        matches!(
            self.open,
            DropdownOpenState::Open {
                keyboard_nav: true,
                ..
            }
        )
    }

    fn take_pending_scroll(&mut self) -> bool {
        match &mut self.open {
            DropdownOpenState::Open { pending_scroll, .. } => {
                std::mem::replace(pending_scroll, false)
            }
            DropdownOpenState::Closed => false,
        }
    }

    fn set_highlighted(&mut self, idx: Option<usize>, keyboard_nav: bool) {
        if let DropdownOpenState::Open {
            highlighted,
            keyboard_nav: nav,
            ..
        } = &mut self.open
        {
            *highlighted = idx;
            *nav = keyboard_nav;
        }
    }

    fn clear_keyboard_nav(&mut self) {
        if let DropdownOpenState::Open { keyboard_nav, .. } = &mut self.open {
            *keyboard_nav = false;
        }
    }
}

impl Focusable for DropdownState {
    fn is_focused(&self) -> bool {
        self.is_focused
    }

    fn focus(&mut self) {
        self.is_focused = true;
    }

    fn unfocus(&mut self) {
        self.is_focused = false;
    }
}

struct OpenDropdownOp {
    target: Id,
}

impl<T> Operation<T> for OpenDropdownOp {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn custom(&mut self, id: Option<&Id>, _bounds: Rectangle, state: &mut dyn Any) {
        if id == Some(&self.target)
            && let Some(dd) = state.downcast_mut::<DropdownState>()
        {
            let default_idx = dd.default_highlight;
            dd.is_focused = true;
            dd.open_with(default_idx, true);
        }
    }
}

/// Returns an Iced [`Task`] that opens the [`PopoverDropdown`] matching `id` in keyboard
/// navigation mode, highlighting its currently selected (or first) option.
pub fn open_popover_dropdown<Message: Send + 'static>(id: Id) -> Task<Message> {
    iced::advanced::widget::operate(OpenDropdownOp { target: id })
}

fn row_marker_id() -> Id {
    Id::new(ROW_MARKER_ID)
}

/// Clamps the top-left position of an opened dropdown card inside window bounds while
/// preserving in-place alignment over `trigger` whenever room permits.
pub fn clamp_popover_rect(
    trigger: Rectangle,
    card_size: Size,
    window: Size,
    margin: f32,
) -> Point {
    let max_x = (window.width - card_size.width - margin).max(margin);
    let max_y = (window.height - card_size.height - margin).max(margin);
    Point::new(
        trigger.x.clamp(margin, max_x),
        trigger.y.clamp(margin, max_y),
    )
}

/// Steps keyboard highlight index cyclically by `delta` within `0..len`.
pub fn step_dropdown_index(current: Option<usize>, len: usize, delta: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let Some(idx) = current.filter(|&i| i < len) else {
        return Some(if delta >= 0 { 0 } else { len - 1 });
    };
    Some((idx as isize + delta).rem_euclid(len as isize) as usize)
}

fn touch_event_cursor(event: &Event) -> Option<mouse::Cursor> {
    match event {
        Event::Touch(
            iced::touch::Event::FingerPressed { position, .. }
            | iced::touch::Event::FingerMoved { position, .. }
            | iced::touch::Event::FingerLifted { position, .. },
        ) => Some(mouse::Cursor::Available(*position)),
        _ => None,
    }
}

fn effective_touch_cursor(cursor: mouse::Cursor, event: &Event) -> mouse::Cursor {
    match cursor {
        mouse::Cursor::Unavailable => touch_event_cursor(event).unwrap_or(cursor),
        translated_or_levitating => translated_or_levitating,
    }
}

fn is_press_event(event: &Event) -> bool {
    matches!(
        event,
        Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(iced::touch::Event::FingerPressed { .. })
    )
}

fn merge_shell_flags<Message>(dst: &mut Shell<'_, Message>, src: Shell<'_, MenuAction>) {
    if src.is_event_captured() {
        dst.capture_event();
    }
    if src.is_layout_invalid() {
        dst.invalidate_layout();
    }
    if src.are_widgets_invalid() {
        dst.invalidate_widgets();
    }
    dst.request_redraw_at(src.redraw_request());
}

fn clipped_label<'a>(label: String, color: [f32; 4]) -> Element<'a, MenuAction> {
    let font_px = if kit::touch_min_h().is_some() {
        14.5
    } else {
        12.0
    };
    container(
        text(label)
            .size(font_px)
            .wrapping(text::Wrapping::None)
            .color(kit::rgba(color)),
    )
    .width(Length::Fill)
    .clip(true)
    .into()
}

fn build_trigger_element<'a>(
    cfg: &PopoverTriggerConfig,
    p: ThemePalette,
) -> Element<'a, MenuAction> {
    let is_picker = matches!(cfg.style, PopoverTriggerStyle::PickerTile { .. });
    let active = matches!(cfg.style, PopoverTriggerStyle::PickerTile { active: true });
    let label_col = if active { p.accent } else { p.ink };
    let min_h = kit::touch_min_h();
    let icon_px = if min_h.is_some() { 18.0 } else { 13.0 };

    let mut inner = row![].spacing(kit::touch_u32(7)).align_y(Alignment::Center);
    if let Some(ref badge) = cfg.badge {
        inner = inner.push(kit::picker_badge_box(badge, active, cfg.badge_color, p));
    }
    inner = inner
        .push(clipped_label(cfg.label.clone(), label_col))
        .push(
            container(icons::icon_svg(
                icons::CHEVRON_DOWN_SVG,
                icon_px,
                kit::dropdown_handle_color_for(p, active),
            ))
            .id(Id::new(POPOVER_CHEVRON_DOWN_ID)),
        );

    let style = cfg.style;
    let btn = if let Some(h) = min_h {
        let pad: [u16; 2] = if is_picker { [0, 10] } else { [0, 12] };
        button(inner.width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fixed(h))
            .padding(pad)
    } else {
        let pad: [u16; 2] = if is_picker { [5, 7] } else { [6, 10] };
        button(inner.width(Length::Fill))
            .width(Length::Fill)
            .padding(pad)
    };
    btn.style(move |_, status| match style {
            PopoverTriggerStyle::Control => kit::dropdown_trigger_style(status, p),
            PopoverTriggerStyle::PickerTile { active } => {
                if active {
                    kit::tab_toggle_style(true, status, p)
                } else {
                    kit::menu_row_style(status, p)
                }
            }
        })
        .on_press(MenuAction::Toggle)
        .into()
}

fn build_option_row<'a, T>(
    idx: usize,
    opt: &PopoverOption<T>,
    p: ThemePalette,
) -> Element<'a, MenuAction> {
    let selected = opt.selected;
    let label_col = if selected { p.accent } else { p.ink };
    let min_h = kit::touch_min_h();
    let icon_px = if min_h.is_some() { 18.0 } else { 13.0 };
    let mut r = row![].spacing(kit::touch_u32(7)).align_y(Alignment::Center);
    if let Some(ref badge) = opt.badge {
        r = r.push(kit::picker_badge_box(badge, selected, opt.badge_color, p));
    }
    r = r.push(clipped_label(opt.label.clone(), label_col));
    if selected {
        r = r.push(
            container(icons::icon_svg(
                icons::CHECK_SVG,
                icon_px,
                kit::rgba(p.accent),
            ))
            .id(Id::new(POPOVER_SELECTED_CHECK_ID)),
        );
    }

    let base_btn = if let Some(h) = min_h {
        button(r.width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fixed(h))
            .padding([0, 12])
    } else {
        button(r.width(Length::Fill))
            .width(Length::Fill)
            .padding([5, 10])
    };
    let btn = base_btn
        .style(move |_, status| {
            if selected {
                button::Style {
                    background: Some(Background::Color(kit::rgba(p.selection))),
                    text_color: kit::rgba(p.accent),
                    border: Border {
                        radius: 5.0.into(),
                        ..Border::default()
                    },
                    ..button::Style::default()
                }
            } else {
                kit::menu_row_style(status, p)
            }
        })
        .on_press(MenuAction::Select(idx));

    let inner: Element<'a, MenuAction> = if let Some(id_str) = opt.id {
        container(btn).id(Id::new(id_str)).width(Length::Fill).into()
    } else {
        btn.into()
    };
    container(inner)
        .id(row_marker_id())
        .width(Length::Fill)
        .into()
}

fn build_menu_element<'a, T>(
    cfg: &PopoverTriggerConfig,
    options: &[PopoverOption<T>],
    p: ThemePalette,
) -> Element<'a, MenuAction> {
    let min_h = kit::touch_min_h();
    let icon_px = if min_h.is_some() { 18.0 } else { 13.0 };
    let mut header_row = row![].spacing(kit::touch_u32(7)).align_y(Alignment::Center);
    if let Some(ref badge) = cfg.badge {
        header_row = header_row.push(kit::picker_badge_box(badge, true, cfg.badge_color, p));
    }
    header_row = header_row
        .push(clipped_label(cfg.label.clone(), p.accent))
        .push(icons::icon_svg(
            icons::CHEVRON_UP_SVG,
            icon_px,
            kit::rgba(p.accent),
        ));

    let header_btn = if let Some(h) = min_h {
        button(header_row.width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fixed(h))
            .padding([0, 12])
    } else {
        button(header_row.width(Length::Fill))
            .width(Length::Fill)
            .padding([5, 10])
    };
    let header = container(
        header_btn
            .style(move |_, status| kit::menu_row_style(status, p))
            .on_press(MenuAction::Close),
    )
    .id(Id::new(POPOVER_OPEN_HEADER_ID))
    .width(Length::Fill);

    let mut rows_col = column![].spacing(2).width(Length::Fill);
    for (idx, opt) in options.iter().enumerate() {
        rows_col = rows_col.push(build_option_row(idx, opt, p));
    }

    let list_body: Element<'a, MenuAction> = crate::kinetic_scrollable::kinetic_scrollable(rows_col)
        .width(Length::Fill)
        .height(Length::Shrink)
        .on_scroll(|_| MenuAction::Scrolled)
        .into();

    let card_col = column![header, kit::hairline_h(p.border), list_body]
        .spacing(2)
        .width(Length::Fill);

    container(card_col)
        .width(Length::Fill)
        .padding(4)
        .style(move |_| kit::elevated_popover_surface(p))
        .into()
}

/// Custom Iced widget whose button trigger morphs in place into a floating popover menu.
pub struct PopoverDropdown<'a, T, Message> {
    trigger: Element<'a, MenuAction>,
    menu: Element<'a, MenuAction>,
    values: Vec<T>,
    row_labels: Vec<(String, bool)>,
    selected_index: Option<usize>,
    on_select: Box<dyn Fn(T) -> Message + 'a>,
    width: Length,
    min_menu_width: f32,
    max_menu_height: f32,
    touch_density: crate::responsive::ChromeTouchDensity,
    palette: ThemePalette,
    id: Option<Id>,
}

impl<'a, T, Message> PopoverDropdown<'a, T, Message>
where
    T: Clone + 'a,
    Message: 'a,
{
    /// Constructs a [`PopoverDropdown`] from explicit trigger configuration and rich option items.
    pub fn new(
        cfg: PopoverTriggerConfig,
        options: Vec<PopoverOption<T>>,
        on_select: impl Fn(T) -> Message + 'a,
        palette: ThemePalette,
    ) -> Self {
        let touch_density = kit::active_touch_density();
        let selected_index = options.iter().position(|o| o.selected);
        let trigger = build_trigger_element(&cfg, palette);
        let menu = build_menu_element(&cfg, &options, palette);
        let mut row_labels = Vec::with_capacity(options.len() + 1);
        row_labels.push((cfg.label.clone(), cfg.badge.is_some()));
        for opt in &options {
            row_labels.push((opt.label.clone(), opt.badge.is_some()));
        }
        let values = options.into_iter().map(|o| o.value).collect();
        Self {
            trigger,
            menu,
            values,
            row_labels,
            selected_index,
            on_select: Box::new(on_select),
            width: cfg.width,
            min_menu_width: cfg.min_menu_width,
            max_menu_height: cfg.max_menu_height,
            touch_density,
            palette,
            id: None,
        }
    }

    /// Sets the horizontal [`Length`] of the closed trigger button.
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }

    /// Sets a minimum width in logical pixels for the opened popover menu card.
    pub fn min_menu_width(mut self, width: f32) -> Self {
        self.min_menu_width = width;
        self
    }

    /// Sets a maximum height in logical pixels for the opened popover menu card.
    pub fn max_menu_height(mut self, height: f32) -> Self {
        self.max_menu_height = height;
        self
    }

    /// Attaches a stable widget [`Id`] to the trigger button.
    pub fn id(mut self, id: Id) -> Self {
        self.id = Some(id);
        self
    }

    fn default_highlight_index(&self) -> Option<usize> {
        self.selected_index
            .or_else(|| (!self.values.is_empty()).then_some(0))
    }
}

impl<'a, T, Message> Widget<Message, iced::Theme, iced::Renderer>
    for PopoverDropdown<'a, T, Message>
where
    T: Clone + 'a,
    Message: 'a,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<DropdownState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(DropdownState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.trigger), Tree::new(&self.menu)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.trigger, &self.menu]);
    }

    fn size(&self) -> Size<Length> {
        Size::new(self.width, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let constrained = limits.width(self.width);
        self.trigger
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &constrained)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let default_index = self.default_highlight_index();
        let state = tree.state.downcast_mut::<DropdownState>();
        state.default_highlight = default_index;
        operation.container(self.id.as_ref(), layout.bounds());
        operation.focusable(self.id.as_ref(), layout.bounds(), state);
        operation.custom(self.id.as_ref(), layout.bounds(), state);
        operation.traverse(&mut |operation| {
            self.trigger.as_widget_mut().operate(
                &mut tree.children[0],
                layout,
                renderer,
                operation,
            );
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let default_idx = self.default_highlight_index();
        let state = tree.state.downcast_mut::<DropdownState>();
        if state.is_open() {
            return;
        }
        let effective_cursor = effective_touch_cursor(cursor, event);
        if is_press_event(event)
            && !effective_cursor.is_over(layout.bounds())
            && state.is_focused
        {
            state.is_focused = false;
            shell.request_redraw();
        }
        if state.is_focused
            && let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = event
            && !modifiers.control()
            && !modifiers.alt()
            && !modifiers.logo()
            && matches!(
                key,
                keyboard::Key::Named(
                    keyboard::key::Named::Enter
                        | keyboard::key::Named::Space
                        | keyboard::key::Named::ArrowDown
                        | keyboard::key::Named::ArrowUp
                )
            )
        {
            state.open_with(default_idx, true);
            shell.capture_event();
            shell.invalidate_layout();
            shell.request_redraw();
            return;
        }
        let mut local_msgs = Vec::new();
        let mut local_shell = Shell::new(&mut local_msgs);
        self.trigger.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            effective_cursor,
            renderer,
            clipboard,
            &mut local_shell,
            viewport,
        );
        merge_shell_flags(shell, local_shell);
        if local_msgs
            .iter()
            .any(|m| matches!(m, MenuAction::Toggle))
        {
            state.is_focused = true;
            state.open_with(default_idx, false);
            shell.capture_event();
            shell.invalidate_layout();
            shell.request_redraw();
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<DropdownState>();
        let effective_cursor = if state.is_open() {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        self.trigger.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            effective_cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<DropdownState>();
        let effective_cursor = if state.is_open() {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        self.trigger.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            effective_cursor,
            viewport,
        );
        if state.is_focused && !state.is_open() {
            use iced::advanced::Renderer as _;
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: Border {
                        color: kit::rgba(self.palette.accent),
                        width: 1.5,
                        radius: 6.0.into(),
                    },
                    ..renderer::Quad::default()
                },
                Background::Color(Color::TRANSPARENT),
            );
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        _renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let state = tree.state.downcast_mut::<DropdownState>();
        if !state.is_open() {
            return None;
        }
        let mut trigger_bounds = layout.bounds();
        trigger_bounds.x += translation.x;
        trigger_bounds.y += translation.y;
        if viewport.width > 0.0
            && viewport.height > 0.0
            && trigger_bounds.intersection(viewport).is_none()
        {
            state.close();
            return None;
        }
        Some(overlay::Element::new(Box::new(PopoverDropdownOverlay {
            state,
            menu: &mut self.menu,
            menu_tree: &mut tree.children[1],
            trigger_bounds,
            values: &self.values,
            row_labels: &self.row_labels,
            on_select: self.on_select.as_ref(),
            min_menu_width: self.min_menu_width,
            max_menu_height: self.max_menu_height,
            touch_density: self.touch_density,
            palette: self.palette,
        })))
    }
}

impl<'a, T, Message> From<PopoverDropdown<'a, T, Message>> for Element<'a, Message>
where
    T: Clone + 'a,
    Message: 'a,
{
    fn from(dropdown: PopoverDropdown<'a, T, Message>) -> Self {
        Self::new(dropdown)
    }
}

struct InspectMenuRows {
    marker_id: Id,
    scroll_bounds: Option<Rectangle>,
    content_bounds: Option<Rectangle>,
    translation: Vector,
    rows: Vec<Rectangle>,
}

impl InspectMenuRows {
    fn new() -> Self {
        Self {
            marker_id: row_marker_id(),
            scroll_bounds: None,
            content_bounds: None,
            translation: Vector::ZERO,
            rows: Vec::new(),
        }
    }
}

impl Operation for InspectMenuRows {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        content_bounds: Rectangle,
        translation: Vector,
        _state: &mut dyn Scrollable,
    ) {
        if self.scroll_bounds.is_none() {
            self.scroll_bounds = Some(bounds);
            self.content_bounds = Some(content_bounds);
            self.translation = translation;
        }
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        if id == Some(&self.marker_id) {
            self.rows.push(bounds);
        }
    }
}

struct ScrollMenuToY {
    target_y: f32,
    applied: bool,
}

impl Operation for ScrollMenuToY {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        _bounds: Rectangle,
        _content_bounds: Rectangle,
        _translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if !self.applied {
            state.scroll_to(operation::scrollable::AbsoluteOffset {
                x: None,
                y: Some(self.target_y),
            });
            self.applied = true;
        }
    }
}

fn measure_intrinsic_menu_width(
    renderer: &iced::Renderer,
    row_labels: &[(String, bool)],
    touch_density: crate::responsive::ChromeTouchDensity,
) -> f32 {
    use adv_text::Renderer as _;
    type P = <iced::Renderer as adv_text::Renderer>::Paragraph;
    let font = renderer.default_font();
    let is_touch = touch_density.is_touch();
    let font_px = if is_touch { 14.5 } else { 12.0 };
    let extra_px = if is_touch { 82.0 } else { 64.0 };
    let mut widest = 0.0_f32;
    for (label, has_badge) in row_labels {
        let para = P::with_text(adv_text::Text {
            content: label.as_str(),
            bounds: Size::INFINITE,
            size: iced::Pixels(font_px),
            line_height: adv_text::LineHeight::default(),
            font,
            align_x: adv_text::Alignment::Left,
            align_y: iced::alignment::Vertical::Top,
            shaping: adv_text::Shaping::Auto,
            wrapping: adv_text::Wrapping::None,
        });
        let badge_px = if *has_badge {
            if is_touch { 54.0 } else { 43.0 }
        } else {
            0.0
        };
        let needed = (para.min_width() + badge_px + extra_px).ceil();
        widest = widest.max(needed);
    }
    widest
}

struct PopoverDropdownOverlay<'a, 'b, T, Message> {
    state: &'b mut DropdownState,
    menu: &'b mut Element<'a, MenuAction>,
    menu_tree: &'b mut Tree,
    trigger_bounds: Rectangle,
    values: &'b [T],
    row_labels: &'b [(String, bool)],
    on_select: &'b dyn Fn(T) -> Message,
    min_menu_width: f32,
    max_menu_height: f32,
    touch_density: crate::responsive::ChromeTouchDensity,
    palette: ThemePalette,
}

impl<T, Message> PopoverDropdownOverlay<'_, '_, T, Message>
where
    T: Clone,
{
    fn sync_scroll_and_focus_ring(
        &mut self,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        scroll_into_view: bool,
    ) {
        let Some(idx) = self.state.highlighted() else {
            self.state.focus_ring_rect = None;
            return;
        };
        let mut inspect = InspectMenuRows::new();
        self.menu
            .as_widget_mut()
            .operate(self.menu_tree, layout, renderer, &mut inspect);
        let (Some(scroll_bounds), Some(content_bounds), Some(row_rect)) = (
            inspect.scroll_bounds,
            inspect.content_bounds,
            inspect.rows.get(idx).copied(),
        ) else {
            self.state.focus_ring_rect = None;
            return;
        };

        let mut scroll_y = inspect.translation.y;
        if scroll_into_view {
            let view_h = scroll_bounds.height;
            let max_scroll = (content_bounds.height - view_h).max(0.0);
            let row_top = row_rect.y - scroll_bounds.y;
            let row_bot = row_top + row_rect.height;
            let target_y = if row_top < scroll_y {
                Some(row_top.clamp(0.0, max_scroll))
            } else if row_bot > scroll_y + view_h {
                Some((row_bot - view_h).clamp(0.0, max_scroll))
            } else {
                None
            };
            if let Some(y) = target_y {
                let mut scroll_op = ScrollMenuToY {
                    target_y: y,
                    applied: false,
                };
                self.menu
                    .as_widget_mut()
                    .operate(self.menu_tree, layout, renderer, &mut scroll_op);
                scroll_y = y;
            }
        }

        let shifted = Rectangle {
            x: row_rect.x - inspect.translation.x,
            y: row_rect.y - scroll_y,
            width: row_rect.width,
            height: row_rect.height,
        };
        self.state.focus_ring_rect = shifted.intersection(&scroll_bounds);
    }

    fn move_highlight(
        &mut self,
        next: Option<usize>,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Message>,
    ) {
        self.state.set_highlighted(next, true);
        self.sync_scroll_and_focus_ring(layout, renderer, true);
        shell.capture_event();
        shell.request_redraw();
    }

    fn handle_keyboard(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Message>,
    ) -> bool {
        let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else {
            return false;
        };
        match key {
            keyboard::Key::Named(keyboard::key::Named::Escape) => {
                self.close(shell);
                true
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                let next = step_dropdown_index(self.state.highlighted(), self.values.len(), 1);
                self.move_highlight(next, layout, renderer, shell);
                true
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                let next = step_dropdown_index(self.state.highlighted(), self.values.len(), -1);
                self.move_highlight(next, layout, renderer, shell);
                true
            }
            keyboard::Key::Named(keyboard::key::Named::Home) => {
                let next = (!self.values.is_empty()).then_some(0);
                self.move_highlight(next, layout, renderer, shell);
                true
            }
            keyboard::Key::Named(keyboard::key::Named::End) => {
                let next = self.values.len().checked_sub(1);
                self.move_highlight(next, layout, renderer, shell);
                true
            }
            keyboard::Key::Named(keyboard::key::Named::Enter | keyboard::key::Named::Space) => {
                if let Some(idx) = self.state.highlighted()
                    && let Some(val) = self.values.get(idx)
                {
                    shell.publish((self.on_select)(val.clone()));
                }
                self.close(shell);
                true
            }
            keyboard::Key::Named(
                keyboard::key::Named::Backspace | keyboard::key::Named::Delete,
            ) => {
                // Absorb destructive editing keys while a dropdown menu is open so parent
                // popups (such as an empty BlockMenu) cannot delete manuscript blocks behind it.
                shell.capture_event();
                true
            }
            _ => false,
        }
    }

    fn close(&mut self, shell: &mut Shell<'_, Message>) {
        self.state.close();
        shell.capture_event();
        shell.invalidate_layout();
        shell.request_redraw();
    }
}

impl<T, Message> overlay::Overlay<Message, iced::Theme, iced::Renderer>
    for PopoverDropdownOverlay<'_, '_, T, Message>
where
    T: Clone,
{
    fn layout(&mut self, renderer: &iced::Renderer, bounds: Size) -> layout::Node {
        let max_w = (bounds.width - POPOVER_MARGIN_PX * 2.0).max(1.0);
        let max_h = (bounds.height - POPOVER_MARGIN_PX * 2.0)
            .min(self.max_menu_height)
            .max(1.0);
        let intrinsic_w =
            measure_intrinsic_menu_width(renderer, self.row_labels, self.touch_density);
        let card_w = self
            .trigger_bounds
            .width
            .max(self.min_menu_width)
            .max(intrinsic_w)
            .min(max_w);
        let limits = layout::Limits::new(Size::new(card_w, 0.0), Size::new(card_w, max_h));
        let node = self
            .menu
            .as_widget_mut()
            .layout(self.menu_tree, renderer, &limits);
        let pos = clamp_popover_rect(self.trigger_bounds, node.size(), bounds, POPOVER_MARGIN_PX);
        let moved = node.move_to(pos);
        let pending_scroll = self.state.take_pending_scroll();
        self.sync_scroll_and_focus_ring(Layout::new(&moved), renderer, pending_scroll);
        moved
    }

    fn draw(
        &self,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        let bounds = layout.bounds();
        self.menu
            .as_widget()
            .draw(self.menu_tree, renderer, theme, style, layout, cursor, &bounds);
        if self.state.keyboard_nav()
            && let Some(rect) = self.state.focus_ring_rect
        {
            use iced::advanced::Renderer as _;
            renderer.fill_quad(
                renderer::Quad {
                    bounds: rect,
                    border: Border {
                        color: kit::rgba(self.palette.accent),
                        width: 1.5,
                        radius: 5.0.into(),
                    },
                    ..renderer::Quad::default()
                },
                Background::Color(Color::TRANSPARENT),
            );
        }
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        if self.handle_keyboard(event, layout, renderer, shell) {
            return;
        }
        let bounds = layout.bounds();
        let effective_cursor = effective_touch_cursor(cursor, event);
        if (matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. }))
            || matches!(event, Event::Touch(iced::touch::Event::FingerPressed { .. })))
            && effective_cursor.is_over(bounds)
        {
            self.state.clear_keyboard_nav();
        }
        if is_press_event(event) && !effective_cursor.is_over(bounds) {
            self.close(shell);
            return;
        }

        let mut local_msgs = Vec::new();
        let mut local_shell = Shell::new(&mut local_msgs);
        self.menu.as_widget_mut().update(
            self.menu_tree,
            event,
            layout,
            effective_cursor,
            renderer,
            clipboard,
            &mut local_shell,
            &bounds,
        );
        merge_shell_flags(shell, local_shell);

        let mut scrolled = false;
        for action in local_msgs {
            match action {
                MenuAction::Toggle => {}
                MenuAction::Scrolled => {
                    scrolled = true;
                }
                MenuAction::Close => {
                    self.close(shell);
                    return;
                }
                MenuAction::Select(idx) => {
                    if let Some(val) = self.values.get(idx) {
                        shell.publish((self.on_select)(val.clone()));
                    }
                    self.close(shell);
                    return;
                }
            }
        }
        if scrolled {
            self.sync_scroll_and_focus_ring(layout, renderer, false);
        }

        if effective_cursor.is_over(bounds)
            && matches!(
                event,
                Event::Mouse(
                    mouse::Event::ButtonPressed(_)
                        | mouse::Event::ButtonReleased(_)
                        | mouse::Event::WheelScrolled { .. }
                ) | Event::Touch(
                    iced::touch::Event::FingerPressed { .. }
                        | iced::touch::Event::FingerMoved { .. }
                        | iced::touch::Event::FingerLifted { .. }
                )
            )
        {
            shell.capture_event();
        }
    }

    fn operate(
        &mut self,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.menu
            .as_widget_mut()
            .operate(self.menu_tree, layout, renderer, operation);
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let bounds = layout.bounds();
        self.menu
            .as_widget()
            .mouse_interaction(self.menu_tree, layout, cursor, &bounds, renderer)
    }
}
