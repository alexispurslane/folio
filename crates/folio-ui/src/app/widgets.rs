//! Synchronous root global shortcut interception, document/browser utilities, and default draft copy.

use super::selection_toolbar::SelectionFormatAction;
use super::Message;
use crate::command_palette::{PaletteHotkey, PaletteMessage, PaletteNavKey};
use folio_core::{DocumentBuffer, KeymapMode};
use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget, tree};
use iced::advanced::{Clipboard, Shell};
use iced::{Element, Event, Length, Rectangle, Size, Vector, keyboard, mouse};
use std::path::Path;

/// Exclusive overlay state inspected by `GlobalShortcutLayer` before child widgets run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShortcutOverlayState {
    #[default]
    None,
    /// Non-blocking dismissable popup (for example FileMenu, ContextMenu, Autocomplete,
    /// CommentEditor, SelectionLinkEditor, UpdatePopover, SessionTimerPopover).
    DismissablePopup,
    /// Fuzzy picker or Command Palette accepting Up/Down/Ctrl+P/Ctrl+N/Ctrl+G navigation.
    PaletteLike {
        /// True when `BlockMenu` has an empty filter query so Backspace/Delete deletes blocks.
        empty_block_menu: bool,
    },
    /// Auto-saving Settings preferences modal: Escape dismisses and Command Palette hotkey
    /// (`Ctrl+Shift+P` / `M-x`) switches cleanly to the palette; all editor/search/file global
    /// shortcuts stay blocked so they cannot pierce Settings inputs or steal focus behind it.
    SettingsModal,
    /// Blocking form or confirmation modal (`CitationEditor`, `EditEntity`, `KillRingPicker`,
    /// `ConfirmConvertToMetadata`, `UnsavedChangesConfirm`, `Publish`, `SubstackWizard`).
    /// Only Escape (`DismissOverlay`) intercepts; all other global shortcuts pass through.
    BlockingModal,
}

/// Read-only application context inspected by `GlobalShortcutLayer` before child widgets run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutContext {
    pub keymap_mode: KeymapMode,
    pub overlay: ShortcutOverlayState,
}

impl ShortcutContext {
    /// Returns `true` when Escape should dispatch `Message::DismissOverlay`.
    #[must_use]
    pub const fn has_dismissable_overlay(self) -> bool {
        !matches!(self.overlay, ShortcutOverlayState::None)
    }

    /// Returns `true` when a blocking modal is open and non-Escape global shortcuts must stay gated.
    #[must_use]
    pub const fn is_blocking_modal(self) -> bool {
        matches!(self.overlay, ShortcutOverlayState::BlockingModal)
    }

    /// Returns `true` when a fuzzy palette/picker overlay is active.
    #[must_use]
    pub const fn is_palette_like(self) -> bool {
        matches!(self.overlay, ShortcutOverlayState::PaletteLike { .. })
    }

    /// Returns `true` when `BlockMenu` is open with an empty filter query.
    #[must_use]
    pub const fn is_empty_block_menu(self) -> bool {
        matches!(
            self.overlay,
            ShortcutOverlayState::PaletteLike {
                empty_block_menu: true
            }
        )
    }
}

/// Disposition returned by [`map_global_shortcut`] for one incoming Iced event.
#[derive(Debug)]
pub enum ShortcutDispatch {
    /// Publish `Message`, capture the event, and stop propagation before any child widget sees it.
    Intercept(Message),
    /// Capture and drop the event without publishing (used for held-key repeat on toggle hotkeys).
    Suppress,
    /// Publish `Message` without capturing, allowing child widgets to also process the event.
    Observe(Message),
    /// Do not act on the event; forward it normally to child widgets.
    PassThrough,
}

/// Exclusive inline-overlay keyboard shortcut mode active in `GlobalShortcutLayer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum InlineOverlayShortcutMode {
    #[default]
    None,
    SelectionLink,
    ConfirmConvertMetadata,
    BlockPickerGrid,
    UnicodePicker {
        query_empty: bool,
    },
}

/// Root Iced widget that synchronously intercepts global keyboard shortcuts before any focused
/// child widget (including `text_input`, `DocumentWidget`, and open dropdown overlays) sees them.
pub(super) struct GlobalShortcutLayer<'a, Theme, Renderer> {
    ctx: ShortcutContext,
    inline_mode: InlineOverlayShortcutMode,
    content: Element<'a, Message, Theme, Renderer>,
}

impl<'a, Theme, Renderer> GlobalShortcutLayer<'a, Theme, Renderer> {
    pub(super) fn new(
        ctx: ShortcutContext,
        content: impl Into<Element<'a, Message, Theme, Renderer>>,
    ) -> Self {
        Self {
            ctx,
            inline_mode: InlineOverlayShortcutMode::None,
            content: content.into(),
        }
    }

    pub(super) fn with_inline_mode(mut self, mode: InlineOverlayShortcutMode) -> Self {
        self.inline_mode = mode;
        self
    }
}

