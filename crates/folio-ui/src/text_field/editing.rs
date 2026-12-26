//! Pure single-line text editing model, cursor/selection arithmetic, word boundaries,
//! horizontal scroll keeping, teardrop handle drag resolution, and floating clipboard pill layout.

use crate::doc_widget::SelectionHandleKind;
use iced::{Point, Rectangle, Size};

/// Height of the floating clipboard action pill in logical pixels.
pub const PILL_HEIGHT_PX: f32 = 30.0;
/// Gap between the floating clipboard pill and the top of the text field in logical pixels.
pub const PILL_GAP_ABOVE_PX: f32 = 10.0;
/// Extra vertical clearance below the text field when teardrop selection handles are visible.
pub const PILL_HANDLE_CLEARANCE_BELOW_PX: f32 = 28.0;
/// Minimum margin between the floating clipboard pill and any viewport edge in logical pixels.
pub const PILL_VIEWPORT_MARGIN_PX: f32 = 8.0;

/// Stable semantic widget ID for the floating clipboard pill container.
pub const TEXT_FIELD_PILL_ID: &str = "text-field-clipboard-pill";
/// Stable semantic widget ID for the Cut action button in the floating clipboard pill.
pub const TEXT_FIELD_ACTION_CUT_ID: &str = "text-field-action-cut";
/// Stable semantic widget ID for the Copy action button in the floating clipboard pill.
pub const TEXT_FIELD_ACTION_COPY_ID: &str = "text-field-action-copy";
/// Stable semantic widget ID for the Paste action button in the floating clipboard pill.
pub const TEXT_FIELD_ACTION_PASTE_ID: &str = "text-field-action-paste";
/// Stable semantic widget ID for the Select All action button in the floating clipboard pill.
pub const TEXT_FIELD_ACTION_SELECT_ALL_ID: &str = "text-field-action-select-all";
/// Stable semantic widget ID for the Start teardrop handle hit area.
pub const TEXT_FIELD_HANDLE_START_ID: &str = "text-field-handle-start";
/// Stable semantic widget ID for the End teardrop handle hit area.
pub const TEXT_FIELD_HANDLE_END_ID: &str = "text-field-handle-end";

const CARET_RIGHT_BREATHING_PX: f32 = 4.0;
const EDGE_AUTOSCROLL_ZONE_PX: f32 = 28.0;
const EDGE_AUTOSCROLL_MAX_SPEED_PX_PER_SEC: f32 = 340.0;
const PILL_DIVIDER_PX: f32 = 1.0;

/// Explicit outcome of a buffer-mutating editing command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditOutcome {
    Changed,
    Unchanged,
}

/// Granularity of a cursor navigation step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveScope {
    Char,
    Word,
    LineEdge,
}

/// Whether cursor movement collapses or extends the active selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionExtend {
    Collapse,
    Extend,
}

/// Combined navigation motion parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MoveMode {
    pub scope: MoveScope,
    pub extend: SelectionExtend,
}

/// Granularity of a backward or forward deletion when no selection is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteScope {
    Char,
    Word,
    ToEdge,
}

/// Whether a text field accepts edits or is read-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldEditability {
    Editable,
    ReadOnly,
}

/// Whether a text field masks characters and suppresses copy/cut actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldSecurity {
    Plain,
    Secure,
}

/// Classification of the field's content and selection state for clipboard action filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldSelectionKind {
    EmptyField,
    CollapsedNonEmpty,
    PartialSelection,
    FullSelection,
}

/// One action segment inside the floating clipboard pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipboardAction {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl ClipboardAction {
    /// Human-readable label shown on the pill segment.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cut => "Cut",
            Self::Copy => "Copy",
            Self::Paste => "Paste",
            Self::SelectAll => "Select All",
        }
    }

    /// Stable semantic ID exposed to `iced_test::Simulator` and accessibility inspection.
    #[must_use]
    pub const fn semantic_id(self) -> &'static str {
        match self {
            Self::Cut => TEXT_FIELD_ACTION_CUT_ID,
            Self::Copy => TEXT_FIELD_ACTION_COPY_ID,
            Self::Paste => TEXT_FIELD_ACTION_PASTE_ID,
            Self::SelectAll => TEXT_FIELD_ACTION_SELECT_ALL_ID,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Word,
    Whitespace,
    Punct,
}

