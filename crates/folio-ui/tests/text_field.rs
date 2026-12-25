//! Level 2 stateless PBTs and Level 1 BDD + headless Iced widget tests for `FolioTextInput`.

use folio_ui::doc_widget::SelectionHandleKind;
use folio_ui::platform::{Duration, Instant, SafeInsets};
use folio_ui::text_field::{
    ClipboardAction, DeleteScope, EditOutcome, FieldBuffer, FieldCursor, FieldEditability,
    FieldSecurity, FieldSelectionKind, FolioTextInput, MoveMode, MoveScope, PILL_GAP_ABOVE_PX,
    PILL_HANDLE_CLEARANCE_BELOW_PX, PILL_HEIGHT_PX, PILL_VIEWPORT_MARGIN_PX, SelectionExtend,
    TEXT_FIELD_ACTION_COPY_ID, TEXT_FIELD_ACTION_CUT_ID, TEXT_FIELD_ACTION_PASTE_ID,
    TEXT_FIELD_ACTION_SELECT_ALL_ID, TEXT_FIELD_HANDLE_END_ID, TEXT_FIELD_HANDLE_START_ID,
    TEXT_FIELD_PILL_ID, clipboard_pill_actions, compute_clipboard_pill_layout, copy_selection,
    cut_selection, delete_backward, delete_forward, edge_autoscroll_delta,
    horizontal_scroll_offset, insert_str, move_left, move_right, next_word_boundary,
    paste_sanitized, prev_word_boundary, resolve_handle_drag, sanitize_single_line, select_word_at,
};
use folio_ui::PaperTheme;
use iced::advanced::clipboard::{self, Clipboard};
use iced::advanced::input_method;
use iced::advanced::renderer::Headless as _;
use iced::widget::{Id, column, container, space};
use iced::{
    Element, Event, Font, Length, Point, Rectangle, Size, keyboard, mouse, touch, window,
};
use iced_test::runtime::user_interface::{self, UserInterface};
use iced_test::{Selector, Simulator, selector};
use proptest::prelude::*;
use std::cell::Cell;
use std::rc::Rc;

// =========================================================================
// Headless harness with real in-memory Clipboard and deterministic clock
// =========================================================================

#[derive(Debug, Clone, PartialEq, Eq)]
enum FieldMsg {
    Changed(String),
    Pasted(String),
    Submitted,
}

#[derive(Default)]
struct MemoryClipboard {
    standard: Option<String>,
    primary: Option<String>,
}

impl MemoryClipboard {
    fn with_text(text: &str) -> Self {
        Self {
            standard: Some(text.to_owned()),
            primary: None,
        }
    }

    fn read_standard(&self) -> Option<&str> {
        self.standard.as_deref()
    }
}

impl Clipboard for MemoryClipboard {
    fn read(&self, kind: clipboard::Kind) -> Option<String> {
        match kind {
            clipboard::Kind::Standard => self.standard.clone(),
            clipboard::Kind::Primary => self.primary.clone(),
        }
    }

    fn write(&mut self, kind: clipboard::Kind, contents: String) {
        match kind {
            clipboard::Kind::Standard => self.standard = Some(contents),
            clipboard::Kind::Primary => self.primary = Some(contents),
        }
    }
}

struct FieldSpec {
    value: String,
    placeholder: String,
    secure: bool,
    borderless: bool,
    editable: bool,
    width: Length,
    top_spacer: f32,
    clock: Rc<Cell<Instant>>,
}

impl FieldSpec {
    fn build_element(&self) -> Element<'_, FieldMsg> {
        let p = PaperTheme::PaperLight.palette();
        let clock = Rc::clone(&self.clock);
        let mut field = FolioTextInput::new(&self.placeholder, &self.value, p)
            .id(Id::new("test-field"))
            .width(self.width)
            .secure(self.secure)
            .borderless(self.borderless)
            .with_clock(move || clock.get());
        if self.editable {
            field = field
                .on_input(FieldMsg::Changed)
                .on_paste(FieldMsg::Pasted)
                .on_submit(FieldMsg::Submitted);
        }
        container(
            column![
                space::vertical().height(Length::Fixed(self.top_spacer)),
                field,
            ]
            .width(Length::Fill),
        )
        .padding(20)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }
}

struct FieldHarness {
    spec: FieldSpec,
    size: Size,
    clipboard: MemoryClipboard,
    renderer: iced::Renderer,
    cache: Option<user_interface::Cache>,
    cursor: mouse::Cursor,
    messages: Vec<FieldMsg>,
}

impl FieldHarness {
    fn new(placeholder: &str, value: &str) -> Self {
        if std::env::var_os("ICED_TEST_BACKEND").is_none() {
            // SAFETY: test-local initialization before constructing headless Iced renderer.
            unsafe {
                std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
            }
        }
        let renderer = iced_test::futures::futures::executor::block_on(iced::Renderer::new(
            Font::with_name("Fira Sans"),
            iced::Pixels(14.0),
            Some("tiny-skia"),
        ))
        .expect("create headless renderer");
        Self {
            spec: FieldSpec {
                value: value.to_owned(),
                placeholder: placeholder.to_owned(),
                secure: false,
                borderless: false,
                editable: true,
                width: Length::Fixed(320.0),
                top_spacer: 80.0,
                clock: Rc::new(Cell::new(Instant::now())),
            },
            size: Size::new(640.0, 360.0),
            clipboard: MemoryClipboard::default(),
            renderer,
            cache: Some(user_interface::Cache::default()),
            cursor: mouse::Cursor::Unavailable,
            messages: Vec::new(),
        }
    }

    fn with_clipboard(mut self, text: &str) -> Self {
        self.clipboard = MemoryClipboard::with_text(text);
        self
    }

    fn secure(mut self, secure: bool) -> Self {
        self.spec.secure = secure;
        self
    }

    fn value(&self) -> &str {
        &self.spec.value
    }

    fn advance_ms(&self, ms: u64) {
        self.spec
            .clock
            .set(self.spec.clock.get() + Duration::from_millis(ms));
    }