impl<Theme, Renderer> Widget<Message, Theme, Renderer>
    for GlobalShortcutLayer<'_, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if self.ctx.keymap_mode == KeymapMode::WordStar
            && let Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) = event
        {
            shell.publish(Message::WordStarCtrlChanged(mods.control()));
        }
        match map_global_shortcut(event, self.ctx) {
            ShortcutDispatch::Intercept(msg) => {
                shell.publish(msg);
                shell.capture_event();
                return;
            }
            ShortcutDispatch::Suppress => {
                shell.capture_event();
                return;
            }
            ShortcutDispatch::Observe(msg) => {
                shell.publish(msg);
            }
            ShortcutDispatch::PassThrough => {}
        }
        if intercept_inline_overlay_key(self.inline_mode, event, shell) {
            return;
        }
        self.content.as_widget_mut().update(
            tree, event, layout, cursor, renderer, clipboard, shell, viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_widget()
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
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
        self.content
            .as_widget()
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(tree, layout, renderer, viewport, translation)
            .map(|content| {
                overlay::Element::new(Box::new(GlobalShortcutOverlay {
                    ctx: self.ctx,
                    inline_mode: self.inline_mode,
                    content,
                }))
            })
    }
}

impl<'a, Theme, Renderer> From<GlobalShortcutLayer<'a, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Theme: 'a,
    Renderer: iced::advanced::Renderer + 'a,
{
    fn from(layer: GlobalShortcutLayer<'a, Theme, Renderer>) -> Self {
        Self::new(layer)
    }
}

struct GlobalShortcutOverlay<'a, Theme, Renderer> {
    ctx: ShortcutContext,
    inline_mode: InlineOverlayShortcutMode,
    content: overlay::Element<'a, Message, Theme, Renderer>,
}

impl<Theme, Renderer> overlay::Overlay<Message, Theme, Renderer>
    for GlobalShortcutOverlay<'_, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        self.content.as_overlay_mut().layout(renderer, bounds)
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.content
            .as_overlay()
            .draw(renderer, theme, style, layout, cursor);
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        // Give an active widget overlay (such as PopoverDropdownOverlay) first crack at
        // unmodified overlay-local keys (Escape, arrows, Enter, Space, Tab, Backspace, Delete)
        // so navigation inside grouped BlockMenu/InsertPicker dropdowns never gets hijacked or
        // dismissed by palette/BlockMenu shortcuts, while modified global chords still preempt.
        if is_overlay_local_key(event) {
            self.content
                .as_overlay_mut()
                .update(event, layout, cursor, renderer, clipboard, shell);
            if shell.is_event_captured() {
                return;
            }
        }
        if self.ctx.keymap_mode == KeymapMode::WordStar
            && let Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) = event
        {
            shell.publish(Message::WordStarCtrlChanged(mods.control()));
        }
        match map_global_shortcut(event, self.ctx) {
            ShortcutDispatch::Intercept(msg) => {
                // Dismiss any open widget overlay before opening another global surface.
                let esc = synthetic_escape_event();
                let mut discarded = Vec::new();
                let mut scratch = Shell::new(&mut discarded);
                self.content.as_overlay_mut().update(
                    &esc,
                    layout,
                    mouse::Cursor::Unavailable,
                    renderer,
                    clipboard,
                    &mut scratch,
                );
                shell.publish(msg);
                shell.capture_event();
                return;
            }
            ShortcutDispatch::Suppress => {
                shell.capture_event();
                return;
            }
            // Let `Observe` fall through so `GlobalShortcutLayer::update` emits it once.
            ShortcutDispatch::Observe(_) | ShortcutDispatch::PassThrough => {}
        }
        if intercept_inline_overlay_key(self.inline_mode, event, shell) {
            return;
        }
        self.content
            .as_overlay_mut()
            .update(event, layout, cursor, renderer, clipboard, shell);
    }

    fn operate(
        &mut self,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_overlay_mut()
            .operate(layout, renderer, operation);
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content
            .as_overlay()
            .mouse_interaction(layout, cursor, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        layout: Layout<'b>,
        renderer: &Renderer,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content
            .as_overlay_mut()
            .overlay(layout, renderer)
            .map(|content| {
                overlay::Element::new(Box::new(GlobalShortcutOverlay {
                    ctx: self.ctx,
                    inline_mode: self.inline_mode,
                    content,
                }))
            })
    }
}