fn char_class(ch: char) -> CharClass {
    if ch.is_alphanumeric() || ch == '_' {
        CharClass::Word
    } else if ch.is_whitespace() {
        CharClass::Whitespace
    } else {
        CharClass::Punct
    }
}

/// Char-indexed UTF-8-safe single-line text buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldBuffer {
    chars: Vec<char>,
}

impl FieldBuffer {
    /// Builds a buffer from `text` without altering existing content.
    #[must_use]
    pub fn new(text: &str) -> Self {
        Self {
            chars: text.chars().collect(),
        }
    }

    /// Number of Unicode scalar values (`char`s) in the buffer.
    #[must_use]
    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// Returns `true` when the buffer holds zero characters.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Returns the characters slice.
    #[must_use]
    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Collects the full buffer into an owned `String`.
    #[must_use]
    pub fn as_string(&self) -> String {
        self.chars.iter().collect()
    }

    /// Returns a masked bullet string (`•`) with the exact same character count.
    #[must_use]
    pub fn secure_display(&self) -> String {
        std::iter::repeat_n('•', self.chars.len()).collect()
    }

    /// Extracts the clamped char range `start..end` as an owned `String`.
    #[must_use]
    pub fn slice(&self, start: usize, end: usize) -> String {
        let lo = start.min(self.chars.len());
        let hi = end.min(self.chars.len());
        if lo >= hi {
            return String::new();
        }
        self.chars[lo..hi].iter().collect()
    }

    /// Converts a UTF-8 byte offset (such as from `Paragraph::hit_test`) into a safe char index.
    #[must_use]
    pub fn byte_offset_to_char_index(&self, byte_offset: usize) -> usize {
        let mut bytes = 0usize;
        for (idx, ch) in self.chars.iter().enumerate() {
            if bytes >= byte_offset {
                return idx;
            }
            bytes += ch.len_utf8();
        }
        self.chars.len()
    }

    /// Builds a display string with an active IME preedit spliced at `caret_idx` (replacing
    /// `selection` if present) and returns `(display, preedit_start_char, preedit_end_char)`.
    #[must_use]
    pub(crate) fn display_with_preedit(
        &self,
        cursor: FieldCursor,
        preedit: &str,
    ) -> (String, usize, usize) {
        let len = self.chars.len();
        let (lo, hi) = cursor
            .selection(len)
            .unwrap_or_else(|| {
                let f = cursor.focus_index(len);
                (f, f)
            });
        let preedit_len = preedit.chars().count();
        let mut out = String::with_capacity(self.chars.len() + preedit.len());
        out.extend(&self.chars[..lo]);
        out.push_str(preedit);
        out.extend(&self.chars[hi..]);
        (out, lo, lo + preedit_len)
    }

    fn replace_range(&mut self, start: usize, end: usize, insert: &str) {
        let lo = start.min(self.chars.len());
        let hi = end.min(self.chars.len()).max(lo);
        self.chars.splice(lo..hi, insert.chars());
    }
}

/// Anchor-and-focus cursor model in character indices.
///
/// Indices may transiently exceed the buffer length (for example `usize::MAX` after
/// `move_cursor_to_end`); all queries clamp against `len`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FieldCursor {
    pub anchor: usize,
    pub focus: usize,
}

impl FieldCursor {
    /// Creates a collapsed caret at `pos`.
    #[must_use]
    pub const fn collapsed(pos: usize) -> Self {
        Self {
            anchor: pos,
            focus: pos,
        }
    }

    /// Creates a selection from `anchor` to `focus`.
    #[must_use]
    pub const fn range(anchor: usize, focus: usize) -> Self {
        Self { anchor, focus }
    }

    /// Clamps `(anchor, focus)` to `0..=len`.
    #[must_use]
    pub fn clamped(self, len: usize) -> (usize, usize) {
        (self.anchor.min(len), self.focus.min(len))
    }

    /// Clamped active caret (`focus`) index in `0..=len`.
    #[must_use]
    pub fn focus_index(self, len: usize) -> usize {
        self.focus.min(len)
    }

    /// Returns `Some((lo, hi))` with `lo < hi <= len` when a non-empty selection is active.
    #[must_use]
    pub fn selection(self, len: usize) -> Option<(usize, usize)> {
        let (a, f) = self.clamped(len);
        (a != f).then(|| (a.min(f), a.max(f)))
    }

