//! Unified button-turns-into-dropdown widget (`PopoverDropdown`).
//!
//! Renders a rounded trigger button with a trailing `▾` chevron that morphs in place into an
//! elevated popover card (`p.paper`, `p.border`, drop shadow) whose top header shows the active
//! label and `▴` in `p.accent` above a hairline and selectable option rows.

use crate::kit;
use crate::theme::ThemePalette;
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{
    Alignment, Background, Border, Color, Element, Event, Length, Point, Rectangle, Size, Vector,
    keyboard, mouse,
};

const POPOVER_MARGIN_PX: f32 = 8.0;
const DEFAULT_MAX_MENU_HEIGHT_PX: f32 = 300.0;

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
}

#[derive(Debug, Default)]
struct DropdownState {
    is_open: bool,
    highlighted: Option<usize>,
    keyboard_nav: bool,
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

fn build_badge_box<'a>(
    badge: &str,
    highlighted: bool,
    badge_color: Option<[f32; 4]>,
    p: ThemePalette,
) -> Element<'a, MenuAction> {
    let badge_bg = if highlighted { p.selection } else { p.chrome_bg };
    let fg = badge_color.unwrap_or(if highlighted { p.accent } else { p.muted_ink });
    container(
        text(badge.to_owned())
            .size(10.0)
            .wrapping(text::Wrapping::None)
            .color(kit::rgba(fg)),
    )
    .width(Length::Fixed(36.0))
    .center_x(Length::Fixed(36.0))
    .padding([2, 3])
    .style(move |_| kit::rounded_surface(badge_bg, 4.0.into()))
    .into()
}

fn build_trigger_element<'a>(
    cfg: &PopoverTriggerConfig,
    p: ThemePalette,
) -> Element<'a, MenuAction> {
    let is_picker = matches!(cfg.style, PopoverTriggerStyle::PickerTile { .. });
    let active = matches!(cfg.style, PopoverTriggerStyle::PickerTile { active: true });
    let label_col = if active { p.accent } else { p.ink };
    let pad: [u16; 2] = if is_picker { [5, 7] } else { [6, 10] };

    let mut inner = row![].spacing(7).align_y(Alignment::Center);
    if let Some(ref badge) = cfg.badge {
        inner = inner.push(build_badge_box(badge, active, cfg.badge_color, p));
    }
    inner = inner
        .push(
            text(cfg.label.clone())
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(label_col)),
        )
        .push(space::horizontal())
        .push(
            text("▾")
                .size(10.5)
                .wrapping(text::Wrapping::None)
                .color(kit::dropdown_handle_color_for(p, active)),
        );

    let style = cfg.style;
    button(inner.width(Length::Fill))
        .width(Length::Fill)
        .padding(pad)
        .style(move |_, status| match style {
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
    let mut r = row![].spacing(7).align_y(Alignment::Center);
    if let Some(ref badge) = opt.badge {
        r = r.push(build_badge_box(badge, selected, opt.badge_color, p));
    }
    r = r
        .push(
            text(opt.label.clone())
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(label_col)),
        )
        .push(space::horizontal());
    if selected {
        r = r.push(
            text("✓")
                .size(11.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.accent)),
        );
    }

    let btn = button(r.width(Length::Fill))
        .width(Length::Fill)
        .padding([5, 10])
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

    if let Some(id_str) = opt.id {
        container(btn)
            .id(Id::new(id_str))
            .width(Length::Fill)
            .into()
    } else {
        btn.into()
    }
}

fn build_menu_element<'a, T>(
    cfg: &PopoverTriggerConfig,
    options: &[PopoverOption<T>],
    p: ThemePalette,
) -> Element<'a, MenuAction> {
    let mut header_row = row![].spacing(7).align_y(Alignment::Center);
    if let Some(ref badge) = cfg.badge {
        header_row = header_row.push(build_badge_box(badge, true, cfg.badge_color, p));
    }
    header_row = header_row
        .push(
            text(cfg.label.clone())
                .size(12.0)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.accent)),
        )
        .push(space::horizontal())
        .push(
            text("▴")
                .size(10.5)
                .wrapping(text::Wrapping::None)
                .color(kit::rgba(p.accent)),
        );

    let header = button(header_row.width(Length::Fill))
        .width(Length::Fill)
        .padding([5, 10])
        .style(move |_, status| kit::menu_row_style(status, p))
        .on_press(MenuAction::Close);

    let mut rows_col = column![].spacing(2).width(Length::Fill);
    for (idx, opt) in options.iter().enumerate() {
        rows_col = rows_col.push(build_option_row(idx, opt, p));
    }

    let list_body: Element<'a, MenuAction> = scrollable(rows_col)
        .width(Length::Fill)
        .height(Length::Shrink)
        .into();

    let card_col = column![header, kit::hairline_h(p.border), list_body]
        .spacing(2)
        .width(Length::Fill);

    container(card_col)
        .width(Length::Fill)
        .padding(4)
        .style(move |_| kit::popover_card_style(p))
        .into()
}