/// Pure global keyboard shortcut classifier executed synchronously by `GlobalShortcutLayer`
/// before any child widget or overlay processes `ev`.
pub fn map_global_shortcut(ev: &Event, ctx: ShortcutContext) -> ShortcutDispatch {
    match ev {
        Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
            ShortcutDispatch::Observe(Message::ShiftHeldChanged(mods.shift()))
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Shift),
            ..
        }) => ShortcutDispatch::Observe(Message::ShiftHeldChanged(true)),
        Event::Keyboard(keyboard::Event::KeyReleased {
            key: keyboard::Key::Named(keyboard::key::Named::Shift),
            ..
        }) => ShortcutDispatch::Observe(Message::ShiftHeldChanged(false)),
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Control),
            ..
        }) if ctx.keymap_mode == KeymapMode::WordStar => {
            ShortcutDispatch::Observe(Message::WordStarCtrlChanged(true))
        }
        Event::Keyboard(keyboard::Event::KeyReleased {
            key: keyboard::Key::Named(keyboard::key::Named::Control),
            ..
        }) if ctx.keymap_mode == KeymapMode::WordStar => {
            ShortcutDispatch::Observe(Message::WordStarCtrlChanged(false))
        }
        Event::Window(iced::window::Event::Unfocused)
            if ctx.keymap_mode == KeymapMode::WordStar =>
        {
            ShortcutDispatch::Observe(Message::WordStarCtrlChanged(false))
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            modifiers,
            text,
            repeat,
            ..
        }) => classify_key_press(
            &KeyPressView {
                key,
                modified_key,
                physical_key: *physical_key,
                modifiers: *modifiers,
                text: text.as_deref(),
                repeat: *repeat,
            },
            ctx,
        ),
        _ => ShortcutDispatch::PassThrough,
    }
}

struct KeyPressView<'a> {
    key: &'a keyboard::Key,
    modified_key: &'a keyboard::Key,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
    text: Option<&'a str>,
    repeat: bool,
}

fn classify_key_press(press: &KeyPressView<'_>, ctx: ShortcutContext) -> ShortcutDispatch {
    if is_escape_press(press) {
        return if ctx.has_dismissable_overlay() {
            ShortcutDispatch::Intercept(Message::DismissOverlay)
        } else {
            ShortcutDispatch::PassThrough
        };
    }
    if ctx.is_blocking_modal() {
        return ShortcutDispatch::PassThrough;
    }
    if let Some(dispatch) = map_global_palette_hotkey(press, ctx.keymap_mode) {
        return dispatch;
    }
    if matches!(ctx.overlay, ShortcutOverlayState::SettingsModal) {
        return ShortcutDispatch::PassThrough;
    }
    if matches!(ctx.overlay, ShortcutOverlayState::PaletteLike { .. })
        && let Some(msg) = map_palette_navigation_key(press)
    {
        return ShortcutDispatch::Intercept(msg);
    }
    if matches!(
        ctx.overlay,
        ShortcutOverlayState::PaletteLike {
            empty_block_menu: true
        }
    ) && matches!(
        press.key,
        keyboard::Key::Named(keyboard::key::Named::Backspace | keyboard::key::Named::Delete)
    ) {
        return ShortcutDispatch::Intercept(Message::DeleteSelectedBlocks);
    }
    if let Some(msg) = map_global_function_key(press) {
        return ShortcutDispatch::Intercept(msg);
    }
    if let Some(dispatch) = map_global_save_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_quit_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_unicode_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_workbench_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_convert_picker_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    if let Some(dispatch) = map_global_search_shortcut(press, ctx.keymap_mode) {
        return dispatch;
    }
    map_global_wordstar_chord(press, ctx).unwrap_or(ShortcutDispatch::PassThrough)
}

fn intercept_inline_overlay_key(
    mode: InlineOverlayShortcutMode,
    event: &Event,
    shell: &mut Shell<'_, Message>,
) -> bool {
    let msg = match mode {
        InlineOverlayShortcutMode::None => None,
        InlineOverlayShortcutMode::ConfirmConvertMetadata => {
            map_confirm_convert_metadata_key(event)
        }
        InlineOverlayShortcutMode::SelectionLink => is_plain_enter_event(event)
            .then_some(Message::SelectionFormat(SelectionFormatAction::ApplyLink)),
        InlineOverlayShortcutMode::BlockPickerGrid => map_block_picker_grid_inline_key(event),
        InlineOverlayShortcutMode::UnicodePicker { query_empty } => {
            map_unicode_picker_inline_key(query_empty, event)
        }
    };
    if let Some(msg) = msg {
        shell.publish(msg);
        shell.capture_event();
        return true;
    }
    false
}

fn map_block_picker_grid_inline_key(ev: &Event) -> Option<Message> {
    if is_plain_enter_event(ev) {
        return Some(Message::BlockPickerSubmit);
    }
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key, modifiers, ..
    }) = ev
    else {
        return None;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() || modifiers.shift() {
        return None;
    }
    match key {
        keyboard::Key::Named(keyboard::key::Named::ArrowLeft) => {
            Some(Message::BlockPickerGridStep(-1))
        }
        keyboard::Key::Named(keyboard::key::Named::ArrowRight) => {
            Some(Message::BlockPickerGridStep(1))
        }
        keyboard::Key::Named(keyboard::key::Named::Space) => Some(Message::BlockPickerSubmit),
        _ => None,
    }
}

