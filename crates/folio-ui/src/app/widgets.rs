//! Shared chrome styling helpers, pure keyboard mapping, and small utility functions.

use super::Message;
use crate::icons;
use folio_core::{CitationOccurrence, DocumentBuffer};
use iced::widget::{button, checkbox, container, pick_list, radio, space, text, text_input};
use iced::{
    Background, Border, Color, Element, Event, Length, Shadow, Vector, event, keyboard, window,
};
use std::path::PathBuf;

/// Pure keyboard event mapper shared by `FolioApp::subscription()` and headless UI simulators.
pub fn map_global_keyboard_event(
    ev: Event,
    status: event::Status,
    _id: window::Id,
) -> Option<Message> {
    match ev {
        Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
            Some(Message::ShiftHeldChanged(mods.shift()))
        }
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(keyboard::key::Named::Shift),
            ..
        }) => Some(Message::ShiftHeldChanged(true)),
        Event::Keyboard(keyboard::Event::KeyReleased {
            key: keyboard::Key::Named(keyboard::key::Named::Shift),
            ..
        }) => Some(Message::ShiftHeldChanged(false)),
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modified_key,
            physical_key,
            modifiers,
            text,
            ..
        }) => {
            let is_escape = matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
                || matches!(
                    modified_key,
                    keyboard::Key::Named(keyboard::key::Named::Escape)
                )
                || matches!(
                    physical_key,
                    keyboard::key::Physical::Code(keyboard::key::Code::Escape)
                )
                || matches!(key, keyboard::Key::Character(ref c) if c.as_str() == "\u{1b}")
                || text.as_deref() == Some("\u{1b}");
            if is_escape {
                return Some(Message::DismissOverlay);
            }
            if matches!(key, keyboard::Key::Named(keyboard::key::Named::F3))
                && !modifiers.control()
                && !modifiers.alt()
                && !modifiers.logo()
            {
                return Some(Message::StepSearchMatch {
                    forward: !modifiers.shift(),
                });
            }
            if status == event::Status::Captured {
                return None;
            }
            map_unhandled_global_shortcut(&key, modifiers)
        }
        _ => None,
    }
}

fn map_unhandled_global_shortcut(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
) -> Option<Message> {
    if (modifiers.control() || modifiers.logo())
        && !modifiers.alt()
        && let keyboard::Key::Character(c) = key
    {
        if c.eq_ignore_ascii_case("f") && modifiers.shift() {
            return Some(Message::OpenSearchPanel { replace: false });
        }
        if c.eq_ignore_ascii_case("h") {
            return Some(Message::OpenSearchPanel { replace: true });
        }
    }
    None
}

pub(super) fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

pub(super) fn load_document_from_text(path: Option<&PathBuf>, contents: &str) -> DocumentBuffer {
    let is_folio = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("folio"));
    if is_folio && let Ok(doc) = DocumentBuffer::from_folio_json(contents) {
        return doc;
    }
    if contents.trim_start().starts_with('{')
        && let Ok(doc) = DocumentBuffer::from_folio_json(contents)
    {
        return doc;
    }
    DocumentBuffer::from_markdown(contents)
}

pub(super) fn rgba(c: [f32; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3])
}

pub(super) fn flat_surface(bg: [f32; 4]) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(bg))),
        ..container::Style::default()
    }
}

pub(super) fn rounded_surface(bg: [f32; 4], radius: iced::border::Radius) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(bg))),
        border: Border {
            radius,
            ..Border::default()
        },
        ..container::Style::default()
    }
}

pub(super) fn bordered_card_surface(p: crate::theme::ThemePalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..container::Style::default()
    }
}

pub(super) fn modal_scrim_style(alpha: f32, outer_radius: f32) -> container::Style {
    container::Style {
        background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, alpha))),
        border: Border {
            radius: outer_radius.into(),
            ..Border::default()
        },
        ..container::Style::default()
    }
}

pub(super) fn hairline_h<'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::horizontal())
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(move |_| flat_surface(border_col))
        .into()
}