    fn step(&mut self, events: &[Event]) -> Vec<FieldMsg> {
        let cache = self.cache.take().unwrap_or_default();
        let mut batch_msgs = Vec::new();
        let next_cache = {
            let elem = self.spec.build_element();
            let mut ui = UserInterface::build(elem, self.size, cache, &mut self.renderer);
            let _ = ui.update(
                events,
                self.cursor,
                &mut self.renderer,
                &mut self.clipboard,
                &mut batch_msgs,
            );
            ui.into_cache()
        };
        self.cache = Some(next_cache);
        for msg in &batch_msgs {
            match msg {
                FieldMsg::Changed(s) | FieldMsg::Pasted(s) => self.spec.value = s.clone(),
                FieldMsg::Submitted => {}
            }
        }
        self.messages.extend(batch_msgs.iter().cloned());
        batch_msgs
    }

    fn find<S>(&mut self, sel: S) -> Option<S::Output>
    where
        S: Selector + Send,
        S::Output: Clone + Send,
    {
        use iced::advanced::widget::Operation;
        let cache = self.cache.take().unwrap_or_default();
        let (found, next_cache) = {
            let elem = self.spec.build_element();
            let mut ui = UserInterface::build(elem, self.size, cache, &mut self.renderer);
            let mut op = sel.find();
            ui.operate(
                &self.renderer,
                &mut iced::advanced::widget::operation::black_box(&mut op),
            );
            let out = match op.finish() {
                iced::advanced::widget::operation::Outcome::Some(v) => v,
                _ => None,
            };
            (out, ui.into_cache())
        };
        self.cache = Some(next_cache);
        found
    }

    fn is_focused(&mut self) -> bool {
        self.find(selector::is_focused()).is_some()
    }

    fn touch_tap(&mut self, pos: Point, finger: u64) -> Vec<FieldMsg> {
        let id = touch::Finger(finger);
        self.cursor = mouse::Cursor::Available(pos);
        self.step(&[
            Event::Touch(touch::Event::FingerPressed { id, position: pos }),
            Event::Touch(touch::Event::FingerLifted { id, position: pos }),
        ])
    }

    fn touch_long_press(&mut self, pos: Point, finger: u64) -> Vec<FieldMsg> {
        let id = touch::Finger(finger);
        self.cursor = mouse::Cursor::Available(pos);
        let mut msgs = self.step(&[Event::Touch(touch::Event::FingerPressed {
            id,
            position: pos,
        })]);
        self.advance_ms(450);
        let now = self.spec.clock.get();
        msgs.extend(self.step(&[Event::Window(window::Event::RedrawRequested(now))]));
        msgs.extend(self.step(&[Event::Touch(touch::Event::FingerLifted {
            id,
            position: pos,
        })]));
        msgs
    }

    fn field_bounds(&mut self) -> Rectangle {
        self.find(selector::id("test-field"))
            .expect("find test-field")
            .bounds()
    }
}

fn key_pressed_with_text(
    key: keyboard::Key,
    mods: keyboard::Modifiers,
    text: Option<&str>,
) -> Event {
    Event::Keyboard(keyboard::Event::KeyPressed {
        key: key.clone(),
        modified_key: key,
        physical_key: keyboard::key::Physical::Unidentified(
            keyboard::key::NativeCode::Unidentified,
        ),
        location: keyboard::Location::Standard,
        modifiers: mods,
        text: text.map(Into::into),
        repeat: false,
    })
}

// =========================================================================
// Level 2: Stateless PBTs on text_field::editing
// =========================================================================

fn arb_line_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            prop::char::range('a', 'z'),
            prop::char::range('0', '9'),
            Just(' '),
            Just('/'),
            Just('.'),
            Just('-'),
            Just('_'),
            Just('é'),
            Just('—'),
            Just('λ'),
        ],
        0..40,
    )
    .prop_map(|cs| cs.into_iter().collect())
}