fn map_unicode_picker_inline_key(query_empty: bool, ev: &Event) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        modifiers,
        text,
        ..
    }) = ev
    else {
        return None;
    };
    let press = KeyPressView {
        key,
        modified_key,
        physical_key: *physical_key,
        modifiers: *modifiers,
        text: text.as_deref(),
        repeat: false,
    };
    // Tab / Shift+Tab cycles category filters cleanly without leaving the search box.
    if !modifiers.control()
        && !modifiers.alt()
        && !modifiers.logo()
        && matches!(key, keyboard::Key::Named(keyboard::key::Named::Tab))
    {
        let delta = if modifiers.shift() { -1 } else { 1 };
        return Some(Message::UnicodePicker(
            crate::unicode_picker::UnicodePickerAction::CycleCategory(delta),
        ));
    }
    // Horizontal grid stepping: plain Left/Right when search query is empty, or Alt+Left/Right
    // / Ctrl+B/Ctrl+F at any time so all 8 grid columns are reachable by keyboard.
    let plain_nav = query_empty
        && !modifiers.control()
        && !modifiers.alt()
        && !modifiers.logo()
        && !modifiers.shift();
    let alt_nav = modifiers.alt()
        && !modifiers.control()
        && !modifiers.logo()
        && !modifiers.shift();
    if plain_nav || alt_nav {
        match key {
            keyboard::Key::Named(keyboard::key::Named::ArrowLeft) => {
                return Some(Message::UnicodePicker(
                    crate::unicode_picker::UnicodePickerAction::Step { dx: -1, dy: 0 },
                ));
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowRight) => {
                return Some(Message::UnicodePicker(
                    crate::unicode_picker::UnicodePickerAction::Step { dx: 1, dy: 0 },
                ));
            }
            _ => {}
        }
    }
    if modifiers.control() && !modifiers.alt() && !modifiers.logo() && !modifiers.shift() {
        if matches_ascii_letter(&press, 'b', keyboard::key::Code::KeyB) {
            return Some(Message::UnicodePicker(
                crate::unicode_picker::UnicodePickerAction::Step { dx: -1, dy: 0 },
            ));
        }
        if matches_ascii_letter(&press, 'f', keyboard::key::Code::KeyF) {
            return Some(Message::UnicodePicker(
                crate::unicode_picker::UnicodePickerAction::Step { dx: 1, dy: 0 },
            ));
        }
    }
    None
}

fn is_overlay_local_key(ev: &Event) -> bool {
    if is_escape_event(ev) {
        return true;
    }
    let Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = ev else {
        return false;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return false;
    }
    matches!(
        key,
        keyboard::Key::Named(
            keyboard::key::Named::ArrowUp
                | keyboard::key::Named::ArrowDown
                | keyboard::key::Named::ArrowLeft
                | keyboard::key::Named::ArrowRight
                | keyboard::key::Named::Home
                | keyboard::key::Named::End
                | keyboard::key::Named::Enter
                | keyboard::key::Named::Space
                | keyboard::key::Named::Tab
                | keyboard::key::Named::Backspace
                | keyboard::key::Named::Delete
        )
    )
}

fn map_confirm_convert_metadata_key(ev: &Event) -> Option<Message> {
    if is_plain_enter_event(ev) {
        return Some(Message::SubmitConvertToMetadataChoice);
    }
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key, modifiers, ..
    }) = ev
    else {
        return None;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    matches!(
        key,
        keyboard::Key::Named(
            keyboard::key::Named::ArrowLeft
                | keyboard::key::Named::ArrowRight
                | keyboard::key::Named::Tab
        )
    )
    .then_some(Message::ToggleConvertToMetadataChoice)
}

fn is_plain_enter_event(ev: &Event) -> bool {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        modifiers,
        text,
        ..
    }) = ev
    else {
        return false;
    };
    if modifiers.control() || modifiers.alt() || modifiers.logo() || modifiers.shift() {
        return false;
    }
    let unidentified_key = matches!(key, keyboard::Key::Unidentified)
        && matches!(modified_key, keyboard::Key::Unidentified);
    matches!(key, keyboard::Key::Named(keyboard::key::Named::Enter))
        || matches!(
            modified_key,
            keyboard::Key::Named(keyboard::key::Named::Enter)
        )
        || (unidentified_key
            && matches!(
                physical_key,
                keyboard::key::Physical::Code(
                    keyboard::key::Code::Enter | keyboard::key::Code::NumpadEnter
                )
            ))
        || matches!(text.as_deref(), Some("\r" | "\n"))
}

fn is_escape_event(ev: &Event) -> bool {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modified_key,
        physical_key,
        modifiers,
        text,
        repeat,
        ..
    }) = ev
    else {
        return false;
    };
    is_escape_press(&KeyPressView {
        key,
        modified_key,
        physical_key: *physical_key,
        modifiers: *modifiers,
        text: text.as_deref(),
        repeat: *repeat,
    })
}

fn synthetic_escape_event() -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: keyboard::Key::Named(keyboard::key::Named::Escape),
        modified_key: keyboard::Key::Named(keyboard::key::Named::Escape),
        physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Escape),
        location: keyboard::Location::Standard,
        modifiers: keyboard::Modifiers::empty(),
        text: None,
        repeat: false,
    })
}