pub(super) fn subtle_v_sep<'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fixed(16.0))
        .style(move |_| flat_surface(border_col))
        .into()
}

fn button_style_for_status(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
    inactive_text: [f32; 4],
    border: Border,
) -> button::Style {
    let bg = if active {
        Some(Background::Color(rgba(p.selection)))
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        Some(Background::Color(rgba(p.code_bg)))
    } else {
        None
    };
    button::Style {
        background: bg,
        text_color: rgba(if active { p.accent } else { inactive_text }),
        border,
        ..button::Style::default()
    }
}

pub(super) fn chrome_toggle_style(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    button_style_for_status(
        active,
        status,
        p,
        p.muted_ink,
        Border {
            color: if active {
                rgba(p.accent)
            } else {
                Color::TRANSPARENT
            },
            width: if active { 1.0 } else { 0.0 },
            radius: 6.0.into(),
        },
    )
}

pub(super) fn icon_chrome_btn<'a>(
    svg_bytes: &'static [u8],
    size: f32,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    let icon_col = rgba(if active { p.accent } else { p.muted_ink });
    button(icons::icon_svg(svg_bytes, size, icon_col))
        .padding([6, 7])
        .style(move |_, status| chrome_toggle_style(active, status, p))
        .on_press(msg)
        .into()
}

pub(super) fn hairline_v<'a>(border_col: [f32; 4]) -> Element<'a, Message> {
    container(space::vertical())
        .width(Length::Fixed(1.0))
        .height(Length::Fill)
        .style(move |_| flat_surface(border_col))
        .into()
}

pub(super) fn elevated_popover_style(p: crate::theme::ThemePalette) -> container::Style {
    container::Style {
        background: Some(Background::Color(rgba(p.paper))),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 10.0.into(),
        },
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
            offset: Vector::new(0.0, 8.0),
            blur_radius: 24.0,
        },
        ..container::Style::default()
    }
}

pub(super) fn ghost_button_style(text_col: [f32; 4]) -> button::Style {
    button::Style {
        background: None,
        text_color: rgba(text_col),
        border: Border::default(),
        ..button::Style::default()
    }
}

pub(super) fn menu_row_style(
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    let bg = match status {
        button::Status::Hovered | button::Status::Pressed => {
            Some(Background::Color(rgba(p.code_bg)))
        }
        _ => None,
    };
    button::Style {
        background: bg,
        text_color: rgba(p.ink),
        border: Border {
            radius: 6.0.into(),
            ..Border::default()
        },
        ..button::Style::default()
    }
}

pub(super) fn settings_nav_style(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    button_style_for_status(
        active,
        status,
        p,
        p.ink,
        Border {
            radius: 7.0.into(),
            ..Border::default()
        },
    )
}

pub(super) fn checkbox_style(
    status: checkbox::Status,
    p: crate::theme::ThemePalette,
) -> checkbox::Style {
    let (is_checked, hovered) = match status {
        checkbox::Status::Active { is_checked } => (is_checked, false),
        checkbox::Status::Hovered { is_checked } => (is_checked, true),
        checkbox::Status::Disabled { is_checked } => (is_checked, false),
    };
    checkbox::Style {
        background: Background::Color(if is_checked {
            rgba(p.accent)
        } else if hovered {
            rgba(p.chrome_bg)
        } else {
            rgba(p.paper)
        }),
        icon_color: Color::WHITE,
        border: Border {
            color: if is_checked || hovered {
                rgba(p.accent)
            } else {
                rgba(p.border)
            },
            width: 1.25,
            radius: 4.0.into(),
        },
        text_color: Some(rgba(p.ink)),
    }
}

pub(super) fn radio_style(status: radio::Status, p: crate::theme::ThemePalette) -> radio::Style {
    let (is_selected, hovered) = match status {
        radio::Status::Active { is_selected } => (is_selected, false),
        radio::Status::Hovered { is_selected } => (is_selected, true),
    };
    radio::Style {
        background: Background::Color(if hovered {
            rgba(if is_selected {
                p.selection
            } else {
                p.chrome_bg
            })
        } else {
            rgba(p.paper)
        }),
        dot_color: rgba(p.accent),
        border_width: if is_selected { 1.5 } else { 1.25 },
        border_color: if is_selected || hovered {
            rgba(p.accent)
        } else {
            rgba(p.muted_ink)
        },
        text_color: Some(rgba(p.ink)),
    }
}