fn arb_raw_paste() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            prop::char::range('a', 'z'),
            Just(' '),
            Just('\n'),
            Just('\r'),
            Just('\t'),
            Just('\0'),
            Just('\u{1b}'),
            Just('é'),
            Just(':'),
            Just('/'),
        ],
        0..32,
    )
    .prop_map(|cs| cs.into_iter().collect())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn pbt_cursor_clamping_and_selection_invariants(
        text in arb_line_text(),
        anchor in 0usize..80,
        focus in 0usize..80,
    ) {
        let buf = FieldBuffer::new(&text);
        let char_len = text.chars().count();
        prop_assert_eq!(buf.len(), char_len);
        prop_assert_eq!(buf.as_string(), text);
        prop_assert_eq!(buf.secure_display().chars().count(), char_len);

        let cursor = FieldCursor::range(anchor, focus);
        let (ca, cf) = cursor.clamped(buf.len());
        prop_assert!(ca <= char_len);
        prop_assert!(cf <= char_len);
        prop_assert_eq!(cursor.focus_index(buf.len()), cf);

        match cursor.selection(buf.len()) {
            Some((lo, hi)) => {
                prop_assert!(lo < hi);
                prop_assert!(hi <= char_len);
                prop_assert_eq!(lo, ca.min(cf));
                prop_assert_eq!(hi, ca.max(cf));
            }
            None => prop_assert_eq!(ca, cf),
        }
    }

    #[test]
    fn pbt_word_selection_and_word_boundaries_stay_in_bounds(
        text in arb_line_text(),
        pos in 0usize..60,
    ) {
        let buf = FieldBuffer::new(&text);
        let len = buf.len();
        let clamped = pos.min(len);
        let (lo, hi) = select_word_at(&buf, pos);
        if len == 0 {
            prop_assert_eq!((lo, hi), (0, 0));
        } else {
            prop_assert!(lo < hi);
            prop_assert!(hi <= len);
            prop_assert!(lo <= clamped && clamped <= hi);
        }

        let prev = prev_word_boundary(&buf, pos);
        prop_assert!(prev <= clamped);
        if clamped > 0 {
            prop_assert!(prev < clamped);
        }

        let next = next_word_boundary(&buf, pos);
        prop_assert!(next >= clamped && next <= len);
        if clamped < len {
            prop_assert!(next > clamped);
        }
    }

    #[test]
    fn pbt_insert_and_paste_sanitized_strip_controls_and_match_naive_string(
        initial in arb_line_text(),
        raw in arb_raw_paste(),
        anchor in 0usize..60,
        focus in 0usize..60,
    ) {
        let clean: String = raw.chars().filter(|c| !c.is_control()).collect();
        prop_assert_eq!(sanitize_single_line(&raw), clean.clone());
        prop_assert!(!clean.chars().any(char::is_control));

        let mut buf = FieldBuffer::new(&initial);
        let mut cur = FieldCursor::range(anchor, focus);
        let (lo, hi) = {
            let len = initial.chars().count();
            let a = anchor.min(len);
            let f = focus.min(len);
            (a.min(f), a.max(f))
        };

        let outcome = paste_sanitized(&mut buf, &mut cur, &raw);
        if clean.is_empty() {
            prop_assert_eq!(outcome, EditOutcome::Unchanged);
            prop_assert_eq!(buf.as_string(), initial.clone());
        } else {
            prop_assert_eq!(outcome, EditOutcome::Changed);
            let chars: Vec<char> = initial.chars().collect();
            let mut expected: String = chars[..lo].iter().collect();
            expected.push_str(&clean);
            expected.extend(&chars[hi..]);
            prop_assert_eq!(buf.as_string(), expected);
            let expected_pos = lo + clean.chars().count();
            prop_assert_eq!(cur, FieldCursor::collapsed(expected_pos));
        }

        // insert_str matches paste_sanitized identically for any input string.
        let mut buf2 = FieldBuffer::new(&initial);
        let mut cur2 = FieldCursor::range(anchor, focus);
        let outcome2 = insert_str(&mut buf2, &mut cur2, &raw);
        prop_assert_eq!(outcome2, outcome);
        prop_assert_eq!(buf2, buf);
        prop_assert_eq!(cur2, cur);
    }

    #[test]
    fn pbt_delete_backward_and_forward_preserve_prefix_suffix_invariants(
        initial in arb_line_text(),
        anchor in 0usize..60,
        focus in 0usize..60,
        scope_idx in 0u8..3,
    ) {
        let scope = match scope_idx {
            0 => DeleteScope::Char,
            1 => DeleteScope::Word,
            _ => DeleteScope::ToEdge,
        };
        let orig_chars: Vec<char> = initial.chars().collect();
        let len = orig_chars.len();

        // Backward delete
        let mut b1 = FieldBuffer::new(&initial);
        let mut c1 = FieldCursor::range(anchor, focus);
        let out1 = delete_backward(&mut b1, &mut c1, scope);
        let (a, f) = (anchor.min(len), focus.min(len));
        if a != f {
            prop_assert_eq!(out1, EditOutcome::Changed);
            let mut expected: String = orig_chars[..a.min(f)].iter().collect();
            expected.extend(&orig_chars[a.max(f)..]);
            prop_assert_eq!(b1.as_string(), expected);
            prop_assert_eq!(c1, FieldCursor::collapsed(a.min(f)));
        } else if f == 0 {
            prop_assert_eq!(out1, EditOutcome::Unchanged);
            prop_assert_eq!(b1.as_string(), initial.clone());
        } else {
            prop_assert_eq!(out1, EditOutcome::Changed);
            prop_assert!(b1.len() < len);
            prop_assert_eq!(c1.selection(b1.len()), None);
            let remaining_tail: String = orig_chars[f..].iter().collect();
            prop_assert!(b1.as_string().ends_with(&remaining_tail));
        }

        // Forward delete
        let mut b2 = FieldBuffer::new(&initial);
        let mut c2 = FieldCursor::range(anchor, focus);
        let out2 = delete_forward(&mut b2, &mut c2, scope);
        if a != f {
            prop_assert_eq!(out2, EditOutcome::Changed);
            let mut expected: String = orig_chars[..a.min(f)].iter().collect();
            expected.extend(&orig_chars[a.max(f)..]);
            prop_assert_eq!(b2.as_string(), expected);
            prop_assert_eq!(c2, FieldCursor::collapsed(a.min(f)));
        } else if f == len {
            prop_assert_eq!(out2, EditOutcome::Unchanged);
            prop_assert_eq!(b2.as_string(), initial);
        } else {
            prop_assert_eq!(out2, EditOutcome::Changed);
            prop_assert!(b2.len() < len);
            prop_assert_eq!(c2, FieldCursor::collapsed(f));
            let remaining_head: String = orig_chars[..f].iter().collect();
            prop_assert!(b2.as_string().starts_with(&remaining_head));
        }
    }

    #[test]
    fn pbt_horizontal_scroll_keeps_caret_visible_and_is_idempotent(
        current_scroll in -50.0f32..2000.0,
        content_width in 0.0f32..2000.0,
        viewport_width in 24.0f32..800.0,
        caret_frac in 0.0f32..=1.0,
    ) {
        let caret_x = content_width * caret_frac;
        let next = horizontal_scroll_offset(current_scroll, caret_x, content_width, viewport_width);
        prop_assert!(next >= 0.0);
        prop_assert!(caret_x >= next - 1e-3);
        prop_assert!(caret_x <= next + viewport_width + 1e-3);

        // Idempotence: a second update with the computed scroll makes no further jump.
        let again = horizontal_scroll_offset(next, caret_x, content_width, viewport_width);
        prop_assert!((again - next).abs() < 1e-4);

        // When everything fits comfortably inside viewport, scroll returns to 0.
        if content_width + 4.0 <= viewport_width {
            prop_assert_eq!(next, 0.0);
        }
    }

    #[test]
    fn pbt_handle_drag_crossover_keeps_nonempty_selection_and_consistent_polarity(
        len in 1usize..60,
        fixed in 0usize..80,
        dragged in 0usize..80,
        start_with_end in any::<bool>(),
    ) {
        let prev = if start_with_end {
            SelectionHandleKind::End
        } else {
            SelectionHandleKind::Start
        };
        let res = resolve_handle_drag(fixed, dragged, prev, len);
        let expected_fixed = fixed.min(len);
        let expected_dragged = dragged.min(len);
        prop_assert_eq!(res.anchor, expected_fixed);
        if expected_dragged != expected_fixed {
            prop_assert_eq!(res.focus, expected_dragged);
        }
        prop_assert!(res.focus <= len);
        prop_assert_ne!(res.anchor, res.focus);
        if res.focus < res.anchor {
            prop_assert_eq!(res.active_handle, SelectionHandleKind::Start);
        } else {
            prop_assert_eq!(res.active_handle, SelectionHandleKind::End);
        }
    }

    #[test]
    fn pbt_clipboard_pill_layout_stays_clamped_and_ordered_in_viewport(
        win_w in 340.0f32..1400.0,
        win_h in 320.0f32..900.0,
        safe_top in 0.0f32..80.0,
        safe_bottom in 0.0f32..120.0,
        safe_left in 0.0f32..32.0,
        safe_right in 0.0f32..32.0,
        field_x_frac in 0.0f32..=1.0,
        field_y_frac in 0.0f32..=1.0,
        field_w in 60.0f32..400.0,
        anchor_frac in 0.0f32..=1.0,
        has_handles in any::<bool>(),
    ) {
        let safe_viewport = SafeInsets {
            top: safe_top,
            right: safe_right,
            bottom: safe_bottom,
            left: safe_left,
            ime_bottom: 0.0,
        }
        .usable_viewport(Size::new(win_w, win_h));
        let clamped_w = field_w.min(safe_viewport.width);
        let field = Rectangle::new(
            Point::new(
                safe_viewport.x + (safe_viewport.width - clamped_w) * field_x_frac,
                safe_viewport.y + (safe_viewport.height - 32.0).max(0.0) * field_y_frac,
            ),
            Size::new(clamped_w, 30.0),
        );
        let anchor_x = field.x + field.width * anchor_frac;
        let segs = [
            (ClipboardAction::Cut, 48.0),
            (ClipboardAction::Copy, 54.0),
            (ClipboardAction::Paste, 58.0),
            (ClipboardAction::SelectAll, 80.0),
        ];
        let layout = compute_clipboard_pill_layout(
            anchor_x,
            field,
            safe_viewport,
            has_handles,
            &segs,
        )
        .expect("non-empty segments must produce pill layout");

        let m = PILL_VIEWPORT_MARGIN_PX;
        prop_assert!(layout.bounds.x >= safe_viewport.x + m - 1e-3);
        prop_assert!(layout.bounds.y >= safe_viewport.y + m - 1e-3);
        prop_assert!(
            layout.bounds.x + layout.bounds.width
                <= safe_viewport.x + safe_viewport.width - m + 1e-3
        );
        prop_assert!(
            layout.bounds.y + layout.bounds.height
                <= safe_viewport.y + safe_viewport.height - m + 1e-3
        );
        prop_assert_eq!(layout.bounds.height, PILL_HEIGHT_PX);
        prop_assert_eq!(layout.segments.len(), segs.len());

        for pair in layout.segments.windows(2) {
            prop_assert!(pair[0].rect.x + pair[0].rect.width <= pair[1].rect.x + 1e-3);
        }

        // Above when room permits inside safe_viewport; below with handle clearance near top.
        if field.y >= safe_viewport.y + PILL_HEIGHT_PX + PILL_GAP_ABOVE_PX + m {
            prop_assert!(
                layout.bounds.y + layout.bounds.height <= field.y - PILL_GAP_ABOVE_PX + 1e-2
            );
        } else {
            let min_clearance = if has_handles {
                PILL_HANDLE_CLEARANCE_BELOW_PX
            } else {
                PILL_GAP_ABOVE_PX
            };
            if field.y + field.height + min_clearance + PILL_HEIGHT_PX + m
                <= safe_viewport.y + safe_viewport.height
            {
                prop_assert!(layout.bounds.y >= field.y + field.height + min_clearance - 1e-2);
            }
        }
    }

    #[test]
    fn pbt_edge_autoscroll_direction_and_deadzone(
        viewport_width in 80.0f32..600.0,
        pointer_x in -100.0f32..700.0,
        dt in 0.001f32..0.05,
    ) {
        let delta = edge_autoscroll_delta(pointer_x, viewport_width, dt);
        if pointer_x > 30.0 && pointer_x < viewport_width - 30.0 {
            prop_assert_eq!(delta, 0.0);
        } else if pointer_x < 0.0 {
            prop_assert!(delta < 0.0);
        } else if pointer_x > viewport_width {
            prop_assert!(delta > 0.0);
        }
    }
}

