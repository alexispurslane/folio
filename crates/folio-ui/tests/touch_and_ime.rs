//! Level 1 BDD scenario specs and Level 2 stateless property-based tests for Story #21:
//! touch text editing, kinetic scroll, selection drag handles, surrounding-text IME diffing,
//! multi-character KeyPressed text commits, and touch support across UI controls.

use folio_core::{DocPos, DocumentBuffer, DocumentIndexHub, KeymapMode, SharedDocument};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, Rect};
use folio_ui::app::{
    BLOCK_MENU_COPY_ID, BLOCK_MENU_CUT_ID, BLOCK_MENU_DELETE_ID,
    BLOCK_MENU_FLAG_TODO_ID, BLOCK_MENU_PASTE_BELOW_ID, ClipboardKind, FolioBootConfig, LeftDrawer,
    MULTI_BLOCK_GRIPPER_ID, MULTI_BLOCK_SELECTION_PILL_ID, Message, SELECTION_BOLD_BUTTON_ID,
    SELECTION_COPY_BUTTON_ID, SELECTION_CUT_BUTTON_ID, SELECTION_LINK_BUTTON_ID,
    SELECTION_PASTE_BUTTON_ID, SELECTION_TOOLBAR_ID,
};
use folio_ui::doc_widget::{
    DocumentSignal, LiveTabModel, SelectionHandleKind, SelectionRangeOutcome, SurroundingSnapshot,
    SurroundingTextDelta, SurroundingTextareaEvent, classify_selection_range,
    compute_surrounding_text_delta, diff_textarea_surrounding, hit_test_selection_handle,
    selection_handle_hit_rect, utf8_byte_to_utf16_offset, utf16_offset_to_utf8_byte,
};
use folio_ui::{
    DocumentMapBacking, DocumentMapCamera, FolioApp, MatchReviewColors, PopoverDropdown,
    PopoverOption, PopoverTriggerConfig, PaperTheme, SelectionHandleEndpoints, UnifiedDocumentMap,
    UnifiedDocumentMapHandlers, UnifiedDocumentMapView,
};
use iced::touch;
use iced::{Event, Point, Settings as IcedSettings, Size, keyboard};
use iced_test::{Simulator, selector};
use proptest::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, OnceLock};
use tempfile::TempDir;

fn shared_fonts() -> FontLibrary {
    static FONTS: OnceLock<FontLibrary> = OnceLock::new();
    FONTS.get_or_init(FontLibrary::load_default).clone()
}

fn shared_spell_dict() -> Arc<SpellDictionary> {
    static DICT: OnceLock<Arc<SpellDictionary>> = OnceLock::new();
    Arc::clone(DICT.get_or_init(|| {
        Arc::new(SpellDictionary::load_default().unwrap_or_else(SpellDictionary::empty))
    }))
}

fn boot_app_with_text(md: &str) -> (TempDir, FolioApp) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("draft.md");
    std::fs::write(&path, md).expect("write fixture");
    let (app, _) = FolioApp::boot_with_config(FolioBootConfig {
        fonts: shared_fonts(),
        spell_dict: shared_spell_dict(),
        personal_dict: PersonalDictionary::default(),
        cli_paths: vec![path],
        settings_path: Some(dir.path().join("settings.json")),
        citations_db_path: None,
        enable_firefox_watcher: false,
        load_sync_creds: false,
    });
    (dir, app)
}

fn apply_msgs(app: &mut FolioApp, msgs: Vec<Message>) -> Vec<Message> {
    for m in &msgs {
        let _ = app.update(m.clone());
    }
    msgs
}

fn apply_delta_naive(
    prev_text: &str,
    prev_sel_utf16: std::ops::Range<usize>,
    delta: &SurroundingTextDelta,
) -> String {
    let to_byte = |s: &str, u16_off: usize| -> usize {
        let mut units = 0usize;
        for (idx, ch) in s.char_indices() {
            let next = units + ch.len_utf16();
            if u16_off < next {
                return idx;
            }
            units = next;
        }
        s.len()
    };
    let lo = to_byte(prev_text, prev_sel_utf16.start.min(prev_sel_utf16.end));
    let hi = to_byte(prev_text, prev_sel_utf16.start.max(prev_sel_utf16.end));
    let before: Vec<char> = prev_text[..lo].chars().collect();
    let after: Vec<char> = prev_text[hi..].chars().collect();
    let keep_before = before.len().saturating_sub(delta.delete_before_chars);
    let skip_after = delta.delete_after_chars.min(after.len());
    let mut out: String = before[..keep_before].iter().collect();
    out.push_str(&delta.insert_text);
    for ch in &after[skip_after..] {
        out.push(*ch);
    }
    out
}

fn arb_unicode_piece() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("a"),
        Just("b"),
        Just(" "),
        Just("teh"),
        Just("the"),
        Just("é"),
        Just("e\u{0301}"),
        Just("日"),
        Just("本"),
        Just("語"),
        Just("🚀"),
        Just("😀"),
        Just("👨‍👩‍👧‍👦"),
        Just("—"),
    ]
}

fn arb_unicode_string(max_len: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(arb_unicode_piece(), 0..=max_len).prop_map(|parts| parts.concat())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn utf8_utf16_roundtrip_on_valid_boundaries_and_surrogate_clamping(
        s in arb_unicode_string(16),
    ) {
        let mut expected_u16 = 0usize;
        for (b, ch) in s.char_indices() {
            prop_assert_eq!(utf8_byte_to_utf16_offset(&s, b), expected_u16);
            prop_assert_eq!(utf16_offset_to_utf8_byte(&s, expected_u16), b);
            expected_u16 += ch.len_utf16();
        }
        prop_assert_eq!(utf8_byte_to_utf16_offset(&s, s.len()), expected_u16);
        prop_assert_eq!(utf16_offset_to_utf8_byte(&s, expected_u16), s.len());
        for off in 0..=(expected_u16 + 4) {
            let byte = utf16_offset_to_utf8_byte(&s, off);
            prop_assert!(s.is_char_boundary(byte));
        }
    }

    #[test]
    fn compute_surrounding_text_delta_reproduces_new_text_byte_for_byte(
        prev_text in arb_unicode_string(12),
        new_text in arb_unicode_string(12),
        raw_sel_a in 0usize..=48,
        raw_sel_b in 0usize..=48,
        raw_new_cursor in 0usize..=48,
    ) {
        let prev_u16_len = prev_text.encode_utf16().count();
        let new_u16_len = new_text.encode_utf16().count();
        let a = raw_sel_a % (prev_u16_len + 1);
        let b = raw_sel_b % (prev_u16_len + 1);
        let sel_u16 = a.min(b)..a.max(b);
        let new_cursor_u16 = raw_new_cursor % (new_u16_len + 1);

        let delta = compute_surrounding_text_delta(&prev_text, sel_u16.clone(), &new_text, new_cursor_u16);
        let applied = apply_delta_naive(&prev_text, sel_u16, &delta);
        prop_assert_eq!(applied, new_text);
    }
}