pub(super) fn pill_toggle_style(
    active: bool,
    status: button::Status,
    p: crate::theme::ThemePalette,
) -> button::Style {
    let bg = if active {
        rgba(p.selection)
    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
        rgba(p.code_bg)
    } else {
        rgba(p.chrome_bg)
    };
    button::Style {
        background: Some(Background::Color(bg)),
        text_color: rgba(if active { p.accent } else { p.ink }),
        border: Border {
            color: if active {
                rgba(p.accent)
            } else {
                Color::TRANSPARENT
            },
            width: if active { 1.0 } else { 0.0 },
            radius: 6.0.into(),
        },
        ..button::Style::default()
    }
}

pub(super) fn segment_btn<'a>(
    label: &'a str,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label)
            .size(11.5)
            .color(rgba(if active { p.accent } else { p.ink })),
    )
    .width(Length::Fill)
    .padding([6, 10])
    .style(move |_, status| pill_toggle_style(active, status, p))
    .on_press(msg)
    .into()
}

pub(super) fn action_btn<'a>(
    label: &'a str,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(text(label).size(11.5).color(rgba(p.ink)))
        .padding([5, 11])
        .style(move |_, status| pill_toggle_style(false, status, p))
        .on_press(msg)
        .into()
}

pub(super) fn pick_list_style(
    status: pick_list::Status,
    p: crate::theme::ThemePalette,
) -> pick_list::Style {
    let border_col = match status {
        pick_list::Status::Hovered | pick_list::Status::Opened { .. } => rgba(p.accent),
        _ => rgba(p.border),
    };
    pick_list::Style {
        text_color: rgba(p.ink),
        placeholder_color: rgba(p.muted_ink),
        handle_color: rgba(p.muted_ink),
        background: Background::Color(rgba(p.chrome_bg)),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
    }
}

pub(super) fn pick_list_menu_style(p: crate::theme::ThemePalette) -> iced::overlay::menu::Style {
    iced::overlay::menu::Style {
        background: Background::Color(rgba(p.paper)),
        border: Border {
            color: rgba(p.border),
            width: 1.0,
            radius: 6.0.into(),
        },
        text_color: rgba(p.ink),
        selected_text_color: rgba(p.accent),
        selected_background: Background::Color(rgba(p.selection)),
        shadow: Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.14),
            offset: Vector::new(0.0, 4.0),
            blur_radius: 14.0,
        },
    }
}

pub(super) fn text_input_style(
    status: text_input::Status,
    p: crate::theme::ThemePalette,
) -> text_input::Style {
    let border_col = match status {
        text_input::Status::Focused { .. } => rgba(p.accent),
        _ => rgba(p.border),
    };
    text_input::Style {
        background: Background::Color(rgba(p.paper)),
        border: Border {
            color: border_col,
            width: 1.0,
            radius: 6.0.into(),
        },
        icon: rgba(p.muted_ink),
        placeholder: rgba(p.muted_ink),
        value: rgba(p.ink),
        selection: rgba(p.selection),
    }
}

pub(super) fn quiet_btn<'a>(
    label: &'a str,
    active: bool,
    msg: Message,
    p: crate::theme::ThemePalette,
) -> Element<'a, Message> {
    button(
        text(label)
            .size(12.0)
            .color(rgba(if active { p.accent } else { p.muted_ink })),
    )
    .padding([4, 8])
    .style(move |_, status| {
        button_style_for_status(
            active,
            status,
            p,
            p.ink,
            Border {
                radius: 6.0.into(),
                ..Border::default()
            },
        )
    })
    .on_press(msg)
    .into()
}

pub(super) fn citation_items_equal(a: &[CitationOccurrence], b: &[CitationOccurrence]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.items == y.items)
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