// =========================================================================
// Level 1 BDD Scenarios on FolioTextInput (Touch, Handles, Pill, Secure, IME)
// =========================================================================

#[test]
fn bdd_clipboard_action_filtering_rules_cover_editable_readonly_and_secure_fields() {
    // Editable plain field
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::Editable,
            FieldSecurity::Plain,
            FieldSelectionKind::EmptyField
        ),
        vec![ClipboardAction::Paste]
    );
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::Editable,
            FieldSecurity::Plain,
            FieldSelectionKind::CollapsedNonEmpty
        ),
        vec![ClipboardAction::Paste, ClipboardAction::SelectAll]
    );
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::Editable,
            FieldSecurity::Plain,
            FieldSelectionKind::PartialSelection
        ),
        vec![
            ClipboardAction::Cut,
            ClipboardAction::Copy,
            ClipboardAction::Paste,
            ClipboardAction::SelectAll,
        ]
    );
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::Editable,
            FieldSecurity::Plain,
            FieldSelectionKind::FullSelection
        ),
        vec![
            ClipboardAction::Cut,
            ClipboardAction::Copy,
            ClipboardAction::Paste,
        ]
    );

    // Secure field: NEVER Cut or Copy, still allows Paste and Select All when applicable
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::Editable,
            FieldSecurity::Secure,
            FieldSelectionKind::PartialSelection
        ),
        vec![ClipboardAction::Paste, ClipboardAction::SelectAll]
    );
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::Editable,
            FieldSecurity::Secure,
            FieldSelectionKind::FullSelection
        ),
        vec![ClipboardAction::Paste]
    );

    // Read-only plain field: only Copy (when selected) and Select All (when not all selected)
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::ReadOnly,
            FieldSecurity::Plain,
            FieldSelectionKind::PartialSelection
        ),
        vec![ClipboardAction::Copy, ClipboardAction::SelectAll]
    );
    assert_eq!(
        clipboard_pill_actions(
            FieldEditability::ReadOnly,
            FieldSecurity::Plain,
            FieldSelectionKind::EmptyField
        ),
        Vec::<ClipboardAction>::new()
    );
}