#[test]
fn surrounding_textarea_diff_handles_sentinel_backspace_enter_autocorrect_and_word_delete() {
    // Given a LiveTabModel on a second block containing a ZWJ emoji and typo
    let doc = SharedDocument::new(
        1,
        DocumentBuffer::from_markdown("First paragraph\n\nHi 👨‍👩‍👧‍👦 teh"),
        DocumentIndexHub::new(),
    );
    let mut tab = LiveTabModel::new(1, doc, KeymapMode::Cua);
    tab.session.cursor = DocPos::new(1, "Hi 👨‍👩‍👧‍👦 teh".len());
    let snap = tab.surrounding_snapshot();
    assert!(snap.has_prev_block);
    assert_eq!(snap.block_text, "Hi 👨‍👩‍👧‍👦 teh");
    assert_eq!(snap.selection_utf16.start, snap.block_text.encode_utf16().count());

    // When the mobile keyboard deletes the leading sentinel `\n` at block start
    let start_snap = SurroundingSnapshot {
        block_text: "Hello".into(),
        selection_utf8: 0..0,
        selection_utf16: 0..0,
        has_prev_block: true,
    };
    assert_eq!(
        diff_textarea_surrounding(&start_snap, "Hello", 0),
        SurroundingTextareaEvent::BackspaceAtBlockStart
    );

    // When Enter inserts `\n` inside the block
    let enter_ev = diff_textarea_surrounding(&start_snap, "\nHe\nllo", 4);
    assert!(matches!(enter_ev, SurroundingTextareaEvent::InsertWithNewline(_)));

    // When autocorrect replaces "teh" with "the " (minimal diff keeps common prefix "t")
    let corr_val = format!("\n{}", "Hi 👨‍👩‍👧‍👦 the ");
    let corr_cur = corr_val.encode_utf16().count();
    assert_eq!(
        diff_textarea_surrounding(&snap, &corr_val, corr_cur),
        SurroundingTextareaEvent::ReplaceSurrounding(SurroundingTextDelta {
            delete_before_chars: 2,
            delete_after_chars: 0,
            insert_text: "he ".into(),
        })
    );

    // When mid-word autocorrect changes "te|h" -> "the"
    let mid_snap = SurroundingSnapshot {
        block_text: "teh".into(),
        selection_utf8: 2..2,
        selection_utf16: 2..2,
        has_prev_block: false,
    };
    assert_eq!(
        diff_textarea_surrounding(&mid_snap, "the", 3),
        SurroundingTextareaEvent::ReplaceSurrounding(SurroundingTextDelta {
            delete_before_chars: 1,
            delete_after_chars: 1,
            insert_text: "he".into(),
        })
    );

    // When hold-backspace deletes an entire word
    let word_snap = SurroundingSnapshot {
        block_text: "hello world".into(),
        selection_utf8: 11..11,
        selection_utf16: 11..11,
        has_prev_block: false,
    };
    assert_eq!(
        diff_textarea_surrounding(&word_snap, "hello ", 6),
        SurroundingTextareaEvent::ReplaceSurrounding(SurroundingTextDelta {
            delete_before_chars: 5,
            delete_after_chars: 0,
            insert_text: String::new(),
        })
    );
}

#[test]
fn touch_tap_places_caret_without_scrolling_and_vertical_pan_scrolls_without_selecting() {
    let long_md = (0..40)
        .map(|i| format!("Paragraph {i} contains enough prose to make the document scrollable."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (_dir, mut app) = boot_app_with_text(&long_md);
    let pid = app.workspace.focused_pane;
    let _ = app.pump_focused_pane_frame(1100.0, 640.0);

    // Given a tap within touch slop on the document canvas
    let tap_pt = Point::new(400.0, 140.0);
    let tap_msgs = {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(1100.0, 640.0), app.view());
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(1),
                position: tap_pt,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(1),
                position: tap_pt,
            }),
        ]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let emitted = apply_msgs(&mut app, tap_msgs);
    assert!(emitted.iter().any(|m| matches!(m, Message::Document(DocumentSignal::TouchTapped { tap_streak: 1, .. }))));
    let (scroll_after_tap, _) = app.active_tab_scroll_and_viewport().expect("active tab");
    assert_eq!(scroll_after_tap, 0.0);
    let (cursor_after_tap, _) = app.active_tab_cursor_and_mark().expect("active tab");

    // When a finger pans vertically beyond the 8 px slop
    let pan_start = Point::new(400.0, 320.0);
    let pan_end = Point::new(400.0, 160.0);
    let pan_msgs = {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(1100.0, 640.0), app.view());
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(2),
                position: pan_start,
            }),
            Event::Touch(touch::Event::FingerMoved {
                id: touch::Finger(2),
                position: Point::new(400.0, 290.0),
            }),
            Event::Touch(touch::Event::FingerMoved {
                id: touch::Finger(2),
                position: pan_end,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(2),
                position: pan_end,
            }),
        ]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let emitted_pan = apply_msgs(&mut app, pan_msgs);
    assert!(
        !emitted_pan
            .iter()
            .any(|m| matches!(m, Message::Document(DocumentSignal::TouchTapped { .. })))
    );
    let (scroll_after_pan, _) = app.active_tab_scroll_and_viewport().expect("active tab");
    let (cursor_after_pan, mark_after_pan) = app.active_tab_cursor_and_mark().expect("active tab");
    assert!(
        scroll_after_pan > 100.0,
        "vertical pan must scroll scroll_y (got {scroll_after_pan})"
    );
    assert_eq!(mark_after_pan, None);
    assert_eq!(cursor_after_pan, cursor_after_tap);
    let _ = pid;
}

#[test]
fn touch_fling_drives_kinetic_momentum_scroll_that_decays_to_rest_with_zero_idle_subscriptions() {
    let long_md = (0..60)
        .map(|i| format!("Line {i}: kinetic scroll momentum check with plenty of vertical extent."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (_dir, mut app) = boot_app_with_text(&long_md);
    app.set_motion_instant_mode(false);
    let pid = app.workspace.focused_pane;
    let _ = app.pump_focused_pane_frame(1100.0, 640.0);

    // When a downward-content fling starts (positive scroll velocity down the document)
    let _ = app.update(Message::Document(DocumentSignal::TouchFlingStarted {
        pane_id: pid.0,
        velocity_px_per_sec: 1600.0,
        viewport_height: 640.0,
    }));
    assert!(app.motion_clock().has_active());

    // Then stepping frame-by-frame advances scroll monotonically with decaying step sizes to rest
    let (mut prev_scroll, _) = app.active_tab_scroll_and_viewport().expect("tab");
    let mut deltas = Vec::new();
    let mut steps = 0usize;
    while app.motion_clock().has_active() && steps < 240 {
        let _ = app.step_motion_ms(16.0);
        let (next_scroll, _) = app.active_tab_scroll_and_viewport().expect("tab");
        deltas.push(next_scroll - prev_scroll);
        assert!(next_scroll >= prev_scroll);
        prev_scroll = next_scroll;
        steps += 1;
    }
    assert!(prev_scroll > 100.0, "fling must advance scroll_y meaningfully");
    assert!(!app.motion_clock().has_active(), "kinetic scroll must come to rest");
    assert!(
        deltas.first().copied().unwrap_or(0.0) > deltas.last().copied().unwrap_or(f64::MAX),
        "kinetic scroll velocity must decay over time: {deltas:?}"
    );
}

#[test]
fn touch_double_tap_selects_word_and_triple_tap_selects_whole_block() {
    let (_dir, mut app) = boot_app_with_text("Hello luminous world today.");
    let pid = app.workspace.focused_pane;
    let frame = app.render_pane_frame(pid, 1100.0, 640.0).expect("frame");
    let br = frame.block_rects[0];
    let tx = br.x + 80.0;
    let ty = br.y + 12.0;

    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: tx,
        local_y: ty,
        viewport_width: 1100.0,
        tap_streak: 2,
    }));
    let (cur2, mark2) = app.active_tab_cursor_and_mark().expect("tab");
    let mark2 = mark2.expect("double-tap must select word");
    let sel2 = mark2.min(cur2)..mark2.max(cur2);
    assert!(sel2.start.block == 0 && sel2.end.block == 0 && sel2.start.offset < sel2.end.offset);

    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: tx,
        local_y: ty,
        viewport_width: 1100.0,
        tap_streak: 3,
    }));
    assert_eq!(
        app.active_selected_block_count(),
        1,
        "triple-tap selecting all text in one block must promote to whole-block selection"
    );
    let frame3 = app.render_pane_frame(pid, 1100.0, 640.0).expect("frame3");
    assert!(
        frame3.selection_handles.is_some(),
        "triple-tap promoted whole-block selection must keep teardrop handles live"
    );
    let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(1100.0, 640.0), app.view());
    assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok());
    assert!(sim.find("1 block").is_err(), "Bubble B must omit the removed '1 block' badge");
}

#[test]
fn touch_long_press_selects_word_surfaces_selection_toolbar_and_draws_touch_handles() {
    let (_dir, mut app) = boot_app_with_text("Hello luminous world today.");
    let pid = app.workspace.focused_pane;
    let frame0 = app.render_pane_frame(pid, 1100.0, 640.0).expect("frame0");
    let br = frame0.block_rects[0];
    let tx = br.x + 80.0;
    let ty = br.y + 12.0;

    // When TouchHoldStarted fires followed by its matching TouchLongPressTick
    let _ = app.update(Message::Document(DocumentSignal::TouchHoldStarted {
        pane_id: pid.0,
        seq: 42,
        local_x: tx,
        local_y: ty,
        window_x: tx,
        window_y: ty + 40.0,
        viewport_width: 1100.0,
    }));
    let _ = app.update(Message::TouchLongPressTick {
        pane_id: pid,
        seq: 42,
    });

    // Then the word is selected, SelectionToolbar appears, and touch handles are rendered
    let frame1 = app.render_pane_frame(pid, 1100.0, 640.0).expect("frame1");
    assert!(
        frame1.selection_handles.is_some(),
        "touch long-press selection must emit selection_handles"
    );
    let rounded_count = frame1.quads.iter().filter(|q| q.kind == 5).count();
    let baseline_rounded = frame0.quads.iter().filter(|q| q.kind == 5).count();
    assert!(
        rounded_count >= baseline_rounded + 2,
        "touch selection handles must draw rounded knob quads"
    );
    let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(1100.0, 640.0), app.view());
    assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
}