    /// Classifies the cursor against `len` for floating clipboard pill action filtering.
    #[must_use]
    pub fn selection_kind(self, len: usize) -> FieldSelectionKind {
        if len == 0 {
            return FieldSelectionKind::EmptyField;
        }
        match self.selection(len) {
            Some((0, hi)) if hi == len => FieldSelectionKind::FullSelection,
            Some(_) => FieldSelectionKind::PartialSelection,
            None => FieldSelectionKind::CollapsedNonEmpty,
        }
    }

    /// Collapses both anchor and focus to `pos`.
    pub fn move_to(&mut self, pos: usize) {
        self.anchor = pos;
        self.focus = pos;
    }

    /// Sets `anchor` and `focus` directly.
    pub fn select_range(&mut self, anchor: usize, focus: usize) {
        self.anchor = anchor;
        self.focus = focus;
    }

    /// Selects the entire buffer (`0..usize::MAX`, clamped on query).
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.focus = usize::MAX;
    }
}

/// Result of dragging one teardrop selection handle across a single-line buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandleDragResult {
    pub anchor: usize,
    pub focus: usize,
    pub active_handle: SelectionHandleKind,
}

/// Positioned action segment inside a computed floating clipboard pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillSegmentRect {
    pub action: ClipboardAction,
    pub rect: Rectangle,
}

/// Full geometry of the floating clipboard pill clamped within window bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardPillLayout {
    pub bounds: Rectangle,
    pub segments: Vec<PillSegmentRect>,
}

/// Strips ASCII and Unicode control characters (including `\r`, `\n`, `\t`) for single-line input.
#[must_use]
pub fn sanitize_single_line(input: &str) -> String {
    input.chars().filter(|c| !c.is_control()).collect()
}

/// Returns the `(lo, hi)` char range of the word or token run around `pos`.
#[must_use]
pub fn select_word_at(buf: &FieldBuffer, pos: usize) -> (usize, usize) {
    let chars = buf.chars();
    let len = chars.len();
    if len == 0 {
        return (0, 0);
    }
    let idx = pos.min(len);
    let seed = if idx < len && char_class(chars[idx]) == CharClass::Word {
        idx
    } else if idx > 0 && char_class(chars[idx - 1]) == CharClass::Word {
        idx - 1
    } else {
        idx.min(len - 1)
    };
    let cls = char_class(chars[seed]);
    let mut lo = seed;
    while lo > 0 && char_class(chars[lo - 1]) == cls {
        lo -= 1;
    }
    let mut hi = seed + 1;
    while hi < len && char_class(chars[hi]) == cls {
        hi += 1;
    }
    (lo, hi)
}

/// Returns the start index of the word or token run immediately preceding `pos`.
#[must_use]
pub fn prev_word_boundary(buf: &FieldBuffer, pos: usize) -> usize {
    let chars = buf.chars();
    let mut i = pos.min(chars.len());
    while i > 0 && char_class(chars[i - 1]) == CharClass::Whitespace {
        i -= 1;
    }
    if i == 0 {
        return 0;
    }
    let cls = char_class(chars[i - 1]);
    while i > 0 && char_class(chars[i - 1]) == cls {
        i -= 1;
    }
    i
}

/// Returns the end index of the word or token run starting at or after `pos`.
#[must_use]
pub fn next_word_boundary(buf: &FieldBuffer, pos: usize) -> usize {
    let chars = buf.chars();
    let len = chars.len();
    let mut i = pos.min(len);
    while i < len && char_class(chars[i]) == CharClass::Whitespace {
        i += 1;
    }
    if i >= len {
        return len;
    }
    let cls = char_class(chars[i]);
    while i < len && char_class(chars[i]) == cls {
        i += 1;
    }
    i
}