#[test]
fn bdd_touch_tap_empty_field_focuses_second_tap_opens_paste_pill_and_paste_keeps_focus() {
    // Given an empty editable FolioTextInput with an OAuth URL on the clipboard
    let oauth_url = "https://accounts.firefox.com/oauth/success/123?code=abc";
    let mut h = FieldHarness::new("Paste redirect URL…", "").with_clipboard(oauth_url);
    let bounds = h.field_bounds();
    let center = bounds.center();

    // When the user taps the empty field once
    let msgs1 = h.touch_tap(center, 1);
    assert!(msgs1.is_empty());
    assert!(h.is_focused(), "first touch tap must focus the field");
    assert!(
        h.find(selector::id(TEXT_FIELD_PILL_ID)).is_none(),
        "initial focus tap should raise caret without immediately blocking input with pill"
    );

    // When the user taps the already-focused empty field a second time
    h.advance_ms(600);
    let _ = h.touch_tap(center, 2);
    let paste_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_PASTE_ID))
        .expect("second tap on focused empty field must open floating Paste pill");
    assert!(
        h.find(selector::id(TEXT_FIELD_ACTION_CUT_ID)).is_none(),
        "empty field pill must not offer Cut"
    );
    assert!(
        h.find(selector::id(TEXT_FIELD_ACTION_COPY_ID)).is_none(),
        "empty field pill must not offer Copy"
    );

    // When the user taps Paste on the floating pill
    let paste_msgs = h.touch_tap(paste_btn.bounds().center(), 3);

    // Then the clipboard URL is inserted, on_paste/on_input fires, and focus stays in the field
    assert_eq!(h.value(), oauth_url);
    assert_eq!(paste_msgs, vec![FieldMsg::Pasted(oauth_url.to_owned())]);
    assert!(
        h.is_focused(),
        "tapping Paste on the floating pill must NOT blur FolioTextInput"
    );
    assert!(
        h.find(selector::id(TEXT_FIELD_PILL_ID)).is_none(),
        "pill should close after executing Paste"
    );
}

#[test]
fn bdd_long_press_on_empty_field_also_opens_floating_paste_pill() {
    let mut h = FieldHarness::new("URL…", "").with_clipboard("https://folio.dev\n");
    let center = h.field_bounds().center();

    // When the user long-presses on the empty field
    let _ = h.touch_long_press(center, 1);

    // Then the field focuses and shows Paste, stripping the trailing newline on paste
    assert!(h.is_focused());
    let paste_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_PASTE_ID))
        .expect("long-press on empty field must open floating Paste pill");
    let _ = h.touch_tap(paste_btn.bounds().center(), 2);
    assert_eq!(h.value(), "https://folio.dev");
    assert!(h.is_focused());
}

#[test]
fn bdd_touch_double_tap_selects_word_drags_teardrop_handles_and_cuts_to_clipboard() {
    // Given a field with three distinct words
    let mut h = FieldHarness::new("Prompt", "alpha beta gamma");
    let bounds = h.field_bounds();
    // Tap around the middle word ("beta")
    let word_tap = Point::new(bounds.x + 56.0, bounds.center_y());

    // When the user double-taps "beta"
    let _ = h.touch_tap(word_tap, 1);
    h.advance_ms(120);
    let _ = h.touch_tap(word_tap, 2);

    // Then both Start and End teardrop handles and the Cut/Copy/Paste/Select All pill appear
    let start_handle = h
        .find(selector::id(TEXT_FIELD_HANDLE_START_ID))
        .expect("double-tap word selection must show Start teardrop handle");
    let end_handle = h
        .find(selector::id(TEXT_FIELD_HANDLE_END_ID))
        .expect("double-tap word selection must show End teardrop handle");
    assert!(h.find(selector::id(TEXT_FIELD_ACTION_CUT_ID)).is_some());
    assert!(h.find(selector::id(TEXT_FIELD_ACTION_COPY_ID)).is_some());
    assert!(h.find(selector::id(TEXT_FIELD_ACTION_PASTE_ID)).is_some());
    assert!(h.find(selector::id(TEXT_FIELD_ACTION_SELECT_ALL_ID)).is_some());

    // When the user drags the End teardrop handle right across "gamma"
    let end_origin = end_handle.bounds().center();
    let end_target = Point::new(bounds.x + bounds.width - 12.0, end_origin.y);
    let _ = h.step(&[
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(3),
            position: end_origin,
        }),
        Event::Touch(touch::Event::FingerMoved {
            id: touch::Finger(3),
            position: end_target,
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(3),
            position: end_target,
        }),
    ]);

    // And drags the Start teardrop handle slightly left toward the beginning
    let start_origin = start_handle.bounds().center();
    let start_target = Point::new(bounds.x + 12.0, start_origin.y);
    let _ = h.step(&[
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(4),
            position: start_origin,
        }),
        Event::Touch(touch::Event::FingerMoved {
            id: touch::Finger(4),
            position: start_target,
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(4),
            position: start_target,
        }),
    ]);

    // When the user taps Cut on the floating pill
    let cut_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_CUT_ID))
        .expect("Cut action must remain visible after dragging teardrop handles");
    let cut_msgs = h.touch_tap(cut_btn.bounds().center(), 5);

    // Then the extended selection is written to clipboard, removed from value, and emitted
    let copied = h
        .clipboard
        .read_standard()
        .expect("Cut must write selected span to Standard clipboard")
        .to_owned();
    assert!(
        copied.contains("beta") && copied.contains("gamma"),
        "dragging End handle right and Start handle left should span beta..gamma, cut: {copied:?}"
    );
    assert_eq!(cut_msgs, vec![FieldMsg::Changed(h.value().to_owned())]);
    assert!(
        !h.value().contains("gamma"),
        "Cut must remove the selected span from the field value, got: {:?}",
        h.value()
    );
}