fn is_escape_press(press: &KeyPressView<'_>) -> bool {
    let unidentified_key = matches!(press.key, keyboard::Key::Unidentified)
        && matches!(press.modified_key, keyboard::Key::Unidentified);
    matches!(
        press.key,
        keyboard::Key::Named(keyboard::key::Named::Escape)
    ) || matches!(
        press.modified_key,
        keyboard::Key::Named(keyboard::key::Named::Escape)
    ) || (unidentified_key
        && matches!(
            press.physical_key,
            keyboard::key::Physical::Code(keyboard::key::Code::Escape)
        ))
        || matches!(press.key, keyboard::Key::Character(c) if c.as_str() == "\u{1b}")
        || press.text == Some("\u{1b}")
}

fn matches_ascii_letter(press: &KeyPressView<'_>, target: char, code: keyboard::key::Code) -> bool {
    let byte = target as u8;
    if let keyboard::Key::Character(c) = press.key
        && c.len() == 1
        && c.as_bytes()[0].eq_ignore_ascii_case(&byte)
    {
        return true;
    }
    if let keyboard::Key::Character(c) = press.modified_key
        && c.len() == 1
        && c.as_bytes()[0].eq_ignore_ascii_case(&byte)
    {
        return true;
    }
    if press
        .key
        .to_latin(press.physical_key)
        .is_some_and(|ch| ch.eq_ignore_ascii_case(&target))
    {
        return true;
    }
    matches!(press.key, keyboard::Key::Unidentified)
        && matches!(press.modified_key, keyboard::Key::Unidentified)
        && matches!(press.physical_key, keyboard::key::Physical::Code(c) if c == code)
}

/// Toggles the workbench sidebar: `Ctrl+Shift+B` (or `Cmd+Shift+B`) in CUA, `Super+Shift+B`
/// in Emacs, and `Alt+Shift+B` in WordStar (never claiming `Super` or `Ctrl`).
fn map_global_workbench_shortcut(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    let mods_match = match keymap_mode {
        KeymapMode::Cua => {
            (press.modifiers.control() || press.modifiers.logo())
                && press.modifiers.shift()
                && !press.modifiers.alt()
        }
        KeymapMode::Emacs => {
            press.modifiers.logo() && press.modifiers.shift() && !press.modifiers.alt()
        }
        KeymapMode::WordStar => {
            press.modifiers.alt()
                && press.modifiers.shift()
                && !press.modifiers.control()
                && !press.modifiers.logo()
        }
    };
    if mods_match && matches_ascii_letter(press, 'b', keyboard::key::Code::KeyB) {
        if press.repeat {
            return Some(ShortcutDispatch::Suppress);
        }
        return Some(ShortcutDispatch::Intercept(Message::ToggleWorkbench));
    }
    None
}

/// `Ctrl+/` in CUA mode opens the unified non-fullscreen Turn-into block picker.
/// Emacs mode keeps `C-/` for Undo.
fn map_global_convert_picker_shortcut(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    if keymap_mode != KeymapMode::Cua {
        return None;
    }
    if !(press.modifiers.control() || press.modifiers.logo())
        || press.modifiers.alt()
        || press.modifiers.shift()
    {
        return None;
    }
    let is_slash = matches!(press.key, keyboard::Key::Character(c) if c.as_str() == "/")
        || matches!(press.modified_key, keyboard::Key::Character(c) if c.as_str() == "/")
        || matches!(
            press.physical_key,
            keyboard::key::Physical::Code(keyboard::key::Code::Slash)
        );
    if !is_slash {
        return None;
    }
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(
        Message::OpenConvertPickerFocused,
    ))
}

fn map_global_function_key(press: &KeyPressView<'_>) -> Option<Message> {
    if press.modifiers.control() || press.modifiers.alt() || press.modifiers.logo() {
        return None;
    }
    let unidentified_key = matches!(press.key, keyboard::Key::Unidentified)
        && matches!(press.modified_key, keyboard::Key::Unidentified);
    let is_f3 = matches!(press.key, keyboard::Key::Named(keyboard::key::Named::F3))
        || matches!(
            press.modified_key,
            keyboard::Key::Named(keyboard::key::Named::F3)
        )
        || (unidentified_key
            && matches!(
                press.physical_key,
                keyboard::key::Physical::Code(keyboard::key::Code::F3)
            ));
    if is_f3 {
        return Some(Message::StepSearchMatch {
            forward: !press.modifiers.shift(),
        });
    }
    let is_f7 = matches!(press.key, keyboard::Key::Named(keyboard::key::Named::F7))
        || matches!(
            press.modified_key,
            keyboard::Key::Named(keyboard::key::Named::F7)
        )
        || (unidentified_key
            && matches!(
                press.physical_key,
                keyboard::key::Physical::Code(keyboard::key::Code::F7)
            ));
    if is_f7 {
        return Some(Message::StepSpellingIssue {
            forward: !press.modifiers.shift(),
        });
    }
    None
}