/// Custom Iced widget whose button trigger morphs in place into a floating popover menu.
pub struct PopoverDropdown<'a, T, Message> {
    trigger: Element<'a, MenuAction>,
    menu: Element<'a, MenuAction>,
    values: Vec<T>,
    selected_index: Option<usize>,
    on_select: Box<dyn Fn(T) -> Message + 'a>,
    width: Length,
    min_menu_width: f32,
    max_menu_height: f32,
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
        let selected_index = options.iter().position(|o| o.selected);
        let trigger = build_trigger_element(&cfg, palette);
        let menu = build_menu_element(&cfg, &options, palette);
        let values = options.into_iter().map(|o| o.value).collect();
        Self {
            trigger,
            menu,
            values,
            selected_index,
            on_select: Box::new(on_select),
            width: cfg.width,
            min_menu_width: cfg.min_menu_width,
            max_menu_height: cfg.max_menu_height,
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
        operation.container(self.id.as_ref(), layout.bounds());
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
        let state = tree.state.downcast_mut::<DropdownState>();
        if state.is_open {
            return;
        }
        let mut local_msgs = Vec::new();
        let mut local_shell = Shell::new(&mut local_msgs);
        self.trigger.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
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
            state.is_open = true;
            state.highlighted = self.selected_index.or_else(|| (!self.values.is_empty()).then_some(0));
            state.keyboard_nav = false;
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
        self.trigger.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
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
        self.trigger.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        _renderer: &iced::Renderer,
        _viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let state = tree.state.downcast_mut::<DropdownState>();
        if !state.is_open {
            return None;
        }
        let mut trigger_bounds = layout.bounds();
        trigger_bounds.x += translation.x;
        trigger_bounds.y += translation.y;
        Some(overlay::Element::new(Box::new(PopoverDropdownOverlay {
            state,
            menu: &mut self.menu,
            menu_tree: &mut tree.children[1],
            trigger_bounds,
            values: &self.values,
            on_select: self.on_select.as_ref(),
            min_menu_width: self.min_menu_width,
            max_menu_height: self.max_menu_height,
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

struct PopoverDropdownOverlay<'a, 'b, T, Message> {
    state: &'b mut DropdownState,
    menu: &'b mut Element<'a, MenuAction>,
    menu_tree: &'b mut Tree,
    trigger_bounds: Rectangle,
    values: &'b [T],
    on_select: &'b dyn Fn(T) -> Message,
    min_menu_width: f32,
    max_menu_height: f32,
    palette: ThemePalette,
}

impl<T, Message> PopoverDropdownOverlay<'_, '_, T, Message>
where
    T: Clone,
{
    fn handle_keyboard(&mut self, event: &Event, shell: &mut Shell<'_, Message>) -> bool {
        let Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) = event else {
            return false;
        };
        match key {
            keyboard::Key::Named(keyboard::key::Named::Escape) => {
                self.close(shell);
                true
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                self.state.highlighted =
                    step_dropdown_index(self.state.highlighted, self.values.len(), 1);
                self.state.keyboard_nav = true;
                shell.capture_event();
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                self.state.highlighted =
                    step_dropdown_index(self.state.highlighted, self.values.len(), -1);
                self.state.keyboard_nav = true;
                shell.capture_event();
                shell.request_redraw();
                true
            }
            keyboard::Key::Named(keyboard::key::Named::Enter | keyboard::key::Named::Space) => {
                if let Some(idx) = self.state.highlighted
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
        self.state.is_open = false;
        self.state.keyboard_nav = false;
        shell.capture_event();
        shell.invalidate_layout();
        shell.request_redraw();
    }
}

fn keyboard_focus_row_rect(layout: Layout<'_>, idx: usize) -> Option<Rectangle> {
    let col = layout.children().next()?;
    let scroll = col.children().nth(2)?;
    let rows = scroll.children().next()?;
    let target = rows.children().nth(idx)?;
    target.bounds().intersection(&scroll.bounds())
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
        let card_w = self
            .trigger_bounds
            .width
            .max(self.min_menu_width)
            .min(max_w);
        let limits = layout::Limits::new(Size::new(card_w, 0.0), Size::new(card_w, max_h));
        let node = self
            .menu
            .as_widget_mut()
            .layout(self.menu_tree, renderer, &limits);
        let pos = clamp_popover_rect(self.trigger_bounds, node.size(), bounds, POPOVER_MARGIN_PX);
        node.move_to(pos)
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
        if self.state.keyboard_nav
            && let Some(idx) = self.state.highlighted
            && let Some(rect) = keyboard_focus_row_rect(layout, idx)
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
        if self.handle_keyboard(event, shell) {
            return;
        }
        let bounds = layout.bounds();
        if matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. })) && cursor.is_over(bounds)
        {
            self.state.keyboard_nav = false;
        }
        if matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_))) && !cursor.is_over(bounds)
        {
            self.close(shell);
            return;
        }

        let mut local_msgs = Vec::new();
        let mut local_shell = Shell::new(&mut local_msgs);
        self.menu.as_widget_mut().update(
            self.menu_tree,
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            &mut local_shell,
            &bounds,
        );
        merge_shell_flags(shell, local_shell);

        for action in local_msgs {
            match action {
                MenuAction::Toggle => {}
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

        if cursor.is_over(bounds)
            && matches!(
                event,
                Event::Mouse(
                    mouse::Event::ButtonPressed(_)
                        | mouse::Event::ButtonReleased(_)
                        | mouse::Event::WheelScrolled { .. }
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