#[test]
fn bdd_touch_triple_tap_selects_all_copy_writes_full_text_and_select_all_expands_partial() {
    // Given a field with multiple words
    let mut h = FieldHarness::new("Title", "hello folio world");
    let bounds = h.field_bounds();
    let tap_pt = Point::new(bounds.x + 24.0, bounds.center_y());

    // When the user triple-taps the field
    let _ = h.touch_tap(tap_pt, 1);
    h.advance_ms(100);
    let _ = h.touch_tap(tap_pt, 2);
    h.advance_ms(100);
    let _ = h.touch_tap(tap_pt, 3);

    // Then all text is selected, Copy is shown, and Select All is omitted (already all selected)
    assert!(h.find(selector::id(TEXT_FIELD_ACTION_SELECT_ALL_ID)).is_none());
    let copy_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_COPY_ID))
        .expect("triple-tap must offer Copy");
    let _ = h.touch_tap(copy_btn.bounds().center(), 4);
    assert_eq!(h.clipboard.read_standard(), Some("hello folio world"));

    // Now clear clipboard, double-tap first word (partial selection), tap Select All, then Copy
    h.clipboard.standard = None;
    h.advance_ms(600);
    let _ = h.touch_tap(tap_pt, 5);
    h.advance_ms(100);
    let _ = h.touch_tap(tap_pt, 6);
    let select_all_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_SELECT_ALL_ID))
        .expect("partial selection must offer Select All");
    let _ = h.touch_tap(select_all_btn.bounds().center(), 7);
    let copy_btn2 = h
        .find(selector::id(TEXT_FIELD_ACTION_COPY_ID))
        .expect("Select All keeps Copy visible");
    let _ = h.touch_tap(copy_btn2.bounds().center(), 8);
    assert_eq!(h.clipboard.read_standard(), Some("hello folio world"));
}

#[test]
fn bdd_secure_field_suppresses_cut_copy_in_pill_and_shortcuts_while_allowing_paste() {
    // Given a secure password field with existing content and clipboard text
    let mut h = FieldHarness::new("Password", "supersecret")
        .secure(true)
        .with_clipboard("pasted-pass");
    let center = h.field_bounds().center();

    // When the user long-presses to open the floating pill
    let _ = h.touch_long_press(center, 1);

    // Then Cut and Copy are NEVER offered, while Paste IS available
    assert!(
        h.find(selector::id(TEXT_FIELD_ACTION_CUT_ID)).is_none(),
        "secure field pill must never expose Cut"
    );
    assert!(
        h.find(selector::id(TEXT_FIELD_ACTION_COPY_ID)).is_none(),
        "secure field pill must never expose Copy"
    );
    assert!(
        h.find(selector::id(TEXT_FIELD_ACTION_PASTE_ID)).is_some(),
        "secure field pill must still expose Paste"
    );

    // And keyboard Ctrl+C / Ctrl+X must NOT leak secret text to clipboard or delete it
    let _ = h.step(&[
        key_pressed_with_text(
            keyboard::Key::Character("c".into()),
            keyboard::Modifiers::COMMAND,
            None,
        ),
        key_pressed_with_text(
            keyboard::Key::Character("x".into()),
            keyboard::Modifiers::COMMAND,
            None,
        ),
    ]);
    assert_eq!(
        h.clipboard.read_standard(),
        Some("pasted-pass"),
        "Ctrl+C and Ctrl+X on secure field must never overwrite clipboard with secret"
    );
    assert_eq!(
        h.value(), "supersecret",
        "Ctrl+X on secure field must not cut secret text"
    );

    // When the user taps Paste, the secret selection is replaced with the clipboard value
    let paste_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_PASTE_ID))
        .expect("Paste button on secure field");
    let _ = h.touch_tap(paste_btn.bounds().center(), 2);
    assert_eq!(h.value(), "pasted-pass");
}

#[test]
fn bdd_multi_char_key_pressed_text_and_ime_commit_insert_complete_strings() {
    // Given a focused FolioTextInput
    let mut h = FieldHarness::new("Enter URL", "");
    let center = h.field_bounds().center();
    let _ = h.touch_tap(center, 1);
    assert!(h.is_focused());

    // When a KeyPressed event delivers a multi-character string (such as Android/Wayland IME)
    let url = "https://example.com";
    let msgs1 = h.step(&[key_pressed_with_text(
        keyboard::Key::Unidentified,
        keyboard::Modifiers::empty(),
        Some(url),
    )]);
    assert_eq!(h.value(), url);
    assert_eq!(msgs1, vec![FieldMsg::Changed(url.to_owned())]);

    // And when an InputMethod::Commit delivers a multi-character path segment
    let suffix = "/oauth?code=42";
    let msgs2 = h.step(&[Event::InputMethod(input_method::Event::Commit(
        suffix.to_owned(),
    ))]);
    assert_eq!(h.value(), "https://example.com/oauth?code=42");
    assert_eq!(
        msgs2,
        vec![FieldMsg::Changed("https://example.com/oauth?code=42".to_owned())]
    );
}

