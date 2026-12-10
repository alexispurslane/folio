//! Pure keyboard event mapping, document/browser utilities, and default draft copy.

use super::Message;
use crate::command_palette::{PaletteHotkey, PaletteMessage, PaletteNavKey};
use folio_core::DocumentBuffer;
use iced::{Event, event, keyboard, window};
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
            let unidentified_key = matches!(key, keyboard::Key::Unidentified)
                && matches!(modified_key, keyboard::Key::Unidentified);
            let is_escape = matches!(key, keyboard::Key::Named(keyboard::key::Named::Escape))
                || matches!(
                    modified_key,
                    keyboard::Key::Named(keyboard::key::Named::Escape)
                )
                || (unidentified_key
                    && matches!(
                        physical_key,
                        keyboard::key::Physical::Code(keyboard::key::Code::Escape)
                    ))
                || matches!(key, keyboard::Key::Character(ref c) if c.as_str() == "\u{1b}")
                || text.as_deref() == Some("\u{1b}");
            if is_escape {
                return Some(Message::DismissOverlay);
            }
            if let Some(msg) = map_global_palette_hotkey(&key, modifiers) {
                return Some(msg);
            }
            if let Some(msg) = map_palette_navigation_key(&key, modifiers) {
                return Some(msg);
            }
            if let Some(msg) = map_global_function_key(&key, &modified_key, physical_key, modifiers)
            {
                return Some(msg);
            }
            if status == event::Status::Captured {
                return None;
            }
            map_unhandled_global_shortcut(&key, modifiers)
        }
        _ => None,
    }
}

fn map_global_function_key(
    key: &keyboard::Key,
    modified_key: &keyboard::Key,
    physical_key: keyboard::key::Physical,
    modifiers: keyboard::Modifiers,
) -> Option<Message> {
    if modifiers.control() || modifiers.alt() || modifiers.logo() {
        return None;
    }
    let unidentified_key = matches!(key, keyboard::Key::Unidentified)
        && matches!(modified_key, keyboard::Key::Unidentified);
    let is_f3 = matches!(key, keyboard::Key::Named(keyboard::key::Named::F3))
        || matches!(modified_key, keyboard::Key::Named(keyboard::key::Named::F3))
        || (unidentified_key
            && matches!(
                physical_key,
                keyboard::key::Physical::Code(keyboard::key::Code::F3)
            ));
    if is_f3 {
        return Some(Message::StepSearchMatch {
            forward: !modifiers.shift(),
        });
    }
    let is_f7 = matches!(key, keyboard::Key::Named(keyboard::key::Named::F7))
        || matches!(modified_key, keyboard::Key::Named(keyboard::key::Named::F7))
        || (unidentified_key
            && matches!(
                physical_key,
                keyboard::key::Physical::Code(keyboard::key::Code::F7)
            ));
    if is_f7 {
        return Some(Message::StepSpellingIssue {
            forward: !modifiers.shift(),
        });
    }
    None
}

fn map_global_palette_hotkey(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
) -> Option<Message> {
    let keyboard::Key::Character(c) = key else {
        return None;
    };
    if (modifiers.control() || modifiers.logo())
        && modifiers.shift()
        && !modifiers.alt()
        && c.eq_ignore_ascii_case("p")
    {
        return Some(Message::Palette(PaletteMessage::Hotkey(
            PaletteHotkey::CtrlShiftP,
        )));
    }
    if modifiers.alt()
        && !modifiers.control()
        && !modifiers.logo()
        && !modifiers.shift()
        && c.eq_ignore_ascii_case("x")
    {
        return Some(Message::Palette(PaletteMessage::Hotkey(
            PaletteHotkey::AltX,
        )));
    }
    None
}

fn map_palette_navigation_key(
    key: &keyboard::Key,
    modifiers: keyboard::Modifiers,
) -> Option<Message> {
    if !modifiers.control() && !modifiers.alt() && !modifiers.logo() {
        return match key {
            keyboard::Key::Named(keyboard::key::Named::ArrowUp) => {
                Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)))
            }
            keyboard::Key::Named(keyboard::key::Named::ArrowDown) => {
                Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)))
            }
            _ => None,
        };
    }
    if modifiers.control()
        && !modifiers.alt()
        && !modifiers.logo()
        && !modifiers.shift()
        && let keyboard::Key::Character(c) = key
    {
        if c.eq_ignore_ascii_case("p") {
            return Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Up)));
        }
        if c.eq_ignore_ascii_case("n") {
            return Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Down)));
        }
        if c.eq_ignore_ascii_case("g") {
            return Some(Message::Palette(PaletteMessage::Nav(PaletteNavKey::Cancel)));
        }
    }
    None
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