/// Moves the cursor left according to `mode`.
pub fn move_left(buf: &FieldBuffer, cursor: &mut FieldCursor, mode: MoveMode) {
    let len = buf.len();
    let (anchor, focus) = cursor.clamped(len);
    match mode.extend {
        SelectionExtend::Collapse => {
            let target = match mode.scope {
                MoveScope::Char => match cursor.selection(len) {
                    Some((lo, _)) => lo,
                    None => focus.saturating_sub(1),
                },
                MoveScope::Word => {
                    let base = cursor.selection(len).map_or(focus, |(lo, _)| lo);
                    prev_word_boundary(buf, base)
                }
                MoveScope::LineEdge => 0,
            };
            cursor.move_to(target);
        }
        SelectionExtend::Extend => {
            let next_focus = match mode.scope {
                MoveScope::Char => focus.saturating_sub(1),
                MoveScope::Word => prev_word_boundary(buf, focus),
                MoveScope::LineEdge => 0,
            };
            cursor.select_range(anchor, next_focus);
        }
    }
}

/// Moves the cursor right according to `mode`.
pub fn move_right(buf: &FieldBuffer, cursor: &mut FieldCursor, mode: MoveMode) {
    let len = buf.len();
    let (anchor, focus) = cursor.clamped(len);
    match mode.extend {
        SelectionExtend::Collapse => {
            let target = match mode.scope {
                MoveScope::Char => match cursor.selection(len) {
                    Some((_, hi)) => hi,
                    None => (focus + 1).min(len),
                },
                MoveScope::Word => {
                    let base = cursor.selection(len).map_or(focus, |(_, hi)| hi);
                    next_word_boundary(buf, base)
                }
                MoveScope::LineEdge => len,
            };
            cursor.move_to(target);
        }
        SelectionExtend::Extend => {
            let next_focus = match mode.scope {
                MoveScope::Char => (focus + 1).min(len),
                MoveScope::Word => next_word_boundary(buf, focus),
                MoveScope::LineEdge => len,
            };
            cursor.select_range(anchor, next_focus);
        }
    }
}

/// Inserts sanitized single-line `text` at the cursor (replacing any active selection).
pub fn insert_str(buf: &mut FieldBuffer, cursor: &mut FieldCursor, text: &str) -> EditOutcome {
    let clean = sanitize_single_line(text);
    if clean.is_empty() {
        return EditOutcome::Unchanged;
    }
    let len = buf.len();
    let (lo, hi) = cursor.selection(len).unwrap_or_else(|| {
        let f = cursor.focus_index(len);
        (f, f)
    });
    let inserted = clean.chars().count();
    buf.replace_range(lo, hi, &clean);
    cursor.move_to(lo + inserted);
    EditOutcome::Changed
}

/// Sanitizes pasted clipboard text (stripping newlines and control characters) and inserts it.
pub fn paste_sanitized(buf: &mut FieldBuffer, cursor: &mut FieldCursor, raw: &str) -> EditOutcome {
    insert_str(buf, cursor, raw)
}

fn delete_active_selection(buf: &mut FieldBuffer, cursor: &mut FieldCursor) -> bool {
    let Some((lo, hi)) = cursor.selection(buf.len()) else {
        return false;
    };
    buf.replace_range(lo, hi, "");
    cursor.move_to(lo);
    true
}

/// Deletes the active selection or deletes backward by `scope`.
pub fn delete_backward(
    buf: &mut FieldBuffer,
    cursor: &mut FieldCursor,
    scope: DeleteScope,
) -> EditOutcome {
    if delete_active_selection(buf, cursor) {
        return EditOutcome::Changed;
    }
    let focus = cursor.focus_index(buf.len());
    if focus == 0 {
        cursor.move_to(0);
        return EditOutcome::Unchanged;
    }
    let start = match scope {
        DeleteScope::Char => focus - 1,
        DeleteScope::Word => prev_word_boundary(buf, focus),
        DeleteScope::ToEdge => 0,
    };
    buf.replace_range(start, focus, "");
    cursor.move_to(start);
    EditOutcome::Changed
}

/// Deletes the active selection or deletes forward by `scope`.
pub fn delete_forward(
    buf: &mut FieldBuffer,
    cursor: &mut FieldCursor,
    scope: DeleteScope,
) -> EditOutcome {
    if delete_active_selection(buf, cursor) {
        return EditOutcome::Changed;
    }
    let len = buf.len();
    let focus = cursor.focus_index(len);
    if focus >= len {
        cursor.move_to(len);
        return EditOutcome::Unchanged;
    }
    let end = match scope {
        DeleteScope::Char => focus + 1,
        DeleteScope::Word => next_word_boundary(buf, focus),
        DeleteScope::ToEdge => len,
    };
    buf.replace_range(focus, end, "");
    cursor.move_to(focus);
    EditOutcome::Changed
}