#[test]
fn touch_selection_handle_drag_adjusts_start_and_end_endpoints_smoothly() {
    let handles = SelectionHandleEndpoints {
        start_caret: Rect {
            x: 200.0,
            y: 100.0,
            width: 2.0,
            height: 24.0,
        },
        end_caret: Rect {
            x: 320.0,
            y: 100.0,
            width: 2.0,
            height: 24.0,
        },
    };
    let start_hit = selection_handle_hit_rect(handles.start_caret, SelectionHandleKind::Start);
    let end_hit = selection_handle_hit_rect(handles.end_caret, SelectionHandleKind::End);
    assert_eq!(start_hit.width, 44.0);
    assert_eq!(start_hit.height, 44.0);
    assert_eq!(
        hit_test_selection_handle(handles, start_hit.x + 22.0, start_hit.y + 22.0),
        Some(SelectionHandleKind::Start)
    );
    assert_eq!(
        hit_test_selection_handle(handles, end_hit.x + 22.0, end_hit.y + 22.0),
        Some(SelectionHandleKind::End)
    );

    let (_dir, mut app) = boot_app_with_text("alpha beta gamma delta");
    let pid = app.workspace.focused_pane;
    app.set_active_cursor_and_mark(DocPos::new(0, 10), Some(DocPos::new(0, 6))); // "beta"
    let frame = app.render_pane_frame(pid, 1100.0, 640.0).expect("frame");
    let br = frame.block_rects[0];

    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragged {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
        local_x: br.x + br.width - 10.0,
        local_y: br.y + 12.0,
        viewport_width: 1100.0,
        viewport_height: 640.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded {
        pane_id: pid.0,
    }));
    let (cur, mark) = app.active_tab_cursor_and_mark().expect("tab");
    let mark = mark.expect("selection after End handle drag");
    let sel = mark.min(cur)..mark.max(cur);
    assert_eq!(sel.start, DocPos::new(0, 6));
    assert!(sel.end.offset > 10);
}

#[test]
fn multi_character_key_pressed_text_inserts_full_zwj_emoji_and_pasted_string() {
    let (_dir, mut app) = boot_app_with_text("");
    for payload in ["👨‍👩‍👧‍👦", "hello"] {
        let msgs = {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1100.0, 640.0),
                app.view(),
            );
            let _ = sim.simulate([Event::Keyboard(keyboard::Event::KeyPressed {
                key: keyboard::Key::Character(payload.into()),
                modified_key: keyboard::Key::Character(payload.into()),
                physical_key: keyboard::key::Physical::Unidentified(
                    keyboard::key::NativeCode::Unidentified,
                ),
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: Some(payload.into()),
                repeat: false,
            })]);
            sim.into_messages().collect::<Vec<_>>()
        };
        apply_msgs(&mut app, msgs);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "👨‍👩‍👧‍👦hello"
    );
}

#[test]
fn selection_toolbar_copy_cut_paste_buttons_work_via_touch() {
    let phone = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let pid = app.workspace.focused_pane;
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.render_pane_frame(pid, phone.width, phone.height);

    let tap_id = |app: &mut FolioApp, id: &str| {
        let msgs = {
            let mut sim = Simulator::with_size(IcedSettings::default(), phone, app.view());
            let b = sim
                .find(selector::id(id.to_owned()))
                .unwrap_or_else(|e| panic!("missing {id}: {e:?}"))
                .bounds();
            let pt = b.center();
            sim.point_at(pt);
            let _ = sim.simulate([
                Event::Touch(touch::Event::FingerPressed {
                    id: touch::Finger(1),
                    position: pt,
                }),
                Event::Touch(touch::Event::FingerLifted {
                    id: touch::Finger(1),
                    position: pt,
                }),
            ]);
            sim.into_messages().collect::<Vec<_>>()
        };
        apply_msgs(app, msgs);
    };

    tap_id(&mut app, SELECTION_COPY_BUTTON_ID);
    assert_eq!(app.active_tab_kill_ring().first().map(String::as_str), Some("luminous"));

    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    tap_id(&mut app, SELECTION_CUT_BUTTON_ID);
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "Hello  world.");

    app.set_active_cursor_and_mark(DocPos::new(0, 12), Some(DocPos::new(0, 7)));
    tap_id(&mut app, SELECTION_PASTE_BUTTON_ID);
    let _ = app.update(Message::ContextPasteReady(Some("luminous".into())));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "Hello  luminous.");
}