fn map_global_palette_hotkey(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    let hotkey = match keymap_mode {
        KeymapMode::Cua
            if (press.modifiers.control() || press.modifiers.logo())
                && press.modifiers.shift()
                && !press.modifiers.alt()
                && matches_ascii_letter(press, 'p', keyboard::key::Code::KeyP) =>
        {
            PaletteHotkey::CtrlShiftP
        }
        KeymapMode::Emacs
            if press.modifiers.alt()
                && !press.modifiers.control()
                && !press.modifiers.logo()
                && !press.modifiers.shift()
                && matches_ascii_letter(press, 'x', keyboard::key::Code::KeyX) =>
        {
            PaletteHotkey::AltX
        }
        KeymapMode::WordStar
            if press.modifiers.alt()
                && !press.modifiers.control()
                && !press.modifiers.logo()
                && ((press.modifiers.shift()
                    && matches_ascii_letter(press, 'p', keyboard::key::Code::KeyP))
                    || (!press.modifiers.shift()
                        && matches_ascii_letter(press, 'x', keyboard::key::Code::KeyX))) =>
        {
            PaletteHotkey::AltX
        }
        _ => return None,
    };
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(Message::Palette(
        PaletteMessage::Hotkey(hotkey),
    )))
}

fn map_palette_navigation_key(press: &KeyPressView<'_>) -> Option<Message> {
    if !press.modifiers.control() && !press.modifiers.alt() && !press.modifiers.logo() {
        return match press.key {
            keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)))
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)))
            }
            _ => None,
        };
    }
    if press.modifiers.control()
        && !press.modifiers.alt()
        && !press.modifiers.logo()
        && !press.modifiers.shift()
    {
        if matches_ascii_letter(press, 'p', keyboard::key::Code::KeyP) {
            return Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)));
        }
        if matches_ascii_letter(press, 'n', keyboard::key::Code::KeyN) {
            return Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
        }
        if matches_ascii_letter(press, 'g', keyboard::key::Code::KeyG) {
            return Some(Message::Palette(PaletteMessage::Nav(
                PaletteNavKey::Cancel,
            )));
        }
    }
    None
}

fn map_global_save_shortcut(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    if !matches_ascii_letter(press, 's', keyboard::key::Code::KeyS) {
        return None;
    }
    let msg = match keymap_mode {
        KeymapMode::WordStar => {
            if !press.modifiers.alt() || press.modifiers.control() || press.modifiers.logo() {
                return None;
            }
            if press.modifiers.shift() {
                Message::SaveAsActiveDocument
            } else {
                Message::SaveActiveDocument
            }
        }
        KeymapMode::Cua => {
            if !(press.modifiers.control() || press.modifiers.logo()) || press.modifiers.alt() {
                return None;
            }
            if press.modifiers.shift() {
                Message::SaveAsActiveDocument
            } else {
                Message::SaveActiveDocument
            }
        }
        KeymapMode::Emacs => {
            if !(press.modifiers.control() || press.modifiers.logo())
                || press.modifiers.alt()
                || !press.modifiers.shift()
            {
                return None;
            }
            Message::SaveAsActiveDocument
        }
    };
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(msg))
}

fn is_app_primary_unshifted(mods: keyboard::Modifiers, keymap_mode: KeymapMode) -> bool {
    match keymap_mode {
        KeymapMode::WordStar => mods.alt() && !mods.control() && !mods.logo() && !mods.shift(),
        KeymapMode::Cua | KeymapMode::Emacs => {
            (mods.control() || mods.logo()) && !mods.alt() && !mods.shift()
        }
    }
}

fn map_global_quit_shortcut(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    if !is_app_primary_unshifted(press.modifiers, keymap_mode)
        || !matches_ascii_letter(press, 'q', keyboard::key::Code::KeyQ)
    {
        return None;
    }
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(Message::RequestQuit))
}

fn map_global_unicode_shortcut(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    if !is_app_primary_unshifted(press.modifiers, keymap_mode) {
        return None;
    }
    let is_period = matches!(press.key, keyboard::Key::Character(c) if c.as_str() == ".")
        || matches!(press.modified_key, keyboard::Key::Character(c) if c.as_str() == ".")
        || matches!(
            press.physical_key,
            keyboard::key::Physical::Code(keyboard::key::Code::Period)
        );
    if !is_period {
        return None;
    }
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(Message::UnicodePicker(
        crate::unicode_picker::UnicodePickerAction::Toggle,
    )))
}

