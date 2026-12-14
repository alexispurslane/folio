//! UI widget IDs and Iced sub-messages for the cursor-anchored Unicode and Emoji picker.
//!
//! Pure catalog, fuzzy ranking, hex parsing, and grid navigation live in `folio_core::unicode_picker`.

pub use folio_core::{
    UNICODE_PICKER_GRID_COLS, UNICODE_PICKER_MAX_RESULTS, UnicodeCategory, UnicodeEntry,
    UnicodeMatch, format_codepoint_label, parse_hex_codepoint, rank_unicode_entries,
    step_unicode_grid,
};

/// Stable semantic widget ID for the floating caret-anchored Unicode and Emoji picker popup.
pub const UNICODE_PICKER_POPUP_ID: &str = "unicode-picker-popup";
/// Stable semantic widget ID for the auto-focused fuzzy search input inside the Unicode picker.
pub const UNICODE_PICKER_SEARCH_ID: &str = "unicode-picker-search";

/// Iced sub-messages handled by the cursor-anchored Unicode and Emoji picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnicodePickerAction {
    Toggle,
    Open,
    Close,
    QueryChanged(String),
    SelectCategory(Option<UnicodeCategory>),
    CycleCategory(isize),
    Step { dx: isize, dy: isize },
    ScrollY(u32),
    Submit,
    Pick(String),
}