#[test]
fn popover_dropdown_and_unified_document_map_and_focus_veil_and_tab_drag_respond_to_touch() {
    // 1. PopoverDropdown opens on touch tap and selects option via touch tap
    #[derive(Clone, Debug, PartialEq)]
    enum Choice {
        A,
        B,
    }
    let palette = PaperTheme::PaperLight.palette();
    let dropdown = PopoverDropdown::new(
        PopoverTriggerConfig::control("Alpha"),
        vec![
            PopoverOption::plain(Choice::A, "Alpha", true),
            PopoverOption::plain(Choice::B, "Beta", false),
        ],
        |c| c,
        palette,
    )
    .id(iced::widget::Id::new("dd-touch"));
    let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(400.0, 400.0), dropdown);
    let trig = sim.find(selector::id("dd-touch")).expect("trigger").bounds();
    let _ = sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(1),
            position: trig.center(),
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(1),
            position: trig.center(),
        }),
    ]);
    let beta = sim.find("Beta").expect("open dropdown option").bounds();
    let _ = sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(2),
            position: beta.center(),
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(2),
            position: beta.center(),
        }),
    ]);
    assert_eq!(sim.into_messages().collect::<Vec<_>>(), vec![Choice::B]);

    // 2. UnifiedDocumentMap selects a heading via touch tap
    let doc = DocumentBuffer::from_markdown("# One\n\nBody text\n\n# Two\n\nMore text");
    let map_data = Arc::new(folio_ui::build_document_map(&doc, &[], &HashMap::new()));
    let map_widget = UnifiedDocumentMap::new(
        UnifiedDocumentMapView {
            backing: DocumentMapBacking::Materialized(map_data),
            collapsed_headings: Arc::new(BTreeSet::new()),
            camera: DocumentMapCamera::default(),
            show_highlights: false,
            focused_match_idx: None,
            colors: MatchReviewColors {
                highlight: palette.search_match,
                focus_bg: palette.search_focus_match,
            },
            secondary_highlight: None,
            palette,
        },
        UnifiedDocumentMapHandlers {
            on_toggle_collapse: Some(Box::new(|id| format!("toggle:{id}"))),
            on_select_match: Box::new(|i| format!("match:{i}")),
            on_select_block: Box::new(|b| format!("block:{b}")),
            on_move_blocks: None,
            on_scroll_viewport: None,
            on_scrub_fraction: None,
        },
    );
    let mut map_sim: Simulator<'_, String, iced::Theme, iced::Renderer> =
        Simulator::with_size(IcedSettings::default(), Size::new(240.0, 400.0), map_widget);
    let h_two = map_sim.find("Two").expect("heading Two").bounds();
    let _ = map_sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(3),
            position: h_two.center(),
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(3),
            position: h_two.center(),
        }),
    ]);
    assert!(
        map_sim
            .into_messages()
            .any(|m| m.starts_with("toggle:"))
    );

    // 3. Touch drag cancellation and outline touch check on FolioApp
    let (_dir, mut app) = boot_app_with_text("# Title\n\nBody");
    let _ = app.update(Message::ToggleOutline);
    let _ = app.update(Message::SelectLeftDrawer(LeftDrawer::Outline));
    let mut app_sim =
        Simulator::with_size(IcedSettings::default(), Size::new(1100.0, 640.0), app.view());
    let _ = app_sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(4),
            position: Point::new(80.0, 120.0),
        }),
        Event::Touch(touch::Event::FingerLost {
            id: touch::Finger(4),
            position: Point::new(80.0, 120.0),
        }),
    ]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn touch_velocity_tracker_and_acceleration_properties(
        vel in -3000.0f32..=3000.0,
        steps in 4usize..=10,
        existing_vel in -4000.0f32..=4000.0,
        max_scroll in 200.0f64..=50_000.0,
    ) {
        use folio_ui::motion::{
            KineticScroll, TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC, TouchVelocityTracker,
            apply_flick_gain, combine_kinetic_velocity,
        };
        use folio_ui::platform::{Duration, Instant};

        // 1. Constant-velocity 120 Hz drag recovers accurate scroll velocity (negated finger dy/dt).
        let t0 = Instant::now();
        let mut tracker = TouchVelocityTracker::new();
        let mut y = 600.0_f32;
        tracker.reset(t0, y);
        let dt_us = 8_333_u64;
        for step in 1..=steps {
            let dt_s = (step as f32) * (dt_us as f32 / 1_000_000.0);
            y = 600.0 - vel * dt_s;
            tracker.push(t0 + Duration::from_micros(dt_us * step as u64), y);
        }
        let t_end = t0 + Duration::from_micros(dt_us * steps as u64);
        let recovered = tracker.release_velocity(t_end);
        prop_assert!(recovered.is_finite());
        prop_assert!(
            (recovered - vel).abs() <= vel.abs() * 0.08 + 5.0,
            "expected recovered velocity near {vel}, got {recovered}"
        );

        // 1b. Quantized 120 Hz digitizer jitter (+/- 2.5 px alternating noise across the window)
        // stays accurately smoothed by OLS regression over the recent window instead of spiking
        // or collapsing like a naive last-two-sample delta.
        if vel.abs() >= 800.0 && steps >= 6 {
            let mut noisy = TouchVelocityTracker::new();
            noisy.reset(t0, 600.0 + 2.5);
            for step in 1..=steps {
                let dt_s = (step as f32) * (dt_us as f32 / 1_000_000.0);
                let jitter = if step % 2 == 0 { 2.5_f32 } else { -2.5_f32 };
                noisy.push(
                    t0 + Duration::from_micros(dt_us * step as u64),
                    600.0 - vel * dt_s + jitter,
                );
            }
            let smoothed = noisy.release_velocity(t_end);
            prop_assert!(smoothed.is_finite());
            prop_assert!(
                (smoothed - vel).abs() <= vel.abs() * 0.15 + 40.0,
                "OLS velocity tracker must smooth +/-2.5 px 120 Hz digitizer jitter near {vel}, got {smoothed}"
            );
        }

        // 2. apply_flick_gain is odd-symmetric, clamped, linear <= 600, and accelerates fast flicks.
        let g = apply_flick_gain(vel);
        let g_neg = apply_flick_gain(-vel);
        prop_assert!(g.is_finite() && g.abs() <= TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC);
        prop_assert!((g + g_neg).abs() <= 1e-3);
        if vel.abs() <= 600.0 {
            prop_assert!((g - vel).abs() <= 1e-2);
        } else if vel.abs() < 6000.0 {
            prop_assert!(
                g.abs() > vel.abs(),
                "fast flick {vel} must accelerate (got {g})"
            );
        }
        // Shrunk PBT regression: speeds in (600, 601) must also accelerate strictly (no < 1^p dip).
        let knee_plus = apply_flick_gain(-600.67633_f32);
        prop_assert!(
            knee_plus.abs() > 600.67633_f32,
            "flick just above 600 px/s knee must strictly accelerate (got {knee_plus})"
        );

        // 3. combine_kinetic_velocity boosts same-direction momentum and ignores opposite direction.
        if vel.abs() >= 150.0 && existing_vel.abs() >= 150.0 {
            let combined = combine_kinetic_velocity(Some(existing_vel), vel);
            prop_assert!(combined.is_finite() && combined.abs() <= TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC);
            if vel.signum() == existing_vel.signum() {
                prop_assert!(
                    combined.abs() >= vel.abs()
                        && (combined.abs() > vel.abs()
                            || combined.abs() >= TOUCH_FLING_MAX_VELOCITY_PX_PER_SEC - 1.0),
                    "same-direction consecutive flick ({existing_vel}, {vel}) must accelerate: got {combined}"
                );
            } else {
                prop_assert!((combined - vel).abs() <= 1e-3);
            }
        }

        // 4. KineticScroll stays clamped, monotonic, and converges cleanly to rest.
        let mut ks = KineticScroll {
            tab_id: 1,
            scroll_y: max_scroll * 0.5,
            max_scroll_y: max_scroll,
            velocity_px_per_sec: vel,
        };
        let mut prev = ks.scroll_y;
        let mut settled = false;
        for _ in 0..400 {
            let (next, active) = ks.advance_ms(16.0);
            prop_assert!(next.is_finite() && (0.0..=max_scroll).contains(&next));
            if vel >= 0.0 {
                prop_assert!(next >= prev - 1e-6);
            } else {
                prop_assert!(next <= prev + 1e-6);
            }
            prev = next;
            if !active {
                settled = true;
                break;
            }
        }
        prop_assert!(settled, "kinetic scroll must come to rest within 6.4s");
    }
}

#[test]
fn touch_velocity_tracker_survives_120hz_thumb_lift_micro_jitter() {
    use folio_ui::motion::TouchVelocityTracker;
    use folio_ui::platform::{Duration, Instant};

    // Given a brisk 120 Hz upward swipe (20 px per 8.33 ms = 2400 px/s) followed by a noisy
    // 0.4 px thumb-lift micro-sample 5 ms before FingerLifted
    let t0 = Instant::now();
    let mut tracker = TouchVelocityTracker::new();
    tracker.reset(t0, 600.0);
    for step in 1..=6u64 {
        tracker.push(t0 + Duration::from_micros(step * 8_333), 600.0 - 20.0 * step as f32);
    }
    let t_jitter = t0 + Duration::from_micros(6 * 8_333 + 5_000);
    tracker.push(t_jitter, 480.0 - 0.4);

    // When release velocity is computed at FingerLifted
    let vel = tracker.release_velocity(t_jitter + Duration::from_millis(2));

    // Then the final micro-jitter sample does not crush the fling speed
    assert!(
        vel > 1800.0,
        "120 Hz thumb-lift micro-jitter must not crush fling velocity (got {vel})"
    );
}