fn map_global_search_shortcut(
    press: &KeyPressView<'_>,
    keymap_mode: KeymapMode,
) -> Option<ShortcutDispatch> {
    let is_f = matches_ascii_letter(press, 'f', keyboard::key::Code::KeyF);
    let is_h = matches_ascii_letter(press, 'h', keyboard::key::Code::KeyH);
    let replace = match keymap_mode {
        KeymapMode::WordStar => {
            if !press.modifiers.alt() || press.modifiers.control() || press.modifiers.logo() {
                return None;
            }
            if is_f {
                false
            } else if is_h {
                true
            } else {
                return None;
            }
        }
        KeymapMode::Cua | KeymapMode::Emacs => {
            if !(press.modifiers.control() || press.modifiers.logo()) || press.modifiers.alt() {
                return None;
            }
            if is_f
                && (keymap_mode == KeymapMode::Cua
                    || (press.modifiers.logo() && press.modifiers.shift()))
            {
                false
            } else if is_h && (keymap_mode == KeymapMode::Cua || press.modifiers.logo()) {
                true
            } else {
                return None;
            }
        }
    };
    if press.repeat {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(Message::OpenSearchPanel {
        replace,
    }))
}

fn extract_wordstar_core_key(press: &KeyPressView<'_>) -> Option<folio_core::Key> {
    if matches!(
        press.key,
        keyboard::Key::Named(keyboard::key::Named::Backspace)
    ) || matches!(
        press.modified_key,
        keyboard::Key::Named(keyboard::key::Named::Backspace)
    ) {
        return Some(folio_core::Key::Backspace);
    }
    if let keyboard::Key::Character(c) = press.key
        && c.len() == 1
    {
        return c.chars().next().map(folio_core::Key::Char);
    }
    if let keyboard::Key::Character(c) = press.modified_key
        && c.len() == 1
    {
        return c.chars().next().map(folio_core::Key::Char);
    }
    if let Some(ch) = press.key.to_latin(press.physical_key) {
        return Some(folio_core::Key::Char(ch));
    }
    match press.physical_key {
        keyboard::key::Physical::Code(keyboard::key::Code::Comma) => Some(folio_core::Key::Char(',')),
        keyboard::key::Physical::Code(keyboard::key::Code::Period) => Some(folio_core::Key::Char('.')),
        keyboard::key::Physical::Code(keyboard::key::Code::Slash) => Some(folio_core::Key::Char('/')),
        _ => None,
    }
}

fn map_global_wordstar_chord(
    press: &KeyPressView<'_>,
    ctx: ShortcutContext,
) -> Option<ShortcutDispatch> {
    if ctx.keymap_mode != KeymapMode::WordStar || ctx.overlay != ShortcutOverlayState::None {
        return None;
    }
    if !press.modifiers.control() || press.modifiers.alt() || press.modifiers.logo() {
        return None;
    }
    let core_key = extract_wordstar_core_key(press)?;
    let slot = crate::wordstar_grammar::map_wordstar_chord(
        crate::wordstar_grammar::WordStarRingMode::Extended,
        true,
        &core_key,
    )?;
    if !slot.is_motion() && press.modifiers.shift() {
        return None;
    }
    if press.repeat
        && matches!(
            slot,
            crate::wordstar_grammar::WordStarSlot::SelLink
                | crate::wordstar_grammar::WordStarSlot::BlockTurnInto
                | crate::wordstar_grammar::WordStarSlot::BlockInsertBelow
        )
    {
        return Some(ShortcutDispatch::Suppress);
    }
    Some(ShortcutDispatch::Intercept(Message::WordStarSlot {
        slot,
        select: press.modifiers.shift(),
        from_mouse: false,
    }))
}

pub(super) fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

pub(super) fn open_path_in_file_manager(path: &Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

pub(super) fn is_imported_screenplay_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("fountain")
                || ext.eq_ignore_ascii_case("fadein")
                || ext.eq_ignore_ascii_case("osf")
                || ext.eq_ignore_ascii_case("fdx")
        })
}

pub(super) fn imported_screenplay_title(path: &Path, buf: &DocumentBuffer) -> String {
    let meta_title = buf.document_metadata().and_then(|m| {
        let first_line = m
            .title
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())?;
        let cleaned: String = first_line
            .chars()
            .map(|ch| {
                if ch == '/' || ch == '\\' || ch.is_control() {
                    ' '
                } else {
                    ch
                }
            })
            .collect();
        let trimmed = cleaned.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    });
    let base = meta_title
        .or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| "Untitled".to_owned());
    if base.len() > 3 && base[base.len() - 3..].eq_ignore_ascii_case(".md") {
        base
    } else {
        format!("{base}.md")
    }
}

pub(super) fn load_document_from_bytes_checked(
    path: Option<&Path>,
    bytes: &[u8],
) -> Result<DocumentBuffer, String> {
    let ext = path
        .and_then(Path::extension)
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    if matches!(ext.as_deref(), Some("fadein")) {
        return folio_core::import_fadein(bytes);
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "File is not valid UTF-8 text".to_owned())?;
    load_document_from_text_checked(path, text)
}

pub(super) fn load_document_from_text_checked(
    path: Option<&Path>,
    contents: &str,
) -> Result<DocumentBuffer, String> {
    let ext = path
        .and_then(Path::extension)
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("fountain") => return Ok(folio_core::import_fountain(contents)),
        Some("fdx") => return folio_core::import_fdx(contents),
        Some("osf") => return folio_core::import_osf_xml(contents),
        _ => {}
    }
    Ok(DocumentBuffer::from_markdown(contents))
}

