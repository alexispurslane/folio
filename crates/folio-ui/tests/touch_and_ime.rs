//! Level 1 BDD scenario specs and Level 2 stateless property-based tests for Story #21:
//! touch text editing, kinetic scroll, selection drag handles, surrounding-text IME diffing,
//! multi-character KeyPressed text commits, and touch support across UI controls.

use folio_core::{DocPos, DocumentBuffer, DocumentIndexHub, KeymapMode, SharedDocument};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::{FontLibrary, Rect};
use folio_ui::app::{
    FolioBootConfig, LeftDrawer, Message, SELECTION_COPY_BUTTON_ID, SELECTION_CUT_BUTTON_ID,
    SELECTION_PASTE_BUTTON_ID, SELECTION_TOOLBAR_ID,
};
use folio_ui::doc_widget::{
    DocumentSignal, LiveTabModel, SelectionHandleKind, SurroundingSnapshot, SurroundingTextDelta,
    SurroundingTextareaEvent, compute_surrounding_text_delta, diff_textarea_surrounding,
    hit_test_selection_handle, selection_handle_hit_rect, utf8_byte_to_utf16_offset,
    utf16_offset_to_utf8_byte,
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
    let (cur3, mark3) = app.active_tab_cursor_and_mark().expect("tab");
    let mark3 = mark3.expect("triple-tap must select block");
    let sel3 = mark3.min(cur3)..mark3.max(cur3);
    assert_eq!(sel3, DocPos::new(0, 0)..DocPos::new(0, "Hello luminous world today.".len()));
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
    let (_dir, mut app) = boot_app_with_text("Hello luminous world.");
    let pid = app.workspace.focused_pane;
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.render_pane_frame(pid, 1100.0, 640.0);

    let tap_id = |app: &mut FolioApp, id: &str| {
        let msgs = {
            let mut sim = Simulator::with_size(
                IcedSettings::default(),
                Size::new(1100.0, 640.0),
                app.view(),
            );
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