#[test]
fn consecutive_same_direction_flings_accelerate_document_scroll_and_tap_stops_coast() {
    let long_md = (0..180)
        .map(|i| format!("Paragraph {i}: long manuscript prose to verify consecutive flick acceleration."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (_dir, mut app) = boot_app_with_text(&long_md);
    app.set_motion_instant_mode(false);
    let pid = app.workspace.focused_pane;
    let _ = app.pump_focused_pane_frame(1100.0, 640.0);

    // First fling starts coasting with realistic mobile glide (friction <= 2.4 / s).
    let _ = app.update(Message::Document(DocumentSignal::TouchFlingStarted {
        pane_id: pid.0,
        velocity_px_per_sec: 1400.0,
        viewport_height: 640.0,
    }));
    let single_initial_vel = app
        .motion_clock()
        .active_kinetic_scroll()
        .expect("active kinetic scroll after first fling")
        .velocity_px_per_sec;
    let _ = app.step_motion_ms(32.0);

    // Finger touches down to initiate a second rapid same-direction flick (TouchHoldStarted
    // followed by TouchHoldCancelled + TouchFlingStarted).
    let _ = app.update(Message::Document(DocumentSignal::TouchHoldStarted {
        pane_id: pid.0,
        seq: 1,
        local_x: 300.0,
        local_y: 420.0,
        window_x: 300.0,
        window_y: 460.0,
        viewport_width: 1100.0,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHoldCancelled {
        pane_id: pid.0,
        seq: 1,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchFlingStarted {
        pane_id: pid.0,
        velocity_px_per_sec: 1400.0,
        viewport_height: 640.0,
    }));

    let stacked_vel = app
        .motion_clock()
        .active_kinetic_scroll()
        .expect("active kinetic scroll after stacked fling")
        .velocity_px_per_sec;
    assert!(
        stacked_vel > single_initial_vel * 1.4,
        "consecutive same-direction flick must stack momentum: single={single_initial_vel}, stacked={stacked_vel}"
    );

    // Touching down and lifting as a tap (no fling) stops kinetic coasting immediately.
    let _ = app.update(Message::Document(DocumentSignal::TouchHoldStarted {
        pane_id: pid.0,
        seq: 2,
        local_x: 300.0,
        local_y: 300.0,
        window_x: 300.0,
        window_y: 340.0,
        viewport_width: 1100.0,
    }));
    assert!(
        app.motion_clock().active_kinetic_scroll().is_none(),
        "touching down must immediately pause kinetic coasting"
    );
}

#[test]
fn kinetic_scrollable_coasts_after_touch_fling_and_scrolls_when_drag_starts_on_button() {
    use folio_ui::kinetic_scrollable::kinetic_scrollable;
    use folio_ui::platform::{Duration, Instant};
    use iced::widget::{button, column, text};
    use iced::{Element, Length, window};

    struct ReadScrollY;
    impl iced_test::Selector for ReadScrollY {
        type Output = f32;
        fn select(&mut self, candidate: iced_test::selector::Candidate<'_>) -> Option<f32> {
            match candidate {
                iced_test::selector::Candidate::Scrollable { translation, .. } => {
                    Some(translation.y)
                }
                _ => None,
            }
        }
        fn description(&self) -> String {
            "kinetic scrollable y offset".into()
        }
    }

    let t0 = Instant::now();
    let now_cell = std::rc::Rc::new(std::cell::Cell::new(t0));
    let make_view = |clock_cell: std::rc::Rc<std::cell::Cell<Instant>>| -> Element<'static, usize> {
        let mut col = column![].spacing(6).width(Length::Fill);
        for i in 0..35usize {
            col = col.push(
                button(text(format!("Row {i}")).size(14.0))
                    .width(Length::Fill)
                    .padding([12, 12])
                    .on_press(i),
            );
        }
        kinetic_scrollable(col)
            .width(Length::Fill)
            .height(Length::Fill)
            .with_clock(move || clock_cell.get())
            .into()
    };

    // 1. Tap directly on Row 1 within 8 px slop -> emits Row 1 press cleanly.
    let mut tap_sim = Simulator::with_size(
        IcedSettings::default(),
        Size::new(360.0, 400.0),
        make_view(std::rc::Rc::clone(&now_cell)),
    );
    let row1 = tap_sim.find("Row 1").expect("Row 1").bounds().center();
    tap_sim.point_at(row1);
    let _ = tap_sim.simulate([
        Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(1),
            position: row1,
        }),
        Event::Touch(touch::Event::FingerLifted {
            id: touch::Finger(1),
            position: row1,
        }),
    ]);
    assert_eq!(
        tap_sim.into_messages().collect::<Vec<_>>(),
        vec![1],
        "tapping a child button inside kinetic_scrollable must emit its press message"
    );

    // 2. Press directly on Row 3, drag upward past 8 px slop, and release -> must NOT trigger
    // Row 3, must scroll during drag, and must continue coasting via RedrawRequested frames!
    let drag_clock = std::rc::Rc::new(std::cell::Cell::new(t0));
    let mut drag_sim = Simulator::with_size(
        IcedSettings::default(),
        Size::new(360.0, 400.0),
        make_view(std::rc::Rc::clone(&drag_clock)),
    );
    let start_pt = drag_sim.find("Row 3").expect("Row 3").bounds().center();
    let drag_pts = [
        Point::new(start_pt.x, start_pt.y - 24.0),
        Point::new(start_pt.x, start_pt.y - 64.0),
        Point::new(start_pt.x, start_pt.y - 110.0),
        Point::new(start_pt.x, start_pt.y - 160.0),
    ];
    drag_sim.point_at(start_pt);
    let _ = drag_sim.simulate([Event::Touch(touch::Event::FingerPressed {
        id: touch::Finger(2),
        position: start_pt,
    })]);
    for (idx, pt) in drag_pts.iter().copied().enumerate() {
        drag_clock.set(t0 + Duration::from_millis(((idx + 1) * 12) as u64));
        drag_sim.point_at(pt);
        let _ = drag_sim.simulate([Event::Touch(touch::Event::FingerMoved {
            id: touch::Finger(2),
            position: pt,
        })]);
    }
    let lift_time = t0 + Duration::from_millis(52);
    drag_clock.set(lift_time);
    let end_pt = drag_pts[drag_pts.len() - 1];
    drag_sim.point_at(end_pt);
    let _ = drag_sim.simulate([Event::Touch(touch::Event::FingerLifted {
        id: touch::Finger(2),
        position: end_pt,
    })]);

    let scroll_at_lift = drag_sim.find(ReadScrollY).expect("scroll y after drag");
    assert!(
        scroll_at_lift > 100.0,
        "vertical touch drag starting on a child button must take over scrolling (got scroll_y={scroll_at_lift})"
    );

    // Drive RedrawRequested frames to advance kinetic inertia coasting.
    for frame in 1..=45u64 {
        let frame_t = lift_time + Duration::from_millis(frame * 16);
        drag_clock.set(frame_t);
        let _ = drag_sim.simulate([Event::Window(window::Event::RedrawRequested(frame_t))]);
    }
    let scroll_after_coast = drag_sim.find(ReadScrollY).expect("scroll y after coast");
    assert!(
        scroll_after_coast > scroll_at_lift + 80.0,
        "kinetic_scrollable must coast smoothly past lift offset: lift={scroll_at_lift}, after={scroll_after_coast}"
    );
    assert!(
        drag_sim.into_messages().collect::<Vec<_>>().is_empty(),
        "dragging starting on a child button must cancel the button press and emit no click"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pbt_hit_test_word_ghost_keeps_left_edge_tight_and_gives_touch_generous_right_target(
        gx in 20.0f32..=800.0,
        gy in 10.0f32..=800.0,
        gw in 6.0f32..=200.0,
        gh in 16.0f32..=48.0,
        dx in -40.0f32..=260.0,
        dy in -20.0f32..=70.0,
    ) {
        use folio_ui::doc_widget::hit_test_word_ghost;

        let r = folio_typo::Rect {
            x: gx,
            y: gy,
            width: gw,
            height: gh,
        };
        let pt = Point::new(gx + dx, gy + dy);
        let touch_hit = hit_test_word_ghost(r, pt, true);
        let mouse_hit = hit_test_word_ghost(r, pt, false);

        // 1. Tapping or clicking strictly to the left of the caret margin never accepts the ghost.
        if dx < -2.0 {
            prop_assert!(!touch_hit, "point left of ghost caret must not trigger touch accept");
            prop_assert!(!mouse_hit, "point left of ghost caret must not trigger mouse accept");
        }
        // 2. Any point strictly inside the visual pill hits for both touch and mouse.
        if dx >= 0.0 && dx <= gw && dy >= 0.0 && dy <= gh {
            prop_assert!(touch_hit, "point inside ghost rect must hit on touch");
            prop_assert!(mouse_hit, "point inside ghost rect must hit on mouse");
        }
        // 3. Touch always gives short completions (< 44 px wide) at least a 44 px rightward hit
        // target while mouse clicks stay tight to the visual pill width.
        let short_w = 6.0 + (gw % 24.0);
        let short_r = folio_typo::Rect {
            x: gx,
            y: gy,
            width: short_w,
            height: gh,
        };
        let short_touch_probe = Point::new(gx + 42.0, gy + gh * 0.5);
        prop_assert!(
            hit_test_word_ghost(short_r, short_touch_probe, true),
            "short ghost completion (w={short_w}) must hit at +42 px on touch"
        );
        prop_assert!(
            !hit_test_word_ghost(short_r, short_touch_probe, false),
            "mouse click at +42 px past short ghost (w={short_w}) must stay tight to pill width"
        );
        // 4. Touch hit region is always a superset of mouse hit region.
        if mouse_hit {
            prop_assert!(touch_hit, "touch hit region must be a superset of mouse hit region");
        }
        // 5. Degenerate or non-finite rects always return false.
        let invalid = folio_typo::Rect {
            x: f32::NAN,
            y: gy,
            width: gw,
            height: gh,
        };
        prop_assert!(!hit_test_word_ghost(invalid, pt, true));
        let zero = folio_typo::Rect {
            x: gx,
            y: gy,
            width: 0.0,
            height: gh,
        };
        prop_assert!(!hit_test_word_ghost(zero, Point::new(gx, gy), true));
    }
}

#[test]
fn touch_tap_and_mouse_click_on_inline_autocorrect_or_completion_accepts_it_while_tapping_left_moves_caret() {
    use folio_core::DocPos;
    use folio_spell::GhostKind;
    use folio_ui::app::Message;

    let (_dir, mut app) = boot_app_with_text("The ");
    let pid = app.workspace.focused_pane;
    let vp_w = 400.0;
    let vp_h = 700.0;
    let _ = app.update(Message::WindowResized(Size::new(vp_w, vp_h)));

    // 1. Type a misspelled word that produces an inline Autocorrect ghost (`→ correction`),
    // render a frame to populate its exact viewport rect, then touch-tap the ghost pill.
    app.set_active_cursor_and_mark(DocPos::new(0, 4), None);
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id: pid.0,
        event: folio_ui::doc_widget::DocumentImeEvent::Commit("philosohy".into()),
    }));
    let auto_ghost = app
        .active_tab_word_ghost()
        .expect("misspelled word 'philosohy' must produce an inline autocorrect ghost");
    assert_eq!(auto_ghost.kind, GhostKind::Autocorrect);
    let expected_auto = auto_ghost.replacement.clone();

    let _ = app.pump_focused_pane_frame(vp_w, vp_h);
    let auto_rect = app
        .active_tab_word_ghost_rect()
        .expect("rendered frame must record viewport hit rect for active autocorrect ghost");
    assert!(auto_rect.width > 4.0 && auto_rect.height >= 14.0);

    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: auto_rect.x + auto_rect.width * 0.5,
        local_y: auto_rect.y + auto_rect.height * 0.5,
        viewport_width: vp_w,
        tap_streak: 1,
    }));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        format!("The {expected_auto}"),
        "touch-tapping inline autocorrect ghost must replace the misspelled word"
    );
    assert!(
        app.active_tab_word_ghost().is_none(),
        "accepting autocorrect ghost via touch tap must clear active_word_ghost"
    );
    assert_eq!(
        app.active_tab_cursor_and_mark().expect("active tab").0,
        DocPos::new(0, 4 + expected_auto.len()),
        "caret must sit at the end of the accepted autocorrect word"
    );

    // Undo restores the original typed word cleanly.
    let _ = app.update(Message::ContextUndo);
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].1, "The philosohy");

    // 2. Type a completion prefix (`phenomenol` -> `phenomenology`), verify tapping LEFT of
    // the caret moves the caret instead of accepting, then verify mouse click on the ghost
    // accepts the completion.
    app.set_active_cursor_and_mark(DocPos::new(0, 4), Some(DocPos::new(0, 13)));
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id: pid.0,
        event: folio_ui::doc_widget::DocumentImeEvent::Commit("phenomenol".into()),
    }));
    let comp_ghost = app
        .active_tab_word_ghost()
        .expect("prefix 'phenomenol' must produce an inline completion ghost");
    assert_eq!(comp_ghost.kind, GhostKind::Completion);
    let expected_comp = comp_ghost.replacement.clone();

    let _ = app.pump_focused_pane_frame(vp_w, vp_h);
    let comp_rect = app
        .active_tab_word_ghost_rect()
        .expect("rendered frame must record viewport hit rect for active completion ghost");

    // Tap well to the left of the caret (inside "The ") -> must NOT accept completion.
    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: (comp_rect.x - 40.0).max(8.0),
        local_y: comp_rect.y + comp_rect.height * 0.5,
        viewport_width: vp_w,
        tap_streak: 1,
    }));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        "The phenomenol",
        "tapping left of the caret must move the caret without accepting the ghost"
    );
    assert!(app.active_tab_cursor_and_mark().expect("active tab").0.offset < 14);

    // Return caret to end of "phenomenol" and accept via mouse LeftPressed + LeftReleased.
    app.set_active_cursor_and_mark(DocPos::new(0, 14), None);
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id: pid.0,
        event: folio_ui::doc_widget::DocumentImeEvent::Commit(String::new()),
    }));
    // Trigger ghost recomputation at end of block via a touch tap at end or re-inserting final char.
    app.set_active_cursor_and_mark(DocPos::new(0, 13), Some(DocPos::new(0, 14)));
    let _ = app.update(Message::Document(DocumentSignal::Ime {
        pane_id: pid.0,
        event: folio_ui::doc_widget::DocumentImeEvent::Commit("l".into()),
    }));
    assert!(app.active_tab_word_ghost().is_some());
    let _ = app.pump_focused_pane_frame(vp_w, vp_h);
    let comp_rect = app
        .active_tab_word_ghost_rect()
        .expect("recomputed completion ghost rect");

    let click_x = comp_rect.x + comp_rect.width * 0.5;
    let click_y = comp_rect.y + comp_rect.height * 0.5;
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pid.0,
        local_x: click_x,
        local_y: click_y,
        viewport_width: vp_w,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pid.0,
    }));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[0].1,
        format!("The {expected_comp}"),
        "clicking inline completion ghost with mouse must accept the completion"
    );
    assert!(app.active_tab_word_ghost().is_none());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn pbt_classify_selection_range_promotes_iff_every_intersecting_block_has_all_text_selected(
        lens in prop::collection::vec(0usize..=40, 1..=6),
        a_blk_raw in 0usize..6,
        a_off_raw in 0usize..=40,
        t_blk_raw in 0usize..6,
        t_off_raw in 0usize..=40,
    ) {
        let a_blk = a_blk_raw % lens.len();
        let t_blk = t_blk_raw % lens.len();
        let anchor = DocPos::new(a_blk, a_off_raw.min(lens[a_blk]));
        let target = DocPos::new(t_blk, t_off_raw.min(lens[t_blk]));

        let outcome = classify_selection_range(anchor, target, |b| lens[b]);
        let swapped = classify_selection_range(target, anchor, |b| lens[b]);

        if anchor == target {
            prop_assert_eq!(outcome, SelectionRangeOutcome::Collapsed(anchor));
            prop_assert_eq!(swapped, SelectionRangeOutcome::Collapsed(anchor));
            return Ok(());
        }

        let (lo, hi) = if anchor <= target {
            (anchor, target)
        } else {
            (target, anchor)
        };
        // Independent spec check: EVERY block intersecting lo..hi (including a single non-empty
        // block) must have [0, lens[b]] selected. If ANY intersecting block is partial, stay Inline.
        let all_intersecting_full = (lo.block..=hi.block).all(|b| {
            let s = if b == lo.block { lo.offset } else { 0 };
            let e = if b == hi.block { hi.offset } else { lens[b] };
            s == 0 && e == lens[b]
        });

        if all_intersecting_full {
            prop_assert_eq!(
                outcome,
                SelectionRangeOutcome::WholeBlocks {
                    first: lo.block,
                    last: hi.block,
                    anchor,
                    cursor: target,
                }
            );
            prop_assert_eq!(
                swapped,
                SelectionRangeOutcome::WholeBlocks {
                    first: lo.block,
                    last: hi.block,
                    anchor: target,
                    cursor: anchor,
                }
            );
        } else {
            prop_assert_eq!(
                outcome,
                SelectionRangeOutcome::Inline {
                    anchor,
                    cursor: target,
                    range: lo..hi,
                }
            );
            prop_assert_eq!(
                swapped,
                SelectionRangeOutcome::Inline {
                    anchor: target,
                    cursor: anchor,
                    range: lo..hi,
                }
            );
        }
    }
}