#[test]
fn bdd_vertical_touch_swipe_on_unfocused_field_yields_to_parent_scroll_without_focusing() {
    // Given an unfocused FolioTextInput
    let mut h = FieldHarness::new("Setting", "existing");
    let center = h.field_bounds().center();

    // When the user starts a vertical swipe (|dy| > |dx| and |dy| > 10 px) over the field
    let _ = h.step(&[
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(1),
            position: center,
        }),
        Event::Touch(touch::Event::FingerMoved {
            id: touch::Finger(1),
            position: Point::new(center.x + 2.0, center.y - 24.0),
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(1),
            position: Point::new(center.x + 2.0, center.y - 24.0),
        }),
    ]);

    // Then the field yields cleanly without focusing or opening any pill
    assert!(
        !h.is_focused(),
        "vertical scroll gesture starting on unfocused text field must not steal focus"
    );
    assert!(h.find(selector::id(TEXT_FIELD_PILL_ID)).is_none());
}

#[test]
fn bdd_simulator_placeholder_lookup_click_typewrite_and_escape_blur_compatibility() {
    // Given a FolioTextInput mounted inside iced_test::Simulator
    let p = PaperTheme::PaperLight.palette();
    let elem: Element<'_, FieldMsg> = container(
        FolioTextInput::new("Search commands…", "", p)
            .id(Id::new("sim-field"))
            .on_input(FieldMsg::Changed)
            .on_submit(FieldMsg::Submitted),
    )
    .padding(20)
    .into();
    let mut sim = Simulator::with_size(iced::Settings::default(), Size::new(500.0, 200.0), elem);

    // Then empty input matches its placeholder text (matching iced_widget::TextInput contract)
    assert!(sim.find("Search commands…").is_ok());
    sim.click(selector::id("sim-field"))
        .expect("click sim-field");
    assert!(sim.find(selector::is_focused()).is_ok());

    // When typing a string, all characters accumulate across a single Simulator batch
    sim.typewrite("folio");
    // Pressing Escape blurs the field so subsequent keystrokes are ignored
    let _ = sim.simulate([key_pressed_with_text(
        keyboard::Key::Named(keyboard::key::Named::Escape),
        keyboard::Modifiers::empty(),
        None,
    )]);
    sim.typewrite("ignored");

    let msgs: Vec<FieldMsg> = sim.into_messages().collect();
    assert_eq!(
        msgs.last(),
        Some(&FieldMsg::Changed("folio".to_owned())),
        "typewrite must accumulate 'folio' and stop after Escape blurs: {msgs:?}"
    );
}

#[test]
fn bdd_pure_editing_navigation_cut_and_copy_core_pathways() {
    // Given a buffer with words
    let mut buf = FieldBuffer::new("one two three");
    let mut cur = FieldCursor::collapsed(0);

    // When navigating right by word with selection extension
    move_right(
        &buf,
        &mut cur,
        MoveMode {
            scope: MoveScope::Word,
            extend: SelectionExtend::Extend,
        },
    );
    assert_eq!(copy_selection(&buf, cur).as_deref(), Some("one"));

    // And cutting the selection
    assert_eq!(cut_selection(&mut buf, &mut cur).as_deref(), Some("one"));
    assert_eq!(buf.as_string(), " two three");
    assert_eq!(cur, FieldCursor::collapsed(0));

    // And moving to end then left by word
    move_right(
        &buf,
        &mut cur,
        MoveMode {
            scope: MoveScope::LineEdge,
            extend: SelectionExtend::Collapse,
        },
    );
    move_left(
        &buf,
        &mut cur,
        MoveMode {
            scope: MoveScope::Word,
            extend: SelectionExtend::Extend,
        },
    );
    assert_eq!(copy_selection(&buf, cur).as_deref(), Some("three"));
}

#[test]
fn bdd_mouse_right_click_opens_clipboard_pill_and_outside_tap_blurs_without_capturing() {
    // Given an unfocused editable field with clipboard text
    let mut h = FieldHarness::new("URL", "hello").with_clipboard(" world");
    let bounds = h.field_bounds();
    let click_pt = Point::new(bounds.x + bounds.width - 10.0, bounds.center_y());
    h.cursor = mouse::Cursor::Available(click_pt);

    // When the user right-clicks inside the field
    let _ = h.step(&[
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right)),
    ]);

    // Then the field focuses and opens the floating clipboard pill with Paste and Select All
    assert!(h.is_focused());
    let paste_btn = h
        .find(selector::id(TEXT_FIELD_ACTION_PASTE_ID))
        .expect("right-click must open floating clipboard pill");
    assert!(h.find(selector::id(TEXT_FIELD_ACTION_SELECT_ALL_ID)).is_some());

    // Clicking Paste inserts clipboard text without blurring
    let btn_center = paste_btn.bounds().center();
    h.cursor = mouse::Cursor::Available(btn_center);
    let _ = h.step(&[
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
    ]);
    assert_eq!(h.value(), "hello world");
    assert!(h.is_focused());

    // Tapping outside the field blurs cleanly
    let outside = Point::new(bounds.x + bounds.width + 80.0, bounds.y + 120.0);
    let _ = h.touch_tap(outside, 9);
    assert!(!h.is_focused());
}