/// Copies the currently selected substring without modifying the buffer.
#[must_use]
pub fn copy_selection(buf: &FieldBuffer, cursor: FieldCursor) -> Option<String> {
    cursor
        .selection(buf.len())
        .map(|(lo, hi)| buf.slice(lo, hi))
}

/// Cuts the currently selected substring, deleting it and collapsing the cursor.
pub fn cut_selection(buf: &mut FieldBuffer, cursor: &mut FieldCursor) -> Option<String> {
    let (lo, hi) = cursor.selection(buf.len())?;
    let cut = buf.slice(lo, hi);
    buf.replace_range(lo, hi, "");
    cursor.move_to(lo);
    Some(cut)
}

/// Computes the next horizontal scroll offset so `caret_x` stays within the visible text viewport.
#[must_use]
pub fn horizontal_scroll_offset(
    current_scroll: f32,
    caret_x: f32,
    content_width: f32,
    viewport_width: f32,
) -> f32 {
    if !viewport_width.is_finite() || viewport_width <= 0.0 {
        return 0.0;
    }
    let content = content_width.max(0.0);
    let max_scroll = (content + CARET_RIGHT_BREATHING_PX - viewport_width).max(0.0);
    if max_scroll <= 0.0 {
        return 0.0;
    }
    let mut scroll = if current_scroll.is_finite() {
        current_scroll.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let caret = caret_x.clamp(0.0, content);
    if caret < scroll {
        scroll = caret;
    } else if caret + CARET_RIGHT_BREATHING_PX > scroll + viewport_width {
        scroll = (caret + CARET_RIGHT_BREATHING_PX - viewport_width).min(max_scroll);
    }
    scroll.clamp(0.0, max_scroll)
}

/// Computes gentle horizontal edge auto-scroll displacement (px) during selection-handle drags.
#[must_use]
pub fn edge_autoscroll_delta(pointer_local_x: f32, viewport_width: f32, dt_secs: f32) -> f32 {
    if viewport_width <= 0.0 || dt_secs <= 0.0 || !pointer_local_x.is_finite() {
        return 0.0;
    }
    let zone = EDGE_AUTOSCROLL_ZONE_PX.min(viewport_width * 0.35);
    if pointer_local_x < zone {
        let factor = ((zone - pointer_local_x) / zone).clamp(0.0, 2.0);
        -EDGE_AUTOSCROLL_MAX_SPEED_PX_PER_SEC * factor * dt_secs
    } else if pointer_local_x > viewport_width - zone {
        let factor = ((pointer_local_x - (viewport_width - zone)) / zone).clamp(0.0, 2.0);
        EDGE_AUTOSCROLL_MAX_SPEED_PX_PER_SEC * factor * dt_secs
    } else {
        0.0
    }
}

/// Resolves selection endpoints and active handle polarity while dragging a teardrop handle,
/// supporting smooth crossover past the opposite endpoint while keeping a non-empty selection.
#[must_use]
pub fn resolve_handle_drag(
    fixed_endpoint: usize,
    dragged_pos: usize,
    previous_handle: SelectionHandleKind,
    len: usize,
) -> HandleDragResult {
    if len == 0 {
        return HandleDragResult {
            anchor: 0,
            focus: 0,
            active_handle: previous_handle,
        };
    }
    let fixed = fixed_endpoint.min(len);
    let pos = dragged_pos.min(len);
    if pos < fixed {
        HandleDragResult {
            anchor: fixed,
            focus: pos,
            active_handle: SelectionHandleKind::Start,
        }
    } else if pos > fixed {
        HandleDragResult {
            anchor: fixed,
            focus: pos,
            active_handle: SelectionHandleKind::End,
        }
    } else if previous_handle == SelectionHandleKind::Start && fixed > 0 {
        HandleDragResult {
            anchor: fixed,
            focus: fixed - 1,
            active_handle: SelectionHandleKind::Start,
        }
    } else if fixed < len {
        HandleDragResult {
            anchor: fixed,
            focus: fixed + 1,
            active_handle: SelectionHandleKind::End,
        }
    } else {
        HandleDragResult {
            anchor: fixed,
            focus: fixed - 1,
            active_handle: SelectionHandleKind::Start,
        }
    }
}

/// Returns the ordered clipboard actions valid for the field's editability, security, and selection.
#[must_use]
pub fn clipboard_pill_actions(
    editability: FieldEditability,
    security: FieldSecurity,
    selection: FieldSelectionKind,
) -> Vec<ClipboardAction> {
    let editable = editability == FieldEditability::Editable;
    let plain = security == FieldSecurity::Plain;
    let has_selection = matches!(
        selection,
        FieldSelectionKind::PartialSelection | FieldSelectionKind::FullSelection
    );
    let can_select_all = matches!(
        selection,
        FieldSelectionKind::CollapsedNonEmpty | FieldSelectionKind::PartialSelection
    );

    let mut actions = Vec::with_capacity(4);
    if editable && plain && has_selection {
        actions.push(ClipboardAction::Cut);
    }
    if plain && has_selection {
        actions.push(ClipboardAction::Copy);
    }
    if editable {
        actions.push(ClipboardAction::Paste);
    }
    if can_select_all {
        actions.push(ClipboardAction::SelectAll);
    }
    actions
}

/// Positions the floating clipboard pill above the field (or below when near the top of
/// `safe_viewport`, clearing any visible teardrop handles) and clamps it strictly inside
/// `safe_viewport` so system bars, display cutouts, and soft keyboards never obscure it.
#[must_use]
pub fn compute_clipboard_pill_layout(
    anchor_x: f32,
    field_bounds: Rectangle,
    safe_viewport: Rectangle,
    has_handles: bool,
    segment_widths: &[(ClipboardAction, f32)],
) -> Option<ClipboardPillLayout> {
    compute_clipboard_pill_layout_with_height(
        anchor_x,
        field_bounds,
        safe_viewport,
        (has_handles, PILL_HEIGHT_PX),
        segment_widths,
    )
}

/// Variant of [`compute_clipboard_pill_layout`] accepting an explicit touch-scaled pill height.
#[must_use]
pub(crate) fn compute_clipboard_pill_layout_with_height(
    anchor_x: f32,
    field_bounds: Rectangle,
    safe_viewport: Rectangle,
    pill_opts: (bool, f32),
    segment_widths: &[(ClipboardAction, f32)],
) -> Option<ClipboardPillLayout> {
    if segment_widths.is_empty() {
        return None;
    }
    let (has_handles, raw_pill_h) = pill_opts;
    let pill_h = raw_pill_h.max(PILL_HEIGHT_PX);
    let dividers_w = segment_widths.len().saturating_sub(1) as f32 * PILL_DIVIDER_PX;
    let total_w: f32 = segment_widths
        .iter()
        .map(|(_, w)| w.max(1.0))
        .sum::<f32>()
        + dividers_w;

    let margin = PILL_VIEWPORT_MARGIN_PX;
    let min_x = safe_viewport.x + margin;
    let max_x = (safe_viewport.x + safe_viewport.width - total_w - margin).max(min_x);
    let pill_x = (anchor_x - total_w * 0.5).clamp(min_x, max_x);

    let min_y = safe_viewport.y + margin;
    let max_y = (safe_viewport.y + safe_viewport.height - pill_h - margin).max(min_y);
    let above_y = field_bounds.y - PILL_GAP_ABOVE_PX - pill_h;
    let pill_y = if above_y >= min_y {
        above_y.clamp(min_y, max_y)
    } else {
        let clearance = if has_handles {
            PILL_HANDLE_CLEARANCE_BELOW_PX
        } else {
            PILL_GAP_ABOVE_PX
        };
        (field_bounds.y + field_bounds.height + clearance).clamp(min_y, max_y)
    };

    let mut segments = Vec::with_capacity(segment_widths.len());
    let mut cursor_x = pill_x;
    for &(action, width) in segment_widths {
        let seg_w = width.max(1.0);
        segments.push(PillSegmentRect {
            action,
            rect: Rectangle::new(Point::new(cursor_x, pill_y), Size::new(seg_w, pill_h)),
        });
        cursor_x += seg_w + PILL_DIVIDER_PX;
    }

    Some(ClipboardPillLayout {
        bounds: Rectangle::new(Point::new(pill_x, pill_y), Size::new(total_w, pill_h)),
        segments,
    })
}