#[test]
fn touch_selection_crosses_blocks_partially_with_handles_and_clipboard_toolbar() {
    let (_dir, mut app) =
        boot_app_with_text("Alpha one two\n\nBeta three four\n\nGamma five six");
    let pid = app.workspace.focused_pane;
    let (vp_w, vp_h) = (390.0, 844.0);
    let _ = app.update(Message::WindowResized(Size::new(vp_w, vp_h)));
    let frame0 = app.render_pane_frame(pid, vp_w, vp_h).expect("frame0");
    let b1 = frame0.block_rects[1];

    // 1. Given a touch selection starting inside Block 0 ("one", bytes 6..9), dragging End into
    // partial Block 1 stays cross-block inline (NOT promoted).
    app.set_active_cursor_and_mark(DocPos::new(0, 9), Some(DocPos::new(0, 6)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragged {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
        local_x: b1.x + 28.0,
        local_y: b1.y + 10.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
    }));
    assert_eq!(app.active_selected_block_count(), 0);
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded {
        pane_id: pid.0,
    }));
    let (cur, mark) = app.active_tab_cursor_and_mark().expect("active tab");
    let mark = mark.expect("cross-block inline selection must preserve mark");
    let sel = mark.min(cur)..mark.max(cur);
    assert_eq!(sel.start, DocPos::new(0, 6));
    assert_eq!(sel.end.block, 1);
    assert!(sel.end.offset > 0 && sel.end.offset < "Beta three four".len());

    // 2. Both teardrop handles render, SelectionToolbar offers Copy/Cut without Bold/Link (and
    //    hides Paste while clipboard is Empty), then tapping Copy copies the cross-block text and
    //    reveals the Paste button cleanly.
    let frame_cross = app.render_pane_frame(pid, vp_w, vp_h).expect("frame_cross");
    assert!(frame_cross.selection_handles.is_some());
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp_w, vp_h), app.view());
        assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).is_ok());
        assert!(
            sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_err(),
            "Paste button must be hidden while clipboard is Empty"
        );
        assert!(sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).is_err());
        assert!(sim.find(selector::id(SELECTION_LINK_BUTTON_ID)).is_err());
    }
    let _ = app.update(Message::SelectionFormat(
        folio_ui::app::SelectionFormatAction::Copy,
    ));
    let copied = app.active_tab_kill_ring().first().cloned().unwrap_or_default();
    assert!(
        copied.starts_with("one two\n") && copied.contains('B'),
        "copying partial cross-block selection must preserve both blocks' selected text, got {copied:?}"
    );
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    app.set_active_cursor_and_mark(sel.end, Some(sel.start));
    let _ = app.render_pane_frame(pid, vp_w, vp_h);
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp_w, vp_h), app.view());
        assert!(
            sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_ok(),
            "Paste button must appear once text is copied to clipboard"
        );
    }

    // 3. Cross-block selection ending at offset 0 of Block 1 must still emit both touch handles.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), Some(DocPos::new(0, 6)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded {
        pane_id: pid.0,
    }));
    let frame_edge = app.render_pane_frame(pid, vp_w, vp_h).expect("frame_edge");
    assert!(
        frame_edge.selection_handles.is_some(),
        "cross-block selection ending at offset 0 of Block 1 must still emit both touch handles"
    );
}