fn build_scrolled_field<'a>(val: &'a str, clk: &Rc<Cell<Instant>>) -> Element<'a, FieldMsg> {
    use folio_ui::kinetic_scrollable::kinetic_scrollable;
    let p = PaperTheme::PaperLight.palette();
    let c1 = Rc::clone(clk);
    let c2 = Rc::clone(clk);
    let field = FolioTextInput::new("OAuth URL", val, p)
        .id(Id::new("scrolled-oauth"))
        .on_input(FieldMsg::Changed)
        .with_clock(move || c1.get());
    let body = column![
        space::vertical().height(Length::Fixed(260.0)),
        field,
        space::vertical().height(Length::Fixed(200.0)),
    ]
    .padding(16)
    .width(Length::Fill);
    container(
        kinetic_scrollable(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .with_clock(move || c2.get()),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

#[test]
fn bdd_scrolled_kinetic_scrollable_touch_tap_focuses_opens_pill_and_pastes() {
    if std::env::var_os("ICED_TEST_BACKEND").is_none() {
        // SAFETY: test-local initialization before constructing headless Iced renderer.
        unsafe {
            std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
        }
    }
    let mut renderer = iced_test::futures::futures::executor::block_on(iced::Renderer::new(
        Font::with_name("Fira Sans"),
        iced::Pixels(14.0),
        Some("tiny-skia"),
    ))
    .expect("create headless renderer");
    let size = Size::new(420.0, 220.0);
    let clock = Rc::new(Cell::new(Instant::now()));
    let mut value = String::new();
    let mut clipboard = MemoryClipboard::with_text("https://accounts.firefox.com/oauth/ok");
    let mut cache = Some(user_interface::Cache::default());

    let mut run_step = |val: &mut String,
                        cache: &mut Option<user_interface::Cache>,
                        renderer: &mut iced::Renderer,
                        cursor: mouse::Cursor,
                        events: &[Event]| {
        let c = cache.take().unwrap_or_default();
        let mut msgs = Vec::new();
        let next = {
            let mut ui = UserInterface::build(build_scrolled_field(val, &clock), size, c, renderer);
            let _ = ui.update(events, cursor, renderer, &mut clipboard, &mut msgs);
            ui.into_cache()
        };
        *cache = Some(next);
        for m in msgs {
            if let FieldMsg::Changed(s) | FieldMsg::Pasted(s) = m {
                *val = s;
            }
        }
    };

    let find_target = |val: &str,
                       cache: &mut Option<user_interface::Cache>,
                       renderer: &mut iced::Renderer,
                       id_str: &'static str| {
        use iced::advanced::widget::Operation;
        let c = cache.take().unwrap_or_default();
        let (out, next) = {
            let mut ui = UserInterface::build(build_scrolled_field(val, &clock), size, c, renderer);
            let mut op = selector::id(id_str).find();
            ui.operate(renderer, &mut iced::advanced::widget::operation::black_box(&mut op));
            let res = match op.finish() {
                iced::advanced::widget::operation::Outcome::Some(v) => v,
                _ => None,
            };
            (res, ui.into_cache())
        };
        *cache = Some(next);
        out
    };

    let touch_tap = |pos: Point, finger: u64| {
        [
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(finger),
                position: pos,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(finger),
                position: pos,
            }),
        ]
    };

    // Scroll down 200 px via mouse wheel so the OAuth field enters the visible viewport.
    let mid = Point::new(200.0, 110.0);
    run_step(
        &mut value,
        &mut cache,
        &mut renderer,
        mouse::Cursor::Available(mid),
        &[Event::Mouse(mouse::Event::WheelScrolled {
            delta: mouse::ScrollDelta::Pixels { x: 0.0, y: -200.0 },
        })],
    );

    let visible = find_target(&value, &mut cache, &mut renderer, "scrolled-oauth")
        .expect("find scrolled-oauth")
        .visible_bounds()
        .expect("scrolled-oauth must be visible inside viewport after scrolling");
    let tap_pt = visible.center();

    // Tap 1 focuses the scrolled field; Tap 2 opens floating Paste pill inside viewport.
    run_step(
        &mut value,
        &mut cache,
        &mut renderer,
        mouse::Cursor::Available(tap_pt),
        &touch_tap(tap_pt, 1),
    );
    clock.set(clock.get() + Duration::from_millis(600));
    run_step(
        &mut value,
        &mut cache,
        &mut renderer,
        mouse::Cursor::Available(tap_pt),
        &touch_tap(tap_pt, 2),
    );

    let paste_rect = find_target(&value, &mut cache, &mut renderer, TEXT_FIELD_ACTION_PASTE_ID)
        .expect("floating Paste pill must appear for scrolled input")
        .bounds();
    assert!(
        paste_rect.y >= 0.0 && paste_rect.y + paste_rect.height <= size.height,
        "floating Paste pill must sit inside the visible window after scrolling: {paste_rect:?}"
    );

    let paste_pt = paste_rect.center();
    run_step(
        &mut value,
        &mut cache,
        &mut renderer,
        mouse::Cursor::Available(paste_pt),
        &touch_tap(paste_pt, 3),
    );
    assert_eq!(value, "https://accounts.firefox.com/oauth/ok");
}

#[test]
fn bdd_clipboard_pill_flips_below_field_to_clear_ios_dynamic_island_safe_insets() {
    // Given an iPhone 18 Pro viewport with top Dynamic Island safe inset (62 pt) and open keyboard
    let window = Size::new(402.0, 874.0);
    let safe_insets = SafeInsets {
        top: 62.0,
        right: 0.0,
        bottom: 34.0,
        left: 0.0,
        ime_bottom: 336.0,
    };
    let safe_viewport = safe_insets.usable_viewport(window);
    // And a Command Palette input pinned just beneath the top safe area at y = 74
    let field = Rectangle::new(Point::new(16.0, 74.0), Size::new(370.0, 36.0));
    let segs = [
        (ClipboardAction::Cut, 48.0),
        (ClipboardAction::Copy, 54.0),
        (ClipboardAction::Paste, 58.0),
        (ClipboardAction::SelectAll, 80.0),
    ];

    // When laying out the floating pill with visible teardrop handles
    let layout = compute_clipboard_pill_layout(
        field.x + 80.0,
        field,
        safe_viewport,
        true,
        &segs,
    )
    .expect("pill layout must succeed");

    // Then the pill flips below the field + teardrop handles instead of entering the Dynamic Island
    assert!(
        layout.bounds.y >= safe_viewport.y + PILL_VIEWPORT_MARGIN_PX - 1e-2,
        "pill must never overlap top safe area (y >= {}): {:?}",
        safe_viewport.y + PILL_VIEWPORT_MARGIN_PX,
        layout.bounds
    );
    assert!(
        layout.bounds.y >= field.y + field.height + PILL_HANDLE_CLEARANCE_BELOW_PX - 1e-2,
        "pill must flip cleanly below field and teardrop handles: {:?}",
        layout.bounds
    );
    assert!(
        layout.bounds.y + layout.bounds.height
            <= safe_viewport.y + safe_viewport.height - PILL_VIEWPORT_MARGIN_PX + 1e-2,
        "pill must remain above the open soft keyboard: {:?}",
        layout.bounds
    );
}
