//! Detector for the `/query` slash-command block conversion trigger.

use std::ops::Range;

/// Longest query, in bytes, that a slash command accepts.
const MAX_SLASH_QUERY_BYTES: usize = 32;

/// Detects an active `/query` slash command at the start of a block.
///
/// The trigger exists when `block_text` starts with `/` at byte 0 and every byte between that
/// slash and the caret (`cursor_offset`, a byte offset) belongs to a valid query. A valid query
/// holds only ASCII letters, ASCII digits and single spaces. It never starts with a space, never
/// has two spaces in a row and is at most 32 bytes long. Text after the caret is ignored.
///
/// Returns the raw byte range `0..cursor_offset` of the `/query` text together with the query.
/// A caret at byte 0, inside a multi-byte character, or past the end of the text gives `None`.
pub fn detect_active_slash_trigger(
    block_text: &str,
    cursor_offset: usize,
) -> Option<(Range<usize>, &str)> {
    let before = block_text.get(..cursor_offset)?;
    let query = before.strip_prefix('/')?;
    let valid = query.len() <= MAX_SLASH_QUERY_BYTES
        && !query.starts_with(' ')
        && !query.contains("  ")
        && query
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b' ');
    valid.then_some((0..cursor_offset, query))
}