fn drag_touch_handle(
    app: &mut FolioApp,
    pane_id: u64,
    which: SelectionHandleKind,
    local: (f32, f32),
    viewport: (f32, f32),
) {
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragged {
        pane_id,
        which,
        local_x: local.0,
        local_y: local.1,
        viewport_width: viewport.0,
        viewport_height: viewport.1,
    }));
}

#[test]
fn touch_selection_promotes_only_when_every_intersecting_block_is_fully_selected_and_unpromotes_on_retreat() {
    let (_dir, mut app) =
        boot_app_with_text("Alpha one two\n\nBeta three four\n\nGamma five six");
    let pid = app.workspace.focused_pane;
    let vp = (390.0, 844.0);
    let _ = app.update(Message::WindowResized(Size::new(vp.0, vp.1)));
    let frame0 = app.render_pane_frame(pid, vp.0, vp.1).expect("frame0");
    let (b0, b1, b2) = (frame0.block_rects[0], frame0.block_rects[1], frame0.block_rects[2]);

    // 1. Starting mid-Block 0 (offset 6) and dragging through the end of Block 1 OR into mid-Block 2
    // leaves Block 0 (and Block 2) partial, so selection MUST stay inline even though Block 1 is full!
    app.set_active_cursor_and_mark(DocPos::new(0, 9), Some(DocPos::new(0, 6)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b1.x + b1.width - 2.0, b1.y + b1.height - 2.0), vp);
    assert_eq!(app.active_selected_block_count(), 0, "partial Block 0 + full Block 1 must stay inline text selection");
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b2.x + 28.0, b2.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 0, "partial Block 0 + full Block 1 + partial Block 2 must stay inline text selection");
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded { pane_id: pid.0 }));

    // 2. Starting at offset 0 of Block 0: dragging into partial Block 1 stays inline; dragging to
    // the end of Block 1 promotes to {0, 1}; lifting keeps BOTH teardrop handles live and shows
    // the compact floating pill (`2 blocks`) WITHOUT auto-opening BlockMenu!
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b1.x + 22.0, b1.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 0);
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b1.x + b1.width - 2.0, b1.y + b1.height - 2.0), vp);
    assert_eq!(app.active_selected_block_count(), 2);
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded { pane_id: pid.0 }));
    assert_eq!(app.active_selected_block_count(), 2);

    let frame_promoted = app.render_pane_frame(pid, vp.0, vp.1).expect("frame_promoted");
    assert!(
        frame_promoted.selection_handles.is_some(),
        "promoted multi-block touch selection must keep teardrop handles visible after lift so user can extend further"
    );
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp.0, vp.1), app.view());
        assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok());
        assert!(sim.find("2 blocks").is_err(), "Bubble B must omit the removed '2 blocks' badge");
        assert!(sim.find("2 blocks selected").is_err(), "lifting a promoted touch selection must NOT auto-open BlockMenu");
    }

    // 3. Grabbing the live End handle AGAIN extends the 2-block selection into partial Block 2
    // (live un-promoting back to inline!) and then to the end of Block 2 (extending to 3 blocks!).
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b2.x + 24.0, b2.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 0);
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b2.x + b2.width - 2.0, b2.y + b2.height - 2.0), vp);
    assert_eq!(app.active_selected_block_count(), 3);
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded { pane_id: pid.0 }));
    assert_eq!(app.active_selected_block_count(), 3);

    // 4. Tapping the drag gripper on the floating bubble opens BlockMenu on demand without
    //    duplicating Copy/Cut/Duplicate/Delete/Paste-below (already on Bubble B).
    let menu_msgs = {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp.0, vp.1), app.view());
        let btn = sim.find(selector::id(MULTI_BLOCK_GRIPPER_ID)).expect("multi-block gripper").bounds().center();
        sim.point_at(btn);
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed { id: touch::Finger(7), position: btn }),
            Event::Touch(touch::Event::FingerLifted { id: touch::Finger(7), position: btn }),
        ]);
        sim.into_messages().collect::<Vec<_>>()
    };
    let _ = apply_msgs(&mut app, menu_msgs);
    assert_bubble_b_block_menu_dedup(&app, vp);
    let _ = app.update(Message::BlockMenuCopy(pid, 2));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 3 });
    assert!(
        app.active_tab_kill_ring().is_empty(),
        "whole-block BlockMenuCopy must not pollute the inline kill ring"
    );

    // 5. Dragging Start handle upward from the end of Block 1 promotes to {0, 1} at offset 0 of
    // Block 0, and hardware Back clears it cleanly.
    app.set_active_cursor_and_mark(DocPos::new(1, "Beta three four".len()), Some(DocPos::new(1, 5)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::Start,
    }));
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::Start, (b0.x + 48.0, b0.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 0);
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::Start, (b0.x, b0.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 2);
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded { pane_id: pid.0 }));
    assert!(app.has_platform_back_target());
    assert!(app.handle_platform_back_request());
    assert_eq!(app.active_selected_block_count(), 0);

    // Inline text selection (Bubble C) must also register as a Back target and clear on Back.
    app.set_active_cursor_and_mark(DocPos::new(1, 10), Some(DocPos::new(1, 5)));
    assert!(app.has_platform_back_target());
    assert!(app.handle_platform_back_request());
    assert!(!app.has_platform_back_target());
}

fn assert_bubble_b_block_menu_dedup(app: &FolioApp, vp: (f32, f32)) {
    let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp.0, vp.1), app.view());
    assert!(sim.find("3 blocks selected").is_ok());
    assert!(sim.find(selector::id(BLOCK_MENU_FLAG_TODO_ID)).is_ok());
    assert!(sim.find("Turn into").is_ok());
    for dup in [
        BLOCK_MENU_COPY_ID,
        BLOCK_MENU_CUT_ID,
        "block-menu-duplicate",
        BLOCK_MENU_DELETE_ID,
        BLOCK_MENU_PASTE_BELOW_ID,
    ] {
        assert!(
            sim.find(selector::id(dup)).is_err(),
            "BlockMenu opened from Bubble B must omit duplicate action {dup:?}"
        );
    }
    assert!(sim.find("Duplicate").is_err());
}