pub(super) fn truncate(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push('…');
    }
    out
}

pub(super) fn default_welcome_markdown() -> String {
    String::from(
        "# Welcome to Folio\n\n\
         Folio is a native block-based Markdown writer for long-form essays and academic manuscripts. \
         Place the cursor inside any **bold**, *italic*, or `code` span to edit its raw Markdown \
         in place, and move outside to read clean typeset prose.\n\n\
         ## Print Typography and Mathematics\n\n\
         Every paragraph uses OpenType ligatures, Liang dictionary hyphenation, optical hanging \
         punctuation, and Knuth-Plass line breaking in **iA Writer Quattro**, **iA Writer Duospace**, \
         **iA Writer Mono**, or **STIX Two Text**.\n\n\
         Inline math such as $E = mc^2$ renders through the GPU glyph atlas using STIX Two Math, \
         and display equations sit centered on the page:\n\n\
         $$\\int_0^\\infty e^{-x^2}\\,dx = \\frac{\\sqrt{\\pi}}{2}$$\n\n\
         > Good typography makes structure visible before a reader notices the formatting.\n\n\
         ## Blocks, Emacs Editing, and Citations\n\n\
         - Hover over any block to reorder it with the left drag gripper, click the gripper to turn it into another block type, or click the `+` bar below it to insert a new block.\n\n\
         - Type Markdown shortcuts like `# `, `- `, `1. `, `> `, `---`, `$$`, or triple backticks at the start of a text block.\n\n\
         - Move with `C-f`, `C-b`, `C-n`, `C-p`, `C-a`, `C-e`, `M-f`, and `M-b`, or select across blocks with `Shift+Arrow` and click-drag.\n\n\
         - Kill and yank with `C-k`, `C-w`, `M-w`, `C-y`, `M-y`, search the kill ring with `C-c y`, and undo losslessly with `C-/`.\n\n\
         1. Press `Enter` at the end of a block to create the next block automatically.\n\n\
         2. Press `Enter` at the start of a block to insert a blank block above it.\n\n\
         3. Type `[@` anywhere to search synced browser bookmarks and press `Tab` to insert an MLA or Chicago citation.\n\n\
         ```rust\n\
         fn hello_folio(blocks: usize) {\n\
             println!(\"Ready with {blocks} typed blocks.\");\n\
         }\n\
         ```\n\n\
         | Shortcut | Action |\n\
         | --- | --- |\n\
         | `C-c c` | Toggle Document Citations drawer |\n\
         | `C-c b` | Toggle Library drawer |\n\
         | `C-c o` | Toggle Heading Outline drawer |\n\
         | `C-c y` | Open Fuzzy Kill Ring picker |\n",
    )
}

#[cfg(test)]
mod tests {
    use super::{imported_screenplay_title, load_document_from_text_checked};
    use folio_core::{BlockData, DocumentBuffer, DocumentMetadata, ScriptElementKind};
    use std::path::Path;

    #[test]
    fn imported_screenplay_title_uses_md_extension_without_doubling() {
        let with_md_meta = DocumentBuffer::from_blocks(vec![BlockData::document_metadata(
            DocumentMetadata {
                title: "draft.md".into(),
                ..DocumentMetadata::default()
            },
        )]);
        assert_eq!(
            imported_screenplay_title(Path::new("ignored.fountain"), &with_md_meta),
            "draft.md"
        );

        let dot_md_meta = DocumentBuffer::from_blocks(vec![BlockData::document_metadata(
            DocumentMetadata {
                title: ".md".into(),
                ..DocumentMetadata::default()
            },
        )]);
        assert_eq!(
            imported_screenplay_title(Path::new("ignored.fountain"), &dot_md_meta),
            ".md.md"
        );

        let plain = DocumentBuffer::from_blocks(vec![BlockData::text("body")]);
        assert_eq!(
            imported_screenplay_title(Path::new("harbor.fadein"), &plain),
            "harbor.md"
        );
    }

    #[test]
    fn load_document_from_text_checked_dispatches_osf_and_treats_json_as_markdown() {
        let osf = r#"<document><paragraphs>
          <para><style basestylename="Scene Heading"/><text>INT. PIER - DAWN</text></para>
        </paragraphs></document>"#;
        let doc = load_document_from_text_checked(Some(Path::new("scene.osf")), osf)
            .expect("import osf");
        assert_eq!(
            doc.block(0).data,
            BlockData::script(ScriptElementKind::SceneHeading, "INT. PIER - DAWN")
        );

        // Former `.folio` JSON payloads are no longer special-cased; Markdown loads plain text.
        let json_like = r#"{"format":"folio","version":1,"blocks":[]}"#;
        let md_doc = load_document_from_text_checked(Some(Path::new("legacy.md")), json_like)
            .expect("load markdown");
        assert_eq!(md_doc.block(0).data, BlockData::text(json_like));
    }
}