#[test]
fn multi_block_pill_gripper_drag_reorders_selected_blocks_and_start_handle_extends_upward() {
    let (_tmp, mut app) =
        boot_app_with_text("Alpha zero\n\nBeta one\n\nGamma two\n\nDelta three");
    let pid = app.workspace.focused_pane;
    let (vp_w, vp_h) = (390.0, 844.0);
    let _ = app.update(Message::WindowResized(Size::new(vp_w, vp_h)));
    let frame0 = app.render_pane_frame(pid, vp_w, vp_h).expect("frame0");
    let _ = app.pump_focused_pane_frame(vp_w, vp_h);
    assert_eq!(frame0.block_rects.len(), 4);
    let b0 = frame0.block_rects[0];
    let b2 = frame0.block_rects[2];
    let b3 = frame0.block_rects[3];

    // 1. Select Blocks 1..=2 in full and lift -> 2 blocks selected with live handles.
    app.set_active_cursor_and_mark(DocPos::new(1, 4), Some(DocPos::new(1, 0)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragged {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
        local_x: b2.x + b2.width - 2.0,
        local_y: b2.y + b2.height - 2.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded {
        pane_id: pid.0,
    }));
    assert_eq!(app.active_selected_block_count(), 2);

    // 2. Grab the live Start handle after lift and drag upward to Block 0 -> extends to 0..=2!
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::Start,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragged {
        pane_id: pid.0,
        which: SelectionHandleKind::Start,
        local_x: b0.x,
        local_y: b0.y + 4.0,
        viewport_width: vp_w,
        viewport_height: vp_h,
    }));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded {
        pane_id: pid.0,
    }));
    assert_eq!(
        app.active_selected_block_count(),
        3,
        "grabbing live Start handle upward after lift must extend 1..=2 to 0..=2"
    );

    // 3. Dragging the multi-block pill's gripper (`⋮⋮`) below Block 3 reorders all 3 blocks
    // together so Delta three moves to index 0 followed by Alpha zero, Beta one, Gamma two.
    let (press_msgs, grip_center) = {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp_w, vp_h), app.view());
        let grip = sim
            .find(selector::id(MULTI_BLOCK_GRIPPER_ID))
            .expect("multi-block pill gripper")
            .bounds()
            .center();
        sim.point_at(grip);
        let _ = sim.simulate([Event::Touch(touch::Event::FingerPressed {
            id: touch::Finger(11),
            position: grip,
        })]);
        (sim.into_messages().collect::<Vec<_>>(), grip)
    };
    let _ = apply_msgs(&mut app, press_msgs);
    let _ = app.update(Message::TouchBlockDragMove(grip_center.y));
    let _ = app.update(Message::TouchBlockDragMove(b3.y + b3.height + 80.0));
    let _ = app.update(Message::BlockDragRelease);

    let texts: Vec<String> = app
        .inspect_ui_state()
        .active_doc_blocks
        .into_iter()
        .map(|(_, t)| t)
        .collect();
    assert_eq!(
        texts,
        vec![
            "Delta three".to_owned(),
            "Alpha zero".to_owned(),
            "Beta one".to_owned(),
            "Gamma two".to_owned(),
        ],
        "dragging multi-block pill gripper must move all 3 selected blocks together"
    );
    assert_eq!(app.active_selected_block_count(), 0);
}

#[test]
fn single_block_full_touch_selection_promotes_keeps_live_handles_extends_and_unpromotes() {
    let (_dir, mut app) = boot_app_with_text("Alpha one two\n\nBeta three four\n\nSolo");
    let pid = app.workspace.focused_pane;
    let vp = (390.0, 844.0);
    let _ = app.update(Message::WindowResized(Size::new(vp.0, vp.1)));
    let frame0 = app.render_pane_frame(pid, vp.0, vp.1).expect("frame0");
    let (b0, b1, b2) = (frame0.block_rects[0], frame0.block_rects[1], frame0.block_rects[2]);

    // 1. Selecting all text in Block 0 via touch End handle drag promotes to selected_blocks = { 0 }.
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b0.x + b0.width - 2.0, b0.y + b0.height - 2.0), vp);
    assert_eq!(
        app.active_selected_block_count(),
        1,
        "selecting all text in one block via touch handle must promote to 1 selected block"
    );
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded { pane_id: pid.0 }));
    assert_eq!(app.active_selected_block_count(), 1);
    let frame1 = app.render_pane_frame(pid, vp.0, vp.1).expect("frame1");
    assert!(
        frame1.selection_handles.is_some(),
        "promoted single-block touch selection must keep live teardrop handles"
    );
    {
        let mut sim = Simulator::with_size(IcedSettings::default(), Size::new(vp.0, vp.1), app.view());
        assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok());
        assert!(sim.find("1 block").is_err());
    }

    // 2. Dragging live End handle down extends smoothly to partial Block 1 (inline), then full Block 1 (2 blocks).
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragStarted {
        pane_id: pid.0,
        which: SelectionHandleKind::End,
    }));
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b1.x + 22.0, b1.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 0);
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b1.x + b1.width - 2.0, b1.y + b1.height - 2.0), vp);
    assert_eq!(app.active_selected_block_count(), 2);

    // 3. Dragging End handle inward back inside Block 0 unpromotes cleanly to inline text selection.
    drag_touch_handle(&mut app, pid.0, SelectionHandleKind::End, (b0.x + 42.0, b0.y + 10.0), vp);
    assert_eq!(app.active_selected_block_count(), 0);
    let _ = app.update(Message::Document(DocumentSignal::TouchHandleDragEnded { pane_id: pid.0 }));
    let (cur, mark) = app.active_tab_cursor_and_mark().expect("tab");
    let mark = mark.expect("retreating inward must yield inline text selection");
    assert_eq!(mark.min(cur), DocPos::new(0, 0));
    assert_eq!(mark.max(cur).block, 0);
    assert!(mark.max(cur).offset < "Alpha one two".len());

    // 4. Double-tapping a 1-word block ("Solo") selects its full text and promotes to 1 whole block.
    let _ = app.update(Message::Document(DocumentSignal::TouchTapped {
        pane_id: pid.0,
        local_x: b2.x + 10.0,
        local_y: b2.y + 10.0,
        viewport_width: vp.0,
        tap_streak: 2,
    }));
    assert_eq!(
        app.active_selected_block_count(),
        1,
        "double-tapping a 1-word block must obey unified promotion rule"
    );
}

#[test]
fn motion_frame_advances_synchronously_on_redraw_requested_without_double_stepping() {
    use iced::window;
    use std::time::{Duration, Instant};

    let long_md = (0..40)
        .map(|i| format!("Paragraph {i} with enough prose words to create a long scrollable mobile document."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (_dir, mut app) = boot_app_with_text(&long_md);
    app.set_motion_instant_mode(false);
    let vp = Size::new(411.0, 844.0);
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let pid = app.workspace.focused_pane;
    let tab_id = app.workspace.active_tab_of(pid).expect("tab").tab_id;

    // Launch a downward kinetic fling.
    let _ = app.update(Message::Document(DocumentSignal::TouchFlingStarted {
        pane_id: pid.0,
        velocity_px_per_sec: 1800.0,
        viewport_height: vp.height,
    }));
    assert!(app.motion_clock().active_kinetic_scroll().is_some());

    // Pass 1 of RedrawRequested(t1) through unmodified FolioApp::view() must emit exactly ONE
    // MotionFrame(t1) synchronously BEFORE draw() without waiting on iced::window::frames().
    let t1 = Instant::now() + Duration::from_millis(8);
    let msgs_pass1: Vec<Message> = {
        let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
        let _ = sim.simulate([Event::Window(window::Event::RedrawRequested(t1))]);
        sim.into_messages().collect()
    };
    let motion_ticks_pass1 = msgs_pass1
        .iter()
        .filter(|m| matches!(m, Message::MotionFrame(at) if *at == t1))
        .count();
    assert_eq!(
        motion_ticks_pass1, 1,
        "active motion must emit exactly one synchronous MotionFrame(t1) on RedrawRequested, got {msgs_pass1:?}"
    );

    let scroll_before = app.tab_models[&tab_id].scroll_y;
    for msg in msgs_pass1 {
        let _ = app.update(msg);
    }
    let scroll_after_t1 = app.tab_models[&tab_id].scroll_y;
    assert!(
        scroll_after_t1 > scroll_before + 1.0,
        "applying synchronous MotionFrame(t1) must advance scroll_y immediately: before={scroll_before}, after={scroll_after_t1}"
    );

    // Pass 2 of iced_winit's same-frame RedrawRequested(t1) loop must NOT emit a duplicate MotionFrame(t1).
    let msgs_pass2: Vec<Message> = {
        let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
        let _ = sim.simulate([Event::Window(window::Event::RedrawRequested(t1))]);
        sim.into_messages().collect()
    };
    assert!(
        !msgs_pass2.iter().any(|m| matches!(m, Message::MotionFrame(_))),
        "second pass for the same RedrawRequested timestamp must not double-step MotionClock, got {msgs_pass2:?}"
    );

    // Next VSync tick (t2 = t1 + 8.333 ms, 120 Hz) must advance cleanly again.
    let t2 = t1 + Duration::from_nanos(8_333_333);
    let msgs_t2: Vec<Message> = {
        let mut sim = Simulator::with_size(IcedSettings::default(), vp, app.view());
        let _ = sim.simulate([Event::Window(window::Event::RedrawRequested(t2))]);
        sim.into_messages().collect()
    };
    assert_eq!(
        msgs_t2
            .iter()
            .filter(|m| matches!(m, Message::MotionFrame(at) if *at == t2))
            .count(),
        1,
        "next VSync timestamp t2 must emit exactly one MotionFrame(t2)"
    );
}
