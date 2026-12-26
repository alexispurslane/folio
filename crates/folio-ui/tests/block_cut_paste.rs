//! Level 1 BDD and Layer 2 `iced_test::Simulator` specs for `BlockMenu` Cut/Copy
//! and `InsertPicker` Paste blocks.

use folio_core::{BlockData, BlockType, DocPos, EditOrigin, KeyStroke, KeymapMode};
use folio_spell::{PersonalDictionary, SpellDictionary};
use folio_typo::FontLibrary;
use folio_ui::app::{
    ACTIVE_BLOCK_HANDLE_PILL_ID, BLOCK_MENU_COPY_ID, BLOCK_MENU_CUT_ID, BLOCK_MENU_DELETE_ID,
    BLOCK_MENU_FLAG_TODO_ID, BLOCK_MENU_PASTE_BELOW_ID,
    CONFIRM_DELETE_BLOCKS_CANCEL_ID, CONFIRM_DELETE_BLOCKS_CONFIRM_ID,
    CONFIRM_DELETE_BLOCKS_DONT_ASK_ID, CONFIRM_DELETE_BLOCKS_MODAL_ID, ClipboardKind,
    ClipboardTracker, FolioBootConfig, INSERT_PICKER_PASTE_BUTTON_ID, MULTI_BLOCK_GRIPPER_ID,
    MULTI_BLOCK_SELECTION_PILL_ID, Message, SELECTION_BOLD_BUTTON_ID, SELECTION_COPY_BUTTON_ID,
    SELECTION_CUT_BUTTON_ID, SELECTION_ITALIC_BUTTON_ID, SELECTION_LINK_BUTTON_ID,
    SELECTION_PASTE_BUTTON_ID, SELECTION_STRIKE_BUTTON_ID, SELECTION_TOOLBAR_ID,
    SELECTION_UNDERLINE_BUTTON_ID, SETTINGS_CONFIRM_BLOCK_DELETE_ID, SelectionFormatAction,
    SettingsTab, WorkerEvent,
};
use folio_ui::block_picker::{BLOCK_MENU_SEARCH_ID, INSERT_PICKER_SEARCH_ID};
use folio_ui::doc_widget::DocumentSignal;
use folio_ui::kit::{
    BLOCK_BUBBLE_COPY_ID, BLOCK_BUBBLE_CUT_ID, BLOCK_BUBBLE_DELETE_ID,
    BLOCK_BUBBLE_PASTE_BELOW_ID, BLOCK_BUBBLE_PASTE_INLINE_ID, BlockBubbleFootprint,
    BlockBubblePasteFootprint, FLOATING_BUBBLE_HEIGHT_PX, block_action_bubble_size,
    paste_blocks_badge_label,
};
use folio_ui::wordstar_grammar::WordStarSlot;
use folio_ui::{AppSettings, BLOCK_INSERT_BOTTOM_BUTTON_ID, FolioApp};
use iced::{Event, Point, Size, touch};
use iced_test::{Simulator, selector};
use proptest::prelude::*;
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

fn boot_app_with_markdown(md: &str) -> (TempDir, FolioApp) {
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

fn click_id(app: &mut FolioApp, id: &'static str) {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let _ = sim
            .click(selector::id(id))
            .unwrap_or_else(|e| panic!("expected widget id {id:?} to be clickable: {e:?}"));
        sim.into_messages().collect()
    };
    for msg in msgs {
        let _ = app.update(msg);
    }
}

fn open_block_menu(app: &mut FolioApp, block_idx: usize) {
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::BlockGripperPress(pane, block_idx, 80.0, 140.0));
    let _ = app.update(Message::BlockDragRelease);
}

fn select_blocks_via_shift_gripper(app: &mut FolioApp, indices: &[usize]) {
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::ShiftHeldChanged(true));
    for &idx in indices {
        let _ = app.update(Message::BlockGripperPress(pane, idx, 80.0, 140.0));
    }
    let _ = app.update(Message::ShiftHeldChanged(false));
}

#[test]
fn cut_single_block_from_block_menu_then_paste_via_insert_picker_and_undo() {
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Quoted line\n\nOmega");
    let pane = app.inspect_ui_state().focused_pane;

    open_block_menu(&mut app, 1);
    click_id(&mut app, BLOCK_MENU_CUT_ID);

    let after_cut = app.inspect_ui_state();
    assert_eq!(
        after_cut.active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
        ]
    );
    assert!(app.is_editor_focused());
    assert_eq!(after_cut.status_toast, "Cut block");

    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste block").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    let after_paste = app.inspect_ui_state();
    assert_eq!(
        after_paste.active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
            (BlockType::Quote, "Quoted line".to_owned()),
        ]
    );
    assert!(app.is_editor_focused());
    assert_eq!(after_paste.status_toast, "Pasted block");

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
        ]
    );

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Quoted line".to_owned()),
            (BlockType::Text, "Omega".to_owned()),
        ]
    );
}

#[test]
fn cut_three_selected_blocks_removes_atomically_and_pastes_all_three_in_order() {
    let (_dir, mut app) = boot_app_with_markdown("# First\n\n> Second\n\nThird\n\nFourth");
    let pane = app.inspect_ui_state().focused_pane;

    select_blocks_via_shift_gripper(&mut app, &[0, 1, 2]);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("3 blocks selected").is_ok());
    }
    click_id(&mut app, BLOCK_MENU_CUT_ID);

    let after_cut = app.inspect_ui_state();
    assert_eq!(
        after_cut.active_doc_blocks,
        vec![(BlockType::Text, "Fourth".to_owned())]
    );
    assert_eq!(app.active_selected_block_count(), 0);
    assert_eq!(after_cut.status_toast, "Cut 3 blocks");

    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste 3 blocks").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    let after_paste = app.inspect_ui_state();
    assert_eq!(
        after_paste.active_doc_blocks,
        vec![
            (BlockType::Text, "Fourth".to_owned()),
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Text, "Third".to_owned()),
        ]
    );
    assert_eq!(after_paste.status_toast, "Pasted 3 blocks");

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Fourth".to_owned())]
    );

    let _ = app.update(Message::ContextUndo);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Text, "Third".to_owned()),
            (BlockType::Text, "Fourth".to_owned()),
        ]
    );
}

#[test]
fn copy_blocks_from_block_menu_enables_paste_in_insert_picker() {
    let (_dir, mut app) = boot_app_with_markdown("# Title\n\n> Note\n\nBody");
    let pane = app.inspect_ui_state().focused_pane;

    select_blocks_via_shift_gripper(&mut app, &[0, 1]);
    click_id(&mut app, BLOCK_MENU_COPY_ID);

    let after_copy = app.inspect_ui_state();
    assert_eq!(
        after_copy.active_doc_blocks,
        vec![
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Quote, "Note".to_owned()),
            (BlockType::Text, "Body".to_owned()),
        ]
    );
    assert_eq!(after_copy.status_toast, "Copied 2 blocks");
    assert_eq!(app.active_selected_block_count(), 0);

    let _ = app.update(Message::OpenInsertPicker(pane, 3, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste 2 blocks").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Quote, "Note".to_owned()),
            (BlockType::Text, "Body".to_owned()),
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Quote, "Note".to_owned()),
        ]
    );
}

#[test]
fn external_clipboard_markdown_offers_paste_and_overrides_stale_copied_blocks() {
    let (_dir, mut app) = boot_app_with_markdown("Existing paragraph.");
    let pane = app.inspect_ui_state().focused_pane;

    let _ = app.update(Message::OpenInsertPicker(pane, 1, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
    }

    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "# Title\n\nBody".into(),
    )));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find("Paste 2 blocks").is_ok());
    }

    let _ = app.update(Message::BlockPickerQueryChanged("callout".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        // Paste sits in the top actions section above the block-type filter, so filtering block
        // types keeps the top Paste row visible and prevents vertical layout jump.
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
    }
    let _ = app.update(Message::BlockPickerQueryChanged("paste".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
    }
    let _ = app.update(Message::BlockPickerQueryChanged(String::new()));
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);

    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Existing paragraph.".to_owned()),
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Text, "Body".to_owned()),
        ]
    );

    // Copying one block then receiving a different external clipboard switches to external text.
    open_block_menu(&mut app, 0);
    click_id(&mut app, BLOCK_MENU_COPY_ID);
    let _ = app.update(Message::OpenInsertPicker(pane, 3, 120.0, 200.0));
    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "> External\n\nTwo".into(),
    )));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find("Paste 2 blocks").is_ok());
    }
    click_id(&mut app, INSERT_PICKER_PASTE_BUTTON_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Existing paragraph.".to_owned()),
            (BlockType::Heading1, "Title".to_owned()),
            (BlockType::Text, "Body".to_owned()),
            (BlockType::Quote, "External".to_owned()),
            (BlockType::Text, "Two".to_owned()),
        ]
    );
}

#[test]
fn convert_mode_never_shows_paste_blocks_row() {
    let (_dir, mut app) = boot_app_with_markdown("# Title\n\nBody");
    open_block_menu(&mut app, 0);
    click_id(&mut app, BLOCK_MENU_COPY_ID);

    let _ = app.update(Message::OpenConvertPickerFocused);
    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "# External\n\nPara".into(),
    )));
    let mut sim = Simulator::with_size(
        iced::Settings::default(),
        Size::new(1100.0, 760.0),
        app.view(),
    );
    assert!(sim.find("Turn into").is_ok());
    assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
}

#[test]
fn block_dialogs_place_icon_actions_at_top_above_consistent_selector_group() {
    let (_dir, mut app) = boot_app_with_markdown("# Heading\n\nBody paragraph");
    let pane = app.inspect_ui_state().focused_pane;

    // 1. Block selection menu (`BlockMenu`): actions at top with aligned 14 px icon rail,
    //    followed by gray "Turn into" title, search box, and 2-column grid.
    open_block_menu(&mut app, 0);
    let block_menu_row_w = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let copy_row = sim.find(selector::id(BLOCK_MENU_COPY_ID)).expect("Copy row").bounds();
        let cut_row = sim.find(selector::id(BLOCK_MENU_CUT_ID)).expect("Cut row").bounds();
        assert!(
            sim.find(selector::id("block-menu-duplicate")).is_err()
                && sim.find("Duplicate").is_err(),
            "BlockMenu must not expose the removed Duplicate row"
        );
        let del_row = sim
            .find(selector::id(BLOCK_MENU_DELETE_ID))
            .expect("Delete row")
            .bounds();
        let todo_row = sim
            .find(selector::id(BLOCK_MENU_FLAG_TODO_ID))
            .expect("Todo flag row")
            .bounds();
        let title = sim.find("Turn into").expect("Turn into title").bounds();
        let search = sim
            .find(selector::id(BLOCK_MENU_SEARCH_ID))
            .expect("BlockMenu search input")
            .bounds();
        let para = sim.find("Text").expect("Text tile").bounds();

        assert!(copy_row.y < cut_row.y && cut_row.y < del_row.y);
        assert!(del_row.y + del_row.height <= todo_row.y + 1.0);
        assert!(
            todo_row.y + todo_row.height <= title.y + 1.0,
            "actions must sit above Turn into header: todo={todo_row:?}, title={title:?}"
        );
        assert!(
            title.y + title.height <= search.y + 1.0,
            "gray title must sit directly above fuzzy search input: title={title:?}, search={search:?}"
        );
        assert!(
            search.y + search.height <= para.y + 1.0,
            "fuzzy search input must sit directly above 2-column block grid: search={search:?}, para={para:?}"
        );

        // Every action row must reserve a 14 px leading icon slot (+ 8 px gap + 10 px left pad = 32 px)
        // so all action labels and flag labels align cleanly on one vertical rail.
        for (label, row_rect) in [
            ("Copy", copy_row),
            ("Cut", cut_row),
            ("Delete", del_row),
            ("Todo", todo_row),
        ] {
            let lbl = sim
                .find(label)
                .unwrap_or_else(|e| panic!("expected label {label:?}: {e:?}"))
                .bounds();
            let inset_x = lbl.x - row_rect.x;
            assert!(
                (inset_x - 32.0).abs() <= 2.0,
                "{label:?} label must align on the 32 px icon rail (10 pad + 14 icon + 8 gap), got inset {inset_x} (row={row_rect:?}, lbl={lbl:?})"
            );
        }
        copy_row.width
    };

    // Copy the block so InsertPicker shows its Paste block action.
    click_id(&mut app, BLOCK_MENU_COPY_ID);

    // 2. Block insertion (`InsertPicker` in Insert mode): Paste action with icon sits at the TOP
    //    above the grouped "Insert block" title, search box, and 2-column grid, and stays steady
    //    when typing into "Filter block types…".
    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 200.0));
    let search_y_before_filter = {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        let paste_row = sim
            .find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID))
            .expect("Paste block row")
            .bounds();
        let paste_lbl = sim.find("Paste block").expect("Paste block label").bounds();
        let title = sim.find("Insert block").expect("Insert block title").bounds();
        let search = sim
            .find(selector::id(INSERT_PICKER_SEARCH_ID))
            .expect("InsertPicker search input")
            .bounds();
        let para = sim.find("Text").expect("Text tile").bounds();

        assert!(
            paste_row.y + paste_row.height <= title.y + 1.0,
            "Paste block action must sit at the top ABOVE Insert block title: paste={paste_row:?}, title={title:?}"
        );
        assert!(
            title.y + title.height <= search.y + 1.0,
            "Insert block title must sit above fuzzy search input: title={title:?}, search={search:?}"
        );
        assert!(
            search.y + search.height <= para.y + 1.0,
            "fuzzy search input must sit directly above 2-column block grid: search={search:?}, para={para:?}"
        );
        let paste_inset_x = paste_lbl.x - paste_row.x;
        assert!(
            (paste_inset_x - 32.0).abs() <= 2.0,
            "Paste block label must align on the same 32 px icon rail as BlockMenu actions, got {paste_inset_x}"
        );
        assert!(
            (paste_row.width - block_menu_row_w).abs() <= 1.0,
            "InsertPicker and BlockMenu sheets must use identical card width and padding: insert={}, block_menu={block_menu_row_w}",
            paste_row.width
        );
        search.y
    };

    let _ = app.update(Message::BlockPickerQueryChanged("callout".into()));
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok());
        let search_after = sim
            .find(selector::id(INSERT_PICKER_SEARCH_ID))
            .expect("search input after filtering")
            .bounds();
        assert!(
            (search_after.y - search_y_before_filter).abs() <= 1.0,
            "typing into Filter block types must not shift the search input vertically: before={search_y_before_filter}, after={}",
            search_after.y
        );
    }

    // 3. Block transmutation (`InsertPicker` in Convert mode): no top actions, same selector group
    //    order (gray "Turn into" title -> search input -> 2-column block grid).
    let _ = app.update(Message::OpenConvertPickerFocused);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err());
        let title = sim.find("Turn into").expect("Turn into title").bounds();
        let search = sim
            .find(selector::id(INSERT_PICKER_SEARCH_ID))
            .expect("Convert search input")
            .bounds();
        let para = sim.find("Text").expect("Text tile").bounds();
        assert!(title.y + title.height <= search.y + 1.0);
        assert!(search.y + search.height <= para.y + 1.0);
    }
}

#[derive(Debug, Clone)]
enum ClipboardOp {
    TextCopy(String),
    BlocksCopy { count: usize, markdown: String },
    BeginProbe,
    FinishProbe { use_latest_seq: bool, os_text: Option<String> },
    PlatformMeta { has_text: bool, external_changed: bool },
    InlinePasteRead(Option<String>),
}

fn arb_clipboard_op() -> impl Strategy<Value = ClipboardOp> {
    let text_strat = prop_oneof![
        Just(String::new()),
        Just("alpha".to_owned()),
        Just("beta".to_owned()),
        Just("# Heading\n\nBody".to_owned()),
    ];
    prop_oneof![
        text_strat.clone().prop_map(ClipboardOp::TextCopy),
        (0usize..=4, text_strat.clone()).prop_map(|(count, markdown)| ClipboardOp::BlocksCopy {
            count,
            markdown,
        }),
        Just(ClipboardOp::BeginProbe),
        (any::<bool>(), prop::option::of(text_strat.clone())).prop_map(
            |(use_latest_seq, os_text)| ClipboardOp::FinishProbe {
                use_latest_seq,
                os_text,
            }
        ),
        (any::<bool>(), any::<bool>()).prop_map(|(has_text, external_changed)| {
            ClipboardOp::PlatformMeta {
                has_text,
                external_changed,
            }
        }),
        prop::option::of(text_strat).prop_map(ClipboardOp::InlinePasteRead),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RefClipboardModel {
    kind: ClipboardKind,
    last_written: Option<String>,
    seq: u64,
    pending_probes: Vec<u64>,
}

impl RefClipboardModel {
    fn new() -> Self {
        Self {
            kind: ClipboardKind::Empty,
            last_written: None,
            seq: 0,
            pending_probes: Vec::new(),
        }
    }

    fn apply(&mut self, op: &ClipboardOp) {
        match op {
            ClipboardOp::TextCopy(text) => {
                self.seq = self.seq.wrapping_add(1);
                if !text.is_empty() {
                    self.kind = ClipboardKind::Text;
                    self.last_written = Some(text.clone());
                }
            }
            ClipboardOp::BlocksCopy { count, markdown } => {
                self.seq = self.seq.wrapping_add(1);
                if *count > 0 {
                    self.kind = ClipboardKind::Blocks { count: *count };
                    self.last_written = Some(markdown.clone());
                }
            }
            ClipboardOp::BeginProbe => {
                self.seq = self.seq.wrapping_add(1);
                self.pending_probes.push(self.seq);
            }
            ClipboardOp::FinishProbe {
                use_latest_seq,
                os_text,
            } => {
                let probe_seq = if *use_latest_seq {
                    self.pending_probes.last().copied().unwrap_or(self.seq)
                } else {
                    self.pending_probes
                        .first()
                        .copied()
                        .unwrap_or_else(|| self.seq.wrapping_sub(1))
                };
                if probe_seq != self.seq {
                    return;
                }
                match os_text.as_deref().filter(|s| !s.is_empty()) {
                    None => {
                        if self.last_written.is_none() {
                            self.kind = ClipboardKind::Empty;
                        }
                    }
                    Some(t) if self.last_written.as_deref() == Some(t) => {}
                    Some(_) => {
                        self.kind = ClipboardKind::Text;
                        self.last_written = None;
                    }
                }
            }
            ClipboardOp::PlatformMeta {
                has_text,
                external_changed,
            } => {
                self.seq = self.seq.wrapping_add(1);
                if !has_text {
                    self.kind = ClipboardKind::Empty;
                    self.last_written = None;
                } else if *external_changed || self.kind == ClipboardKind::Empty {
                    self.kind = ClipboardKind::ExternalUnknown;
                    self.last_written = None;
                }
            }
            ClipboardOp::InlinePasteRead(os_text) => match os_text.as_deref().filter(|s| !s.is_empty()) {
                None => {
                    if self.kind == ClipboardKind::ExternalUnknown {
                        self.seq = self.seq.wrapping_add(1);
                        self.kind = ClipboardKind::Empty;
                        self.last_written = None;
                    }
                }
                Some(t) => {
                    self.seq = self.seq.wrapping_add(1);
                    if self.last_written.as_deref() != Some(t) {
                        self.kind = ClipboardKind::Text;
                        self.last_written = None;
                    }
                }
            },
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn pbt_clipboard_tracker_matches_naive_state_machine_and_rejects_stale_probes(
        ops in prop::collection::vec(arb_clipboard_op(), 1..40),
    ) {
        let mut tracker = ClipboardTracker::new();
        let mut model = RefClipboardModel::new();
        let mut recorded_probes: Vec<u64> = Vec::new();

        for op in &ops {
            match op {
                ClipboardOp::TextCopy(text) => tracker.record_text_copy(text),
                ClipboardOp::BlocksCopy { count, markdown } => {
                    let blocks: Vec<BlockData> = (0..*count)
                        .map(|i| BlockData::text(format!("Block {i}")))
                        .collect();
                    tracker.record_blocks_copy(blocks, markdown.clone());
                }
                ClipboardOp::BeginProbe => {
                    recorded_probes.push(tracker.begin_focus_probe());
                }
                ClipboardOp::FinishProbe {
                    use_latest_seq,
                    os_text,
                } => {
                    let seq = if *use_latest_seq {
                        recorded_probes.last().copied().unwrap_or(model.seq)
                    } else {
                        recorded_probes
                            .first()
                            .copied()
                            .unwrap_or_else(|| model.seq.wrapping_sub(1))
                    };
                    tracker.reconcile_focus_probe(seq, os_text.as_deref());
                }
                ClipboardOp::PlatformMeta {
                    has_text,
                    external_changed,
                } => tracker.on_platform_clipboard_meta(*has_text, *external_changed),
                ClipboardOp::InlinePasteRead(os_text) => {
                    tracker.on_inline_paste_read(os_text.as_deref());
                }
            }
            model.apply(op);

            tracker.check_invariants();
            prop_assert_eq!(tracker.kind(), model.kind);
            prop_assert_eq!(
                tracker.kind().shows_inline_paste(),
                matches!(model.kind, ClipboardKind::Text | ClipboardKind::ExternalUnknown)
            );
            prop_assert_eq!(
                tracker.kind().shows_paste_blocks_below(),
                matches!(model.kind, ClipboardKind::Blocks { .. })
            );
            // Floating bubbles can never show inline text paste and whole-block paste simultaneously.
            prop_assert!(
                !(tracker.kind().shows_inline_paste() && tracker.kind().shows_paste_blocks_below())
            );
        }
    }

    #[test]
    fn pbt_block_action_bubble_size_is_consistent_monotonic_and_fits_narrow_phone(
        has_copy_cut in any::<bool>(),
        paste_mode in 0u8..3,
        block_count in prop_oneof![
            Just(0usize),
            Just(1usize),
            Just(2usize),
            Just(9usize),
            Just(10usize),
            Just(15usize),
            Just(99usize),
            Just(100usize),
            Just(120usize),
            1usize..=250usize,
        ],
    ) {
        let paste = match paste_mode {
            0 => BlockBubblePasteFootprint::None,
            1 => BlockBubblePasteFootprint::InlineText,
            _ => BlockBubblePasteFootprint::BlocksBelow { count: block_count },
        };
        let sz = block_action_bubble_size(BlockBubbleFootprint {
            has_copy_cut,
            paste,
        });
        prop_assert_eq!(sz.height, FLOATING_BUBBLE_HEIGHT_PX);
        prop_assert!(sz.width > 0.0 && sz.width.is_finite());

        // Independent exact-footprint oracle:
        // - Leading `[ ⋮⋮ ]` (1) + optional `[Copy] [Cut]` (2) + `[Delete]` (1) + `[+]` (1)
        // - Optional paste slot inside the clipboard group (`26 px` inline or `42 / 47 / 52 px` blocks)
        // - 2 dividers when clipboard group is empty (`[ ⋮⋮ ] | [Delete] | [+]`),
        //   3 dividers when non-empty (`[ ⋮⋮ ] | [clipboard...] | [Delete] | [+]`).
        let expected_paste_w = match paste {
            BlockBubblePasteFootprint::None => 0.0_f32,
            BlockBubblePasteFootprint::InlineText => 26.0,
            BlockBubblePasteFootprint::BlocksBelow { count } => {
                let n = count.max(1);
                if n > 99 {
                    52.0
                } else if n >= 10 {
                    47.0
                } else {
                    42.0
                }
            }
        };
        let expected_paste_items = usize::from(!matches!(paste, BlockBubblePasteFootprint::None));
        let has_clipboard_group = has_copy_cut || expected_paste_items > 0;
        let expected_icons = 3usize + if has_copy_cut { 2 } else { 0 };
        let expected_dividers = if has_clipboard_group { 3usize } else { 2usize };
        let expected_items = expected_icons + expected_paste_items + expected_dividers;
        let expected_w = (expected_icons as f32 * 26.0
            + expected_paste_w
            + expected_dividers as f32 * 7.0
            + expected_items.saturating_sub(1) as f32 * 2.0
            + 12.0)
            .ceil();
        prop_assert_eq!(
            sz.width,
            expected_w,
            "bubble width must match 2-or-3-divider no-Duplicate layout (has_copy_cut={}, paste={:?})",
            has_copy_cut,
            paste
        );
        // Every bubble configuration (including Copy/Cut + "99+" badge + Delete + Insert) must fit
        // inside a 320 px narrow phone viewport with 8 px horizontal margins on both sides (304 px max).
        prop_assert!(
            sz.width <= 304.0,
            "bubble width {} must fit inside 320 px phone viewport (has_copy_cut={}, paste={:?})",
            sz.width,
            has_copy_cut,
            paste
        );

        let badge = paste_blocks_badge_label(block_count);
        let expected_badge = if block_count.max(1) > 99 {
            "99+".to_owned()
        } else {
            block_count.max(1).to_string()
        };
        prop_assert_eq!(badge, expected_badge);

        let w_none = block_action_bubble_size(BlockBubbleFootprint {
            has_copy_cut,
            paste: BlockBubblePasteFootprint::None,
        })
        .width;
        let w_inline = block_action_bubble_size(BlockBubbleFootprint {
            has_copy_cut,
            paste: BlockBubblePasteFootprint::InlineText,
        })
        .width;
        let w_blocks_1 = block_action_bubble_size(BlockBubbleFootprint {
            has_copy_cut,
            paste: BlockBubblePasteFootprint::BlocksBelow { count: 1 },
        })
        .width;
        let w_blocks_15 = block_action_bubble_size(BlockBubbleFootprint {
            has_copy_cut,
            paste: BlockBubblePasteFootprint::BlocksBelow { count: 15 },
        })
        .width;
        let w_blocks_120 = block_action_bubble_size(BlockBubbleFootprint {
            has_copy_cut,
            paste: BlockBubblePasteFootprint::BlocksBelow { count: 120 },
        })
        .width;
        prop_assert!(w_none < w_inline);
        prop_assert!(w_inline < w_blocks_1);
        prop_assert!(w_blocks_1 < w_blocks_15);
        prop_assert!(w_blocks_15 < w_blocks_120);
        prop_assert!(w_blocks_120 <= 304.0);
    }
}

fn click_id_at_size(app: &mut FolioApp, size: Size, id: &'static str) -> Vec<Message> {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), size, app.view());
        let _ = sim
            .click(selector::id(id))
            .unwrap_or_else(|e| panic!("expected widget id {id:?} to be clickable at {size:?}: {e:?}"));
        sim.into_messages().collect()
    };
    for msg in msgs.iter().cloned() {
        let _ = app.update(msg);
    }
    msgs
}

#[test]
fn focused_single_block_bubble_adapts_strictly_to_clipboard_kind_and_block_type() {
    let phone = Size::new(375.0, 812.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n---\n\n> Beta\n\nGamma");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);

    // 1. Empty clipboard on Bubble A: `[ ⋮⋮ | Copy Cut | Delete | + ]` (no Duplicate, identical to Bubble B).
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let bubble = sim
            .find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID))
            .expect("focused single-block bubble")
            .bounds();
        let expected_h = folio_ui::kit::with_touch_density(
            app.responsive_metrics().touch_density,
            folio_ui::kit::floating_bubble_height,
        );
        assert!(
            (bubble.height - expected_h).abs() <= 2.0,
            "Bubble A must share floating_bubble_height ({expected_h}), got {bubble:?}"
        );
        let grip = sim.find(selector::id("block-drag-gripper")).expect("gripper").bounds();
        let copy = sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).expect("Cut").bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("Delete").bounds();
        let plus = sim
            .find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID))
            .expect("+ button")
            .bounds();
        assert!(grip.x + grip.width < copy.x);
        assert!(copy.x < cut.x && cut.x + cut.width < del.x && del.x + del.width < plus.x);
        for forbidden in [
            "block-bubble-duplicate",
            BLOCK_BUBBLE_PASTE_INLINE_ID,
            BLOCK_BUBBLE_PASTE_BELOW_ID,
        ] {
            assert!(
                sim.find(selector::id(forbidden)).is_err(),
                "Bubble A on empty clipboard must not expose {forbidden:?}"
            );
        }
    }

    // 2. Inline text copy -> Bubble A shows `[ ⋮⋮ | Copy Cut 📋→ | Delete | + ]`, and tapping 📋→ pastes inline!
    app.set_active_cursor_and_mark(DocPos::new(2, 4), Some(DocPos::new(2, 0)));
    let _ = app.update(Message::ContextCopy);
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    app.set_active_cursor_and_mark(DocPos::new(3, 5), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let grip = sim.find(selector::id("block-drag-gripper")).expect("gripper").bounds();
        let copy = sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).expect("Cut").bounds();
        let paste_inline = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID))
            .expect("inline paste button on Bubble A")
            .bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("Delete").bounds();
        let plus = sim
            .find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID))
            .expect("+ button")
            .bounds();
        assert!(
            grip.x < copy.x
                && copy.x < cut.x
                && cut.x < paste_inline.x
                && paste_inline.x + paste_inline.width < del.x
                && del.x + del.width < plus.x,
            "Bubble A homologous order grip < copy < cut < paste_inline < delete < insert violated"
        );
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err());
        assert!(sim.find(selector::id("block-bubble-duplicate")).is_err());
    }
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_PASTE_INLINE_ID);
    let _ = app.update(Message::ContextPasteReady(Some("Beta".into())));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[3].1, "GammaBeta");

    // 3. On a non-text Divider block with Text clipboard, inline paste is NEVER shown (Copy/Cut/Delete stay).
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(sim.find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).is_ok());
    }

    // 4. Whole-block copy -> Bubble A shows `[ ⋮⋮ | Copy Cut 📋↓1 | Delete | + ]`, NEVER inline paste;
    //    tapping 📋↓1 pastes copied blocks below synchronously!
    let _ = app.update(Message::BlockMenuCopy(pane, 2));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let grip = sim.find(selector::id("block-drag-gripper")).expect("gripper").bounds();
        let copy = sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).expect("Cut").bounds();
        let paste_below = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("paste blocks below on Bubble A")
            .bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("Delete").bounds();
        let plus = sim
            .find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID))
            .expect("+ button")
            .bounds();
        assert!(
            grip.x < copy.x
                && copy.x < cut.x
                && cut.x < paste_below.x
                && paste_below.x + paste_below.width < del.x
                && del.x + del.width < plus.x,
            "Bubble A homologous order grip < copy < cut < paste_below < delete < insert violated"
        );
        assert!(sim.find("1").is_ok(), "Bubble A Paste blocks below must show numeric count badge '1'");
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID)).is_err());
        assert!(sim.find(selector::id("block-bubble-duplicate")).is_err());
    }
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_PASTE_BELOW_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Divider, String::new()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Text, "GammaBeta".to_owned()),
        ]
    );

    // 5. On a non-text Divider block with Blocks clipboard, Paste blocks below IS shown.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID)).is_err());
    }
}

fn drag_select_full_blocks(app: &mut FolioApp, vp: Size, first: usize, last: usize) {
    let pane = app.inspect_ui_state().focused_pane;
    let frame = app
        .render_pane_frame(pane, vp.width, vp.height)
        .expect("render pane frame");
    let b0 = frame
        .block_rects
        .iter()
        .copied()
        .find(|b| b.block_idx == first)
        .unwrap_or_else(|| panic!("expected visible block {first}"));
    let b1 = frame
        .block_rects
        .iter()
        .copied()
        .find(|b| b.block_idx == last)
        .unwrap_or_else(|| panic!("expected visible block {last}"));
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane.0,
        local_x: b0.x,
        local_y: b0.y + 10.0,
        viewport_width: vp.width,
    }));
    let _ = app.update(Message::Document(DocumentSignal::PointerDragged {
        pane_id: pane.0,
        local_x: b1.x + b1.width - 2.0,
        local_y: b1.y + 10.0,
        viewport_width: vp.width,
        viewport_height: vp.height,
        window_pos: Point::new(b1.x + b1.width - 2.0, b1.y + 50.0),
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased {
        pane_id: pane.0,
    }));
    assert_eq!(app.active_selected_block_count(), last - first + 1);
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
}

fn assert_bubble_b_homologous_order(
    app: &FolioApp,
    vp: Size,
    expected_paste_id: &'static str,
    forbidden_paste_id: &'static str,
    expected_badge: Option<&str>,
) {
    let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
    let grip = sim.find(selector::id(MULTI_BLOCK_GRIPPER_ID)).expect("grip").bounds();
    let copy = sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).expect("copy").bounds();
    let cut = sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).expect("cut").bounds();
    let paste = sim
        .find(selector::id(expected_paste_id))
        .unwrap_or_else(|e| panic!("Bubble B must show {expected_paste_id:?}: {e:?}"))
        .bounds();
    let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
    let ins = sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).expect("ins").bounds();
    assert!(
        grip.x < copy.x
            && copy.x < cut.x
            && cut.x < paste.x
            && paste.x + paste.width < del.x
            && del.x + del.width < ins.x,
        "Bubble B homologous order grip < copy < cut < paste < delete < insert violated"
    );
    assert!(sim.find(selector::id(forbidden_paste_id)).is_err());
    assert!(sim.find(selector::id("block-bubble-duplicate")).is_err());
    if let Some(badge) = expected_badge {
        assert!(sim.find(badge).is_ok(), "Bubble B Paste blocks below must show badge {badge:?}");
    }
}

fn assert_bib_selection_copy_only(app: &mut FolioApp, vp: Size, bib_idx: usize) {
    app.set_active_cursor_and_mark(DocPos::new(bib_idx, 10), Some(DocPos::new(bib_idx, 0)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
    assert!(sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_ok());
    assert!(sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).is_ok());
    for forbidden in [
        SELECTION_CUT_BUTTON_ID,
        SELECTION_PASTE_BUTTON_ID,
        BLOCK_BUBBLE_PASTE_BELOW_ID,
        SELECTION_BOLD_BUTTON_ID,
        SELECTION_ITALIC_BUTTON_ID,
        SELECTION_UNDERLINE_BUTTON_ID,
        SELECTION_STRIKE_BUTTON_ID,
        SELECTION_LINK_BUTTON_ID,
    ] {
        assert!(
            sim.find(selector::id(forbidden)).is_err(),
            "read-only BibliographyEntry selection must not expose {forbidden:?}"
        );
    }
}

#[test]
fn multi_block_and_text_selection_bubbles_share_kit_component_and_block_actions() {
    let vp = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_markdown("# First\n\n> Second\n\nThird");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // Text selection bubble shares FLOATING_BUBBLE_HEIGHT_PX.
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let text_bubble_h = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        sim.find(selector::id(SELECTION_TOOLBAR_ID))
            .expect("text selection bubble")
            .bounds()
            .height
    };
    let expected_h = folio_ui::kit::with_touch_density(
        app.responsive_metrics().touch_density,
        folio_ui::kit::floating_bubble_height,
    );
    assert!(
        (text_bubble_h - expected_h).abs() <= 2.0,
        "text selection bubble height must match floating_bubble_height ({expected_h}), got {text_bubble_h}"
    );

    // Drag across all of blocks 0 and 1 so the floating multi-block bubble appears directly.
    drag_select_full_blocks(&mut app, vp, 0, 1);

    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let multi_bubble = sim
            .find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID))
            .expect("multi-block floating bubble")
            .bounds();
        assert!(
            (multi_bubble.height - text_bubble_h).abs() <= 2.0,
            "multi-block bubble height ({}) must match text selection bubble height ({text_bubble_h})",
            multi_bubble.height
        );
        for id in [
            MULTI_BLOCK_GRIPPER_ID,
            BLOCK_BUBBLE_COPY_ID,
            BLOCK_BUBBLE_CUT_ID,
            BLOCK_BUBBLE_DELETE_ID,
            BLOCK_INSERT_BOTTOM_BUTTON_ID,
        ] {
            assert!(
                sim.find(selector::id(id)).is_ok(),
                "multi-block floating bubble must include control {id:?}"
            );
        }
        assert!(
            sim.find(selector::id("block-bubble-duplicate")).is_err(),
            "Bubble B must omit the removed Duplicate button"
        );
        assert!(
            sim.find("2 blocks").is_err(),
            "Bubble B must omit the removed '2 blocks' badge"
        );
        assert!(
            sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err(),
            "Bubble B must hide Paste blocks below when clipboard is Empty"
        );
        assert!(
            sim.find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID)).is_err(),
            "Bubble B must hide inline text Paste when clipboard is Empty"
        );
    }

    // Text clipboard shows inline Paste in the 3rd clipboard slot (between Cut and Delete) on Bubble B!
    app.set_active_cursor_and_mark(DocPos::new(0, 5), Some(DocPos::new(0, 0)));
    let _ = app.update(Message::ContextCopy);
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    drag_select_full_blocks(&mut app, vp, 0, 1);
    assert_bubble_b_homologous_order(
        &app,
        vp,
        BLOCK_BUBBLE_PASTE_INLINE_ID,
        BLOCK_BUBBLE_PASTE_BELOW_ID,
        None,
    );

    // Tapping the drag handle without dragging opens BlockMenu for all selected blocks.
    tap_id_touch(&mut app, vp, MULTI_BLOCK_GRIPPER_ID);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find("2 blocks selected").is_ok());
    }

    // Close BlockMenu, re-select blocks 0..=1, then Copy + Paste below (inserts at last_block + 1 = gap 2).
    let _ = app.update(Message::DismissOverlay);
    drag_select_full_blocks(&mut app, vp, 0, 1);
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_COPY_ID);
    assert_eq!(app.inspect_ui_state().status_toast, "Copied 2 blocks");

    drag_select_full_blocks(&mut app, vp, 0, 1);
    assert_bubble_b_homologous_order(
        &app,
        vp,
        BLOCK_BUBBLE_PASTE_BELOW_ID,
        BLOCK_BUBBLE_PASTE_INLINE_ID,
        Some("2"),
    );
    let paste_msgs = click_id_at_size(&mut app, vp, BLOCK_BUBBLE_PASTE_BELOW_ID);
    let emitted_insert_at = paste_msgs
        .iter()
        .find_map(|m| match m {
            Message::PasteBlocksBelow(p, idx) if *p == pane => Some(*idx),
            _ => None,
        })
        .expect("clicking Paste below on multi-block bubble must emit PasteBlocksBelow");
    assert_eq!(
        emitted_insert_at, 2,
        "multi-block Paste below must target last_block + 1 (gap 2), not inside the selection"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Heading1, "First".to_owned()),
            (BlockType::Quote, "Second".to_owned()),
            (BlockType::Text, "Third".to_owned()),
        ]
    );

    // Re-select blocks 0..=1, click + on multi-block bubble, then click Divider inside the
    // opened InsertPicker -> must insert Divider at last_block + 1 (index 2).
    drag_select_full_blocks(&mut app, vp, 0, 1);
    let _ = click_id_at_size(&mut app, vp, BLOCK_INSERT_BOTTOM_BUTTON_ID);
    let divider_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find("Insert block").is_ok());
        let _ = sim.click("Divider").expect("Divider tile in InsertPicker");
        sim.into_messages().collect()
    };
    for m in divider_msgs {
        let _ = app.update(m);
    }
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2].0,
        BlockType::Divider,
        "multi-block + button must open InsertPicker targeting last_block + 1 (index 2)"
    );

    // Re-select blocks 0..=1, click Cut on multi-block bubble -> removes both atomically.
    drag_select_full_blocks(&mut app, vp, 0, 1);
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_CUT_ID);
    assert_eq!(app.inspect_ui_state().status_toast, "Cut 2 blocks");
    assert_eq!(app.inspect_ui_state().active_doc_blocks[0].0, BlockType::Divider);
}

#[test]
fn text_selection_bubble_hides_paste_for_empty_and_blocks_and_is_copy_only_on_bibliography() {
    let vp = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_markdown("Alpha luminous prose.\n\nSecond paragraph.");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(vp));
    let doc_id = app.workspace.active_tab_of(pane).expect("active tab").doc_id;
    app.documents
        .get(&doc_id)
        .expect("open doc")
        .doc
        .edit(EditOrigin::User, |buf| {
            let end = buf.block_count();
            buf.insert_block(
                end,
                BlockData::bibliography_entry(
                    "smith2026",
                    "Smith, Jane. \"Coherent Clipboards.\" Press, 2026.",
                ),
                DocPos::new(0, 0),
            );
        });
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // 1. Empty clipboard on prose selection on phone -> Copy, Cut, B, I, U, S, Link all present
    //    inside the horizontally scrollable 48x48 dp Bubble C; Paste stays hidden.
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_err());
        assert!(sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_ITALIC_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_UNDERLINE_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_STRIKE_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(SELECTION_LINK_BUTTON_ID)).is_ok());
    }

    // 2. After inline text Copy -> inline Paste button APPEARS in 3rd clipboard slot (Copy < Cut < Paste < Bold).
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::Copy));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let copy = sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).expect("Cut").bounds();
        let paste = sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).expect("Paste").bounds();
        let bold = sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).expect("Bold").bounds();
        assert!(copy.x < cut.x && cut.x < paste.x && paste.x < bold.x);
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err());
    }

    // 3. After whole-block Copy -> Bubble C shows badged Paste blocks below in 3rd clipboard slot
    //    (Copy < Cut < PasteBlocks < Bold), hides inline Paste, and clicking it pastes right below
    //    sel.end.block and clears the text selection!
    let _ = app.update(Message::BlockMenuCopy(pane, 1));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let copy = sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).expect("Cut").bounds();
        let paste_below = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Bubble C must show badged Paste blocks below when clipboard holds Blocks")
            .bounds();
        let bold = sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).expect("Bold").bounds();
        assert!(
            copy.x < cut.x && cut.x < paste_below.x && paste_below.x < bold.x,
            "Bubble C homologous order Copy < Cut < PasteBlocks < Bold violated"
        );
        assert!(sim.find("1").is_ok(), "Bubble C Paste blocks below must display badge '1'");
        assert!(sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_err());
    }
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_PASTE_BELOW_ID);
    assert!(
        app.active_tab_cursor_and_mark().is_some_and(|(_, m)| m.is_none()),
        "clicking Paste blocks below on Bubble C must clear the inline text selection"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[1],
        (BlockType::Text, "Second paragraph.".to_owned()),
        "Bubble C Paste blocks below must insert copied block right below sel.end.block (index 1)"
    );
    assert_eq!(app.inspect_ui_state().active_doc_blocks.len(), 4);

    // 4. Read-only BibliographyEntry selection with Blocks clipboard STILL shows Copy ONLY!
    let bib_idx = app
        .inspect_ui_state()
        .active_doc_blocks
        .iter()
        .position(|(bt, _)| *bt == BlockType::BibliographyEntry)
        .expect("bibliography entry block");
    assert_bib_selection_copy_only(&mut app, vp, bib_idx);

    // 5. After ExternalUnknown metadata -> inline Paste button APPEARS on Bubble C.
    app.set_active_cursor_and_mark(DocPos::new(0, 14), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    let _ = app.update(Message::Worker(WorkerEvent::PlatformClipboardMetaChanged {
        has_text: true,
        external_changed: true,
    }));
    assert_eq!(app.clipboard_kind(), ClipboardKind::ExternalUnknown);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID)).is_err());
    }

    // 6. Selection inside read-only BibliographyEntry (even with Text clipboard) -> Copy ONLY!
    let _ = app.update(Message::SelectionFormat(SelectionFormatAction::Copy));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    assert_bib_selection_copy_only(&mut app, vp, bib_idx);
}

#[test]
fn keyboard_ctrl_v_smart_dispatch_and_block_copy_never_pollutes_kill_ring() {
    let vp = Size::new(1100.0, 760.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Beta\n\nGamma");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::SetKeymap(KeymapMode::Cua));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // 1. Inline Ctrl+C records Text and pushes onto kill_ring; Ctrl+V pastes inline.
    app.set_active_cursor_and_mark(DocPos::new(2, 5), Some(DocPos::new(2, 0)));
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::ctrl('c'),
        external_clipboard: None,
    }));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    assert_eq!(app.active_tab_kill_ring().first().map(String::as_str), Some("Gamma"));

    app.set_active_cursor_and_mark(DocPos::new(2, 5), None);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::ctrl('v'),
        external_clipboard: Some("Gamma".into()),
    }));
    assert_eq!(app.inspect_ui_state().active_doc_blocks[2].1, "GammaGamma");

    // 2. Whole-block Ctrl+C captures structured Blocks WITHOUT polluting kill_ring!
    drag_select_full_blocks(&mut app, vp, 0, 1);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::ctrl('c'),
        external_clipboard: None,
    }));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 2 });
    assert_eq!(
        app.active_tab_kill_ring(),
        vec!["Gamma".to_owned()],
        "whole-block Ctrl+C must never push block markdown onto Emacs kill_ring"
    );

    // 3. Choice A3: Ctrl+V while clipboard holds Blocks pastes copied blocks below current block
    //    with "Pasted 2 blocks below" toast.
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::new(folio_core::Key::Escape, folio_core::Modifiers::NONE),
        external_clipboard: None,
    }));
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::ctrl('v'),
        external_clipboard: None,
    }));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Text, "GammaGamma".to_owned()),
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
        ]
    );
    assert_eq!(app.inspect_ui_state().status_toast, "Pasted 2 blocks below");

    // 4. Choice A4: If external_clipboard changed outside Folio, Ctrl+V reconciles to Text and
    //    pastes inline instead of stale blocks!
    app.set_active_cursor_and_mark(DocPos::new(2, 0), None);
    let _ = app.update(Message::Document(DocumentSignal::KeyStroke {
        pane_id: pane.0,
        stroke: KeyStroke::ctrl('v'),
        external_clipboard: Some("EXT ".into()),
    }));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    assert_eq!(app.inspect_ui_state().active_doc_blocks[2].1, "EXT GammaGamma");

    // 5. BlockMenuCut also keeps kill_ring untouched.
    let ring_before = app.active_tab_kill_ring();
    let _ = app.update(Message::BlockMenuCut(pane, 1));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });
    assert_eq!(app.active_tab_kill_ring(), ring_before);
}

#[test]
fn block_menu_shows_paste_blocks_below_only_when_clipboard_holds_blocks() {
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Beta\n\nGamma");

    // 1. Empty clipboard -> BlockMenu hides Paste blocks below.
    open_block_menu(&mut app, 0);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_MENU_PASTE_BELOW_ID)).is_err());
    }
    let _ = app.update(Message::DismissOverlay);

    // 2. Text clipboard -> BlockMenu still hides Paste blocks below.
    app.set_active_cursor_and_mark(DocPos::new(2, 5), Some(DocPos::new(2, 0)));
    let _ = app.update(Message::ContextCopy);
    open_block_menu(&mut app, 0);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_MENU_PASTE_BELOW_ID)).is_err());
    }

    // 3. Block copy -> BlockMenu shows BLOCK_MENU_PASTE_BELOW_ID ("Paste block below") and pastes!
    click_id(&mut app, BLOCK_MENU_COPY_ID);
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });
    open_block_menu(&mut app, 2);
    {
        let mut sim = Simulator::with_size(
            iced::Settings::default(),
            Size::new(1100.0, 760.0),
            app.view(),
        );
        assert!(sim.find(selector::id(BLOCK_MENU_PASTE_BELOW_ID)).is_ok());
        assert!(sim.find("Paste block below").is_ok());
    }
    click_id(&mut app, BLOCK_MENU_PASTE_BELOW_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Alpha".to_owned()),
            (BlockType::Quote, "Beta".to_owned()),
            (BlockType::Text, "Gamma".to_owned()),
            (BlockType::Heading1, "Alpha".to_owned()),
        ]
    );
}

#[test]
fn wordstar_sel_cut_on_selected_blocks_copies_to_block_clipboard_and_deletes() {
    let vp = Size::new(1100.0, 760.0);
    let (_dir, mut app) = boot_app_with_markdown("# One\n\n> Two\n\nThree");
    let _ = app.update(Message::SetKeymap(KeymapMode::WordStar));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    drag_select_full_blocks(&mut app, vp, 0, 1);
    let _ = app.update(Message::WordStarSlot {
        slot: WordStarSlot::SelCut,
        select: false,
        from_mouse: false,
    });
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 2 });
    assert!(app.active_tab_kill_ring().is_empty());
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Three".to_owned())]
    );

    // WordStar EditPaste pastes the 2 cut blocks below the current block.
    let _ = app.update(Message::WordStarSlot {
        slot: WordStarSlot::EditPaste,
        select: false,
        from_mouse: false,
    });
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Three".to_owned()),
            (BlockType::Heading1, "One".to_owned()),
            (BlockType::Quote, "Two".to_owned()),
        ]
    );
}

#[test]
fn inline_paste_from_ui_trims_outer_newlines_and_splits_only_internal_cross_block_newlines() {
    let vp = Size::new(1100.0, 760.0);
    let (_dir, mut app) = boot_app_with_markdown("Hello !");
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // 1. Pasting text with leading/trailing newlines via ContextPasteReady stays strictly inline.
    let _ = app.update(Message::ContextPasteReady(Some("\nworld\n".to_owned())));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![(BlockType::Text, "Hello world!".to_owned())]
    );

    // 2. Pasting partial cross-block text with internal newlines inserts before first newline into
    // the current block and adds plain Text blocks for subsequent pieces without Markdown hijacking.
    app.set_active_cursor_and_mark(DocPos::new(0, 5), None);
    let _ = app.update(Message::ContextPasteReady(Some(
        " alpha\n\n# literal\n- tail".to_owned(),
    )));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Hello alpha".to_owned()),
            (BlockType::Text, "# literal".to_owned()),
            (BlockType::Text, "- tail world!".to_owned()),
        ]
    );
}

#[test]
fn paste_blocks_below_renders_exact_numeric_badge_and_caps_at_99_plus() {
    let phone = Size::new(375.0, 812.0);
    let md: String = (0..105)
        .map(|i| format!("Block item {i}"))
        .collect::<Vec<_>>()
        .join("\n\n");
    let (_dir, mut app) = boot_app_with_markdown(&md);
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);

    // 1. Copy 1 block -> badge shows "1" inside BLOCK_BUBBLE_PASTE_BELOW_ID.
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let btn = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("paste below button (1)")
            .bounds();
        let lbl = sim.find("1").expect("badge '1'").bounds();
        assert!(
            lbl.x >= btn.x && lbl.x + lbl.width <= btn.x + btn.width + 1.0,
            "badge '1' must sit inside BLOCK_BUBBLE_PASTE_BELOW_ID: btn={btn:?}, lbl={lbl:?}"
        );
    }

    // 2. Copy 2 blocks -> badge shows "2" inside BLOCK_BUBBLE_PASTE_BELOW_ID.
    app.select_blocks_in_active_pane(&[0, 1]);
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 2 });
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let btn = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("paste below button (2)")
            .bounds();
        let lbl = sim.find("2").expect("badge '2'").bounds();
        assert!(
            lbl.x >= btn.x && lbl.x + lbl.width <= btn.x + btn.width + 1.0,
            "badge '2' must sit inside BLOCK_BUBBLE_PASTE_BELOW_ID: btn={btn:?}, lbl={lbl:?}"
        );
    }

    // 3. Copy 105 blocks -> badge caps cleanly at "99+" on BOTH Bubble A and Bubble B!
    let all_indices: Vec<usize> = (0..105).collect();
    app.select_blocks_in_active_pane(&all_indices);
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 105 });
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let btn = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("paste below button (99+)")
            .bounds();
        let lbl = sim.find("99+").expect("badge '99+'").bounds();
        assert!(
            lbl.x >= btn.x && lbl.x + lbl.width <= btn.x + btn.width + 1.0,
            "badge '99+' must sit inside BLOCK_BUBBLE_PASTE_BELOW_ID: btn={btn:?}, lbl={lbl:?}"
        );
    }
    app.select_blocks_in_active_pane(&[0, 1]);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok());
        assert!(sim.find("99+").is_ok());
    }
}

fn tap_id_touch(app: &mut FolioApp, size: Size, id: &'static str) {
    let pt = {
        let mut sim = Simulator::with_size(iced::Settings::default(), size, app.view());
        sim.find(selector::id(id))
            .unwrap_or_else(|e| panic!("expected widget id {id:?} to exist: {e:?}"))
            .bounds()
            .center()
    };
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), size, app.view());
        sim.point_at(pt);
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(7),
                position: pt,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(7),
                position: pt,
            }),
        ]);
        sim.into_messages().collect()
    };
    for m in msgs {
        let _ = app.update(m);
    }
}

fn send_named_key(
    app: &mut FolioApp,
    size: Size,
    named: iced::keyboard::key::Named,
    code: iced::keyboard::key::Code,
) {
    let msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), size, app.view());
        let _ = sim.simulate([Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: iced::keyboard::Key::Named(named),
            modified_key: iced::keyboard::Key::Named(named),
            physical_key: iced::keyboard::key::Physical::Code(code),
            location: iced::keyboard::Location::Standard,
            modifiers: iced::keyboard::Modifiers::empty(),
            text: None,
            repeat: false,
        })]);
        sim.into_messages().collect()
    };
    for m in msgs {
        let _ = app.update(m);
    }
}

fn active_block_texts(app: &FolioApp) -> Vec<String> {
    app.inspect_ui_state()
        .active_doc_blocks
        .into_iter()
        .map(|(_, t)| t)
        .collect()
}

fn assert_delete_modal_visible(app: &FolioApp, size: Size, expected_title: &str) {
    assert!(app.is_delete_blocks_confirm_open());
    let mut sim = Simulator::with_size(iced::Settings::default(), size, app.view());
    assert!(sim.find(selector::id(CONFIRM_DELETE_BLOCKS_MODAL_ID)).is_ok());
    assert!(sim.find(expected_title).is_ok());
    assert!(sim.find("You can undo this deletion at any time.").is_ok());
    assert!(sim.find(selector::id(CONFIRM_DELETE_BLOCKS_DONT_ASK_ID)).is_ok());
    assert!(sim.find(selector::id(CONFIRM_DELETE_BLOCKS_CANCEL_ID)).is_ok());
    assert!(sim.find(selector::id(CONFIRM_DELETE_BLOCKS_CONFIRM_ID)).is_ok());
}

#[test]
fn delete_block_confirmation_dialog_respects_cancel_confirm_dont_ask_again_and_settings_toggle() {
    let phone = Size::new(375.0, 812.0);
    let vp = Size::new(1100.0, 760.0);
    let (dir, mut app) =
        boot_app_with_markdown("One\n\nTwo\n\nThree\n\nFour\n\nFive\n\nSix");
    let settings_path = dir.path().join("settings.json");

    assert!(app.settings.confirmations.confirm_block_delete);

    // 1. Bubble A Delete opens "Delete block?"; Cancel keeps all blocks intact.
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert_delete_modal_visible(&app, phone, "Delete block?");
    assert_eq!(active_block_texts(&app).len(), 6);
    click_id_at_size(&mut app, phone, CONFIRM_DELETE_BLOCKS_CANCEL_ID);
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(active_block_texts(&app).len(), 6);

    // 2. Bubble B (compact/mobile) with 2 blocks selected -> "Delete 2 blocks?"; Cancel preserves selection & blocks!
    drag_select_full_blocks(&mut app, phone, 0, 1);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert_delete_modal_visible(&app, phone, "Delete 2 blocks?");
    click_id_at_size(&mut app, phone, CONFIRM_DELETE_BLOCKS_CANCEL_ID);
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(active_block_texts(&app).len(), 6);
    assert_eq!(app.active_selected_block_count(), 2);

    // 3. Re-click Delete and confirm via button -> deletes both selected blocks.
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    click_id_at_size(&mut app, phone, CONFIRM_DELETE_BLOCKS_CONFIRM_ID);
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(active_block_texts(&app), vec!["Three", "Four", "Five", "Six"]);

    // 4. Desktop bare gutter BlockMenu Delete ALSO triggers confirmation; checking "Don't ask again"
    //    and confirming persists confirm_block_delete = false to settings.json!
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    open_block_menu(&mut app, 0);
    click_id_at_size(&mut app, vp, BLOCK_MENU_DELETE_ID);
    assert!(app.is_delete_blocks_confirm_open());
    click_id_at_size(&mut app, vp, CONFIRM_DELETE_BLOCKS_DONT_ASK_ID);
    click_id_at_size(&mut app, vp, CONFIRM_DELETE_BLOCKS_CONFIRM_ID);
    assert!(!app.is_delete_blocks_confirm_open());
    assert!(!app.settings.confirmations.confirm_block_delete);
    assert!(
        !AppSettings::load_from_path(&settings_path)
            .confirmations
            .confirm_block_delete,
        "confirm_block_delete = false must be persisted to settings.json"
    );
    assert_eq!(active_block_texts(&app), vec!["Four", "Five", "Six"]);

    // 5. Subsequent Delete tap on mobile Bubble B deletes immediately WITHOUT opening a confirmation dialog!
    let _ = app.update(Message::WindowResized(phone));
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    drag_select_full_blocks(&mut app, phone, 0, 0);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(active_block_texts(&app), vec!["Five", "Six"]);

    // 6. Re-enabling SETTINGS_CONFIRM_BLOCK_DELETE_ID in Settings -> Writing restores the dialog!
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.update(Message::OpenSettingsTab(SettingsTab::Writing));
    click_id_at_size(&mut app, vp, SETTINGS_CONFIRM_BLOCK_DELETE_ID);
    assert!(app.settings.confirmations.confirm_block_delete);
    assert!(AppSettings::load_from_path(&settings_path).confirmations.confirm_block_delete);
    let _ = app.update(Message::CloseSettings);

    // 7. Escape dismisses the modal without deleting, and Enter confirms it!
    let _ = app.update(Message::WindowResized(phone));
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    drag_select_full_blocks(&mut app, phone, 0, 0);
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert!(app.is_delete_blocks_confirm_open());
    send_named_key(
        &mut app,
        phone,
        iced::keyboard::key::Named::Escape,
        iced::keyboard::key::Code::Escape,
    );
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(active_block_texts(&app).len(), 2);

    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert!(app.is_delete_blocks_confirm_open());
    send_named_key(
        &mut app,
        phone,
        iced::keyboard::key::Named::Enter,
        iced::keyboard::key::Code::Enter,
    );
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(active_block_texts(&app).len(), 1);
}

#[test]
fn no_duplicate_buttons_in_block_menu_and_insert_picker_when_bubble_exposes_actions() {
    let phone = Size::new(375.0, 812.0);
    let desktop = Size::new(1100.0, 760.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Beta\n\nGamma");
    let pane = app.inspect_ui_state().focused_pane;

    // Copy 1 block so clipboard holds Blocks { count: 1 }.
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });

    // 1. Phone (Bubble A active): opening BlockMenu from Bubble A omits all 5 duplicate actions!
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    let grip_pt = {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        sim.find(selector::id("block-drag-gripper"))
            .expect("Bubble A gripper")
            .bounds()
            .center()
    };
    let tap_msgs: Vec<Message> = {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        sim.point_at(grip_pt);
        let _ = sim.simulate([
            Event::Touch(touch::Event::FingerPressed {
                id: touch::Finger(1),
                position: grip_pt,
            }),
            Event::Touch(touch::Event::FingerLifted {
                id: touch::Finger(1),
                position: grip_pt,
            }),
        ]);
        sim.into_messages().collect()
    };
    for m in tap_msgs {
        let _ = app.update(m);
    }
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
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
                "BlockMenu opened from Bubble A on phone must omit duplicate button {dup:?}"
            );
        }
        assert!(sim.find("Duplicate").is_err());
    }
    let _ = app.update(Message::DismissOverlay);

    // 2. Phone (Bubble A active) + Blocks clipboard -> InsertPicker omits duplicate Paste button!
    click_id_at_size(&mut app, phone, BLOCK_INSERT_BOTTOM_BUTTON_ID);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(sim.find("Insert block").is_ok());
        assert!(
            sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_err(),
            "InsertPicker opened from Bubble A with Blocks clipboard must omit duplicate Paste row"
        );
    }
    // External clipboard (ExternalUnknown) STILL shows Paste in InsertPicker on phone!
    let _ = app.update(Message::Worker(WorkerEvent::PlatformClipboardMetaChanged {
        has_text: true,
        external_changed: true,
    }));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(
            sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok(),
            "InsertPicker must still show external clipboard paste when clipboard is not Blocks"
        );
    }
    let _ = app.update(Message::DismissOverlay);

    // 3. Desktop with blocks selected (NO Bubble B on wide desktop!) -> BlockMenu & InsertPicker SHOW actions!
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    let _ = app.update(Message::WindowResized(desktop));
    // Clear touch flag via mouse LeftPressed (inside drag_select_full_blocks).
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    drag_select_full_blocks(&mut app, desktop, 0, 1);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_err(),
            "wide desktop pointer must NOT show floating Bubble B when blocks are selected"
        );
    }
    open_block_menu(&mut app, 0);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(sim.find("2 blocks selected").is_ok());
        assert!(
            sim.find(selector::id(BLOCK_MENU_COPY_ID)).is_ok(),
            "wide desktop multi-block BlockMenu must expose Copy since Bubble B is hidden on desktop"
        );
        assert!(sim.find(selector::id(BLOCK_MENU_CUT_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_MENU_PASTE_BELOW_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_MENU_DELETE_ID)).is_ok());
    }
    let _ = app.update(Message::DismissOverlay);
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "Escape on wide desktop multi-block BlockMenu must preserve selected_blocks"
    );
    let _ = app.update(Message::OpenInsertPicker(pane, 2, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(sim.find("Insert block").is_ok());
        assert!(
            sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok(),
            "wide desktop InsertPicker must expose Paste blocks row even with selected_blocks"
        );
    }
    let _ = app.update(Message::DismissOverlay);

    // 4. Wide desktop bare gutter hover (no bubble, no selected_blocks) -> BlockMenu & InsertPicker SHOW them!
    let _ = app.update(Message::Document(DocumentSignal::LeftPressed {
        pane_id: pane.0,
        local_x: 100.0,
        local_y: 80.0,
        viewport_width: desktop.width,
    }));
    let _ = app.update(Message::Document(DocumentSignal::LeftReleased { pane_id: pane.0 }));
    assert_eq!(app.active_selected_block_count(), 0);
    open_block_menu(&mut app, 0);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        let copy = sim.find(selector::id(BLOCK_MENU_COPY_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(BLOCK_MENU_CUT_ID)).expect("Cut").bounds();
        let paste = sim
            .find(selector::id(BLOCK_MENU_PASTE_BELOW_ID))
            .expect("Paste blocks below")
            .bounds();
        let del = sim.find(selector::id(BLOCK_MENU_DELETE_ID)).expect("Delete").bounds();
        assert!(
            copy.y < cut.y && cut.y < paste.y && paste.y < del.y,
            "wide desktop bare-gutter BlockMenu must order Copy < Cut < Paste blocks below < Delete"
        );
        assert!(
            sim.find(selector::id("block-menu-duplicate")).is_err()
                && sim.find("Duplicate").is_err(),
            "wide desktop bare-gutter BlockMenu must not expose the removed Duplicate row"
        );
    }
    let _ = app.update(Message::DismissOverlay);

    let _ = app.update(Message::OpenInsertPicker(pane, 3, 120.0, 200.0));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok(),
            "wide desktop bare-gutter InsertPicker must expose Paste blocks row"
        );
    }
}

#[test]
fn bubble_b_inline_paste_replaces_selected_blocks_and_clears_selection_while_guarding_non_contiguous() {
    let vp = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\n> Beta\n\nGamma\n\n---\n\nDelta");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // Copy inline text "Replaced" so clipboard holds ClipboardKind::Text.
    app.set_active_cursor_and_mark(DocPos::new(2, 5), Some(DocPos::new(2, 0)));
    let _ = app.update(Message::ContextCopy);
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);

    // 1. Select 1 normal block -> Bubble B shows inline Paste between Cut and Delete; clicking it
    //    replaces that block's text inline and clears selected_blocks.
    drag_select_full_blocks(&mut app, vp, 2, 2);
    assert_eq!(app.active_selected_block_count(), 1);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let cut = sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).expect("Cut").bounds();
        let paste = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID))
            .expect("Bubble B inline Paste for 1 selected block")
            .bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("Delete").bounds();
        assert!(cut.x < paste.x && paste.x < del.x);
    }
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_PASTE_INLINE_ID);
    let _ = app.update(Message::ContextPasteReady(Some("Replaced single".into())));
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "Bubble B inline Paste must clear selected_blocks"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks[2],
        (BlockType::Text, "Replaced single".to_owned())
    );

    // 2. Select 2 contiguous blocks (0..=1) -> clicking Bubble B inline Paste replaces BOTH blocks
    //    inline (collapsing into block 0's type) and clears selected_blocks.
    drag_select_full_blocks(&mut app, vp, 0, 1);
    assert_eq!(app.active_selected_block_count(), 2);
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_PASTE_INLINE_ID);
    let _ = app.update(Message::ContextPasteReady(Some("Merged heading".into())));
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "Bubble B multi-block inline Paste must clear selected_blocks"
    );
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Merged heading".to_owned()),
            (BlockType::Text, "Replaced single".to_owned()),
            (BlockType::Divider, String::new()),
            (BlockType::Text, "Delta".to_owned()),
        ]
    );

    // 3. Non-contiguous selected blocks ({0, 3}) hide inline Paste on Bubble B!
    app.select_blocks_in_active_pane(&[0, 3]);
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok());
        assert!(
            sim.find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID)).is_err(),
            "non-contiguous Shift-clicked blocks must hide inline Paste on Bubble B"
        );
    }

    // 4. Sole Divider selected hides inline Paste on Bubble B!
    app.select_blocks_in_active_pane(&[2]);
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok());
        assert!(
            sim.find(selector::id(BLOCK_BUBBLE_PASTE_INLINE_ID)).is_err(),
            "sole Divider selection must hide inline Paste on Bubble B"
        );
    }

    // 5. Message::BlockMenuDuplicate still duplicates blocks even though Duplicate was removed
    //    from floating bubbles and BlockMenu.
    let before_dup = app.inspect_ui_state().active_doc_blocks.len();
    let _ = app.update(Message::BlockMenuDuplicate(pane, 0));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks.len(),
        before_dup + 1,
        "Message::BlockMenuDuplicate must stay intact and working"
    );
}

#[test]
fn bubble_c_cross_block_selection_pastes_blocks_below_end_block_and_clears_selection() {
    let vp = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_markdown("Alpha one two\n\nBeta three four\n\nGamma five six");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(vp));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);

    // Copy 2 blocks (0..=1) so clipboard holds Blocks { count: 2 }.
    app.select_blocks_in_active_pane(&[0, 1]);
    let _ = app.update(Message::BlockMenuCopy(pane, 0));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 2 });

    // Create a partial cross-block inline selection from block 0 to block 1 (sel.end.block = 1).
    app.set_active_cursor_and_mark(DocPos::new(1, 4), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(vp.width, vp.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), vp, app.view());
        let copy = sim.find(selector::id(SELECTION_COPY_BUTTON_ID)).expect("Copy").bounds();
        let cut = sim.find(selector::id(SELECTION_CUT_BUTTON_ID)).expect("Cut").bounds();
        let paste_below = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Paste blocks below on cross-block Bubble C")
            .bounds();
        assert!(copy.x < cut.x && cut.x < paste_below.x);
        assert!(sim.find("2").is_ok());
        assert!(sim.find(selector::id(SELECTION_PASTE_BUTTON_ID)).is_err());
    }

    // Clicking Paste blocks below inserts both copied blocks right below sel.end.block (index 2)
    // and clears the text selection.
    click_id_at_size(&mut app, vp, BLOCK_BUBBLE_PASTE_BELOW_ID);
    assert!(app.active_tab_cursor_and_mark().is_some_and(|(_, m)| m.is_none()));
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Text, "Alpha one two".to_owned()),
            (BlockType::Text, "Beta three four".to_owned()),
            (BlockType::Text, "Alpha one two".to_owned()),
            (BlockType::Text, "Beta three four".to_owned()),
            (BlockType::Text, "Gamma five six".to_owned()),
        ]
    );
}

#[test]
fn sole_metadata_bubble_omits_copy_cut_and_shows_only_paste_blocks_when_blocks_copied() {
    let phone = Size::new(375.0, 812.0);
    let (_dir, mut app) = boot_app_with_markdown("---\ntitle: Doc\n---\n\nBody paragraph.");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(phone));
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);

    // 1. Empty clipboard on sole DocumentMetadata (Bubble A): `[ ⋮⋮ | Delete | + ]` with no Copy/Cut/Paste
    //    and width matching the 2-divider footprint (no double divider).
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let pill = sim
            .find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID))
            .expect("Bubble A on sole DocumentMetadata")
            .bounds();
        let expected_w = folio_ui::kit::with_touch_density(
            app.responsive_metrics().touch_density,
            || {
                block_action_bubble_size(BlockBubbleFootprint {
                    has_copy_cut: false,
                    paste: BlockBubblePasteFootprint::None,
                })
                .width
            },
        );
        assert!(
            (pill.width - expected_w).abs() <= 2.0,
            "sole metadata Bubble A width ({}) must match 2-divider footprint ({expected_w}) with no double divider",
            pill.width
        );
        for forbidden in [
            BLOCK_BUBBLE_COPY_ID,
            BLOCK_BUBBLE_CUT_ID,
            "block-bubble-duplicate",
            BLOCK_BUBBLE_PASTE_INLINE_ID,
            BLOCK_BUBBLE_PASTE_BELOW_ID,
        ] {
            assert!(sim.find(selector::id(forbidden)).is_err());
        }
        let grip = sim.find(selector::id("block-drag-gripper")).expect("grip").bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
        let ins = sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).expect("ins").bounds();
        assert!(grip.x < del.x && del.x < ins.x);
    }

    // 2. Blocks clipboard on sole DocumentMetadata (Bubble A + Bubble B): `[ ⋮⋮ | 📋↓1 | Delete | + ]`.
    let _ = app.update(Message::BlockMenuCopy(pane, 1));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 1 });
    app.set_active_cursor_and_mark(DocPos::new(0, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let grip = sim.find(selector::id("block-drag-gripper")).expect("grip").bounds();
        let paste_below = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Paste blocks below on sole metadata Bubble A")
            .bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
        let ins = sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).expect("ins").bounds();
        assert!(
            grip.x < paste_below.x && paste_below.x + paste_below.width < del.x && del.x < ins.x,
            "sole metadata Bubble A with Blocks clipboard must order grip < paste_below < delete < insert"
        );
        assert!(sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).is_err());
    }

    app.select_blocks_in_active_pane(&[0]);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        let grip = sim.find(selector::id(MULTI_BLOCK_GRIPPER_ID)).expect("grip").bounds();
        let paste_below = sim
            .find(selector::id(BLOCK_BUBBLE_PASTE_BELOW_ID))
            .expect("Paste blocks below on sole metadata Bubble B")
            .bounds();
        let del = sim.find(selector::id(BLOCK_BUBBLE_DELETE_ID)).expect("del").bounds();
        let ins = sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).expect("ins").bounds();
        assert!(
            grip.x < paste_below.x && paste_below.x + paste_below.width < del.x && del.x < ins.x,
            "sole metadata Bubble B with Blocks clipboard must order grip < paste_below < delete < insert"
        );
        assert!(sim.find(selector::id(BLOCK_BUBBLE_COPY_ID)).is_err());
        assert!(sim.find(selector::id(BLOCK_BUBBLE_CUT_ID)).is_err());
    }
}

#[test]
fn regression_desktop_hover_insert_bar_stays_visible_with_selected_blocks_and_hidden_on_mobile_bubble_b() {
    let desktop = Size::new(1100.0, 760.0);
    let phone = Size::new(390.0, 844.0);
    let (_dir, mut app) = boot_app_with_markdown("First block.\n\nSecond block.");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(desktop));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);

    // Wide desktop pointer with selected_blocks: NO Bubble B, desktop hover top insert bar stays available.
    app.select_blocks_in_active_pane(&[0]);
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    let br0 = app
        .render_pane_frame(pane, desktop.width, desktop.height)
        .expect("render pane frame")
        .block_rects
        .into_iter()
        .find(|br| br.block_idx == 0)
        .expect("block 0 visible");
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::new(br0, folio_ui::BlockInsertEdge::Top)),
        pointer_window_y: br0.y,
    }));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_err(),
            "Bubble B must NOT render on wide desktop pointer"
        );
        assert!(
            sim.find(selector::id(folio_ui::BLOCK_INSERT_TOP_BUTTON_ID)).is_ok(),
            "desktop hover top insert bar stays available on wide desktop pointer"
        );
    }

    // Compact/mobile viewport with Bubble B active -> Bubble B renders and suppresses hover top insert bar.
    let _ = app.update(Message::WindowResized(phone));
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    let br0_phone = app
        .render_pane_frame(pane, phone.width, phone.height)
        .expect("render phone frame")
        .block_rects
        .into_iter()
        .find(|br| br.block_idx == 0)
        .expect("block 0 visible on phone");
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::new(
            br0_phone,
            folio_ui::BlockInsertEdge::Top,
        )),
        pointer_window_y: br0_phone.y,
    }));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(
            sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok(),
            "Bubble B must render on compact/mobile viewport"
        );
        assert!(
            sim.find(selector::id(folio_ui::BLOCK_INSERT_TOP_BUTTON_ID)).is_err(),
            "hover top insert bar must stay suppressed while Bubble B exposes + on mobile"
        );
    }
}

#[test]
fn regression_desktop_gutter_delete_cancel_clears_temporary_highlight_and_keeps_block_menu_rows() {
    use folio_ui::app::CONFIRM_DELETE_BLOCKS_CANCEL_ID;

    let desktop = Size::new(1280.0, 800.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\nSecond paragraph.\n\nThird paragraph.");
    let _ = app.update(Message::WindowResized(desktop));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);

    // 1. Open BlockMenu from bare desktop gutter on unselected block 1 -> click Delete -> click Cancel.
    open_block_menu(&mut app, 1);
    assert_eq!(app.active_selected_block_count(), 1);
    click_id_at_size(&mut app, desktop, BLOCK_MENU_DELETE_ID);
    assert!(app.is_delete_blocks_confirm_open());

    click_id_at_size(&mut app, desktop, CONFIRM_DELETE_BLOCKS_CANCEL_ID);
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "cancelling Delete opened from bare desktop gutter BlockMenu must clear temporary single-block highlight"
    );
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_err(),
            "Bubble B must NOT appear after cancelling Delete from bare desktop gutter BlockMenu"
        );
    }

    // 2. Reopening BlockMenu from bare desktop gutter must still expose Copy, Cut, Delete (never shifted).
    open_block_menu(&mut app, 1);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(BLOCK_MENU_COPY_ID)).is_ok(),
            "reopened bare-gutter BlockMenu after Delete -> Cancel must still show Copy"
        );
        assert!(sim.find(selector::id(BLOCK_MENU_CUT_ID)).is_ok());
        assert!(sim.find(selector::id(BLOCK_MENU_DELETE_ID)).is_ok());
    }

    // 3. Same guarantee when dismissing ConfirmDeleteBlocks with Escape (DismissOverlay).
    click_id_at_size(&mut app, desktop, BLOCK_MENU_DELETE_ID);
    assert!(app.is_delete_blocks_confirm_open());
    let _ = app.update(Message::DismissOverlay);
    assert!(!app.is_delete_blocks_confirm_open());
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "Escape on ConfirmDeleteBlocks opened from bare desktop gutter BlockMenu must clear temporary highlight"
    );
}

#[test]
fn regression_bubble_b_preserves_selection_across_block_menu_escape_delete_cancel_and_copy() {
    use folio_ui::app::CONFIRM_DELETE_BLOCKS_CANCEL_ID;

    let phone = Size::new(375.0, 812.0);
    let (_dir, mut app) = boot_app_with_markdown("First block.\n\nSecond block.\n\nThird block.");
    let _ = app.update(Message::WindowResized(phone));
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);

    // 1. On compact/touch viewport, select blocks 0..=1 so Bubble B is active -> click Bubble B gripper -> Escape preserves {0, 1}.
    drag_select_full_blocks(&mut app, phone, 0, 1);
    assert_eq!(app.active_selected_block_count(), 2);
    click_id_at_size(&mut app, phone, MULTI_BLOCK_GRIPPER_ID);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(sim.find("2 blocks selected").is_ok());
    }
    let _ = app.update(Message::DismissOverlay);
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "Escape on BlockMenu opened from Bubble B must preserve the user's selected_blocks"
    );
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(
            sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_ok(),
            "Bubble B must remain mounted after Escape on its BlockMenu"
        );
    }

    // 2. Bubble B -> Delete -> Cancel (and Escape) preserves {0, 1} and keeps Bubble B mounted.
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    assert!(app.is_delete_blocks_confirm_open());
    click_id_at_size(&mut app, phone, CONFIRM_DELETE_BLOCKS_CANCEL_ID);
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "Cancel on Delete dialog opened from Bubble B must preserve selected_blocks"
    );
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_DELETE_ID);
    let _ = app.update(Message::DismissOverlay);
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "Escape on Delete dialog opened from Bubble B must preserve selected_blocks"
    );

    // 3. Bubble B -> Copy preserves {0, 1} and immediately shows badged Paste blocks below ('2') in place!
    click_id_at_size(&mut app, phone, BLOCK_BUBBLE_COPY_ID);
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 2 });
    assert_eq!(
        app.active_selected_block_count(),
        2,
        "clicking Copy on Bubble B must keep selected_blocks alive so Paste blocks below updates in place"
    );
    assert_bubble_b_homologous_order(
        &app,
        phone,
        BLOCK_BUBBLE_PASTE_BELOW_ID,
        BLOCK_BUBBLE_PASTE_INLINE_ID,
        Some("2"),
    );

    // 4. Mobile Bubble A -> gripper -> Escape STILL clears temporary single-block highlight so Bubble A returns.
    app.set_active_cursor_and_mark(DocPos::new(1, 0), None);
    let _ = app.pump_focused_pane_frame(phone.width, phone.height);
    assert_eq!(app.active_selected_block_count(), 0);
    tap_id_touch(&mut app, phone, "block-drag-gripper");
    assert_eq!(app.active_selected_block_count(), 1);
    let _ = app.update(Message::DismissOverlay);
    assert_eq!(
        app.active_selected_block_count(),
        0,
        "Escape on BlockMenu opened from Bubble A must clear temporary highlight so Bubble A returns"
    );
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), phone, app.view());
        assert!(sim.find(selector::id(ACTIVE_BLOCK_HANDLE_PILL_ID)).is_ok());
        assert!(sim.find(selector::id(MULTI_BLOCK_SELECTION_PILL_ID)).is_err());
    }
}

#[test]
fn regression_convert_to_metadata_confirm_centers_over_target_block_column_on_desktop() {
    use folio_ui::app::CONVERT_METADATA_CONFIRM_POPUP_ID;

    let desktop = Size::new(1280.0, 800.0);
    let (_dir, mut app) = boot_app_with_markdown("# Alpha\n\nTarget paragraph for metadata.");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(desktop));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);

    let br1 = app
        .render_pane_frame(pane, desktop.width, desktop.height)
        .expect("render pane frame")
        .block_rects
        .into_iter()
        .find(|br| br.block_idx == 1)
        .expect("block 1 visible");
    let block_center_x = br1.x + br1.width * 0.5;

    // Open BlockMenu from left-margin gutter on block 1 and request Turn into Metadata.
    let _ = app.update(Message::BlockGripperPress(
        pane,
        1,
        (br1.x - 4.0).max(44.0),
        br1.grip_y,
    ));
    let _ = app.update(Message::BlockDragRelease);
    let _ = app.update(Message::BlockMenuConvert(
        pane,
        1,
        BlockType::DocumentMetadata,
    ));
    assert!(app.is_confirm_convert_to_metadata_open());

    let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
    let popup = sim
        .find(selector::id(CONVERT_METADATA_CONFIRM_POPUP_ID))
        .expect("ConvertToMetadata confirm popup")
        .bounds();
    let popup_center_x = popup.x + popup.width * 0.5;
    assert!(
        (popup_center_x - block_center_x).abs() <= 40.0,
        "ConvertToMetadata confirm popup center ({popup_center_x}) must align over target block center ({block_center_x}), not left margin (popup={popup:?}, br1={br1:?})"
    );
}

#[test]
fn regression_desktop_hover_insert_bar_stays_suppressed_while_bubble_c_is_active() {
    let desktop = Size::new(1280.0, 800.0);
    let (_dir, mut app) = boot_app_with_markdown("First paragraph with words.\n\nSecond block.");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(desktop));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);

    // Inline partial selection opens Bubble C on desktop.
    app.set_active_cursor_and_mark(DocPos::new(0, 15), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    let br0 = app
        .render_pane_frame(pane, desktop.width, desktop.height)
        .expect("render pane frame")
        .block_rects
        .into_iter()
        .find(|br| br.block_idx == 0)
        .expect("block 0 visible");
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::new(
            br0,
            folio_ui::BlockInsertEdge::Bottom,
        )),
        pointer_window_y: br0.y + br0.height,
    }));

    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(SELECTION_BOLD_BUTTON_ID)).is_ok(),
            "desktop formatting-only Bubble C must stay visible for inline prose selection"
        );
        for omitted in [
            SELECTION_COPY_BUTTON_ID,
            SELECTION_CUT_BUTTON_ID,
            SELECTION_PASTE_BUTTON_ID,
            BLOCK_BUBBLE_PASTE_BELOW_ID,
        ] {
            assert!(
                sim.find(selector::id(omitted)).is_err(),
                "desktop Bubble C must omit clipboard button {omitted:?}"
            );
        }
        assert!(
            sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).is_err(),
            "desktop hover + insert bar must stay suppressed while Bubble C is open"
        );
    }

    // Non-formattable partial cross-block selection on wide desktop hides Bubble C completely!
    app.set_active_cursor_and_mark(DocPos::new(1, 6), Some(DocPos::new(0, 6)));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(SELECTION_TOOLBAR_ID)).is_err(),
            "wide desktop must hide Bubble C completely when inline formatting is unavailable"
        );
    }

    // Clear inline selection -> desktop hover + insert bar returns cleanly.
    app.set_active_cursor_and_mark(DocPos::new(0, 6), None);
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);
    let _ = app.update(Message::Document(folio_ui::DocumentSignal::HoverChanged {
        pane_id: pane.0,
        hovered: Some(folio_ui::HoveredBlock::new(
            br0,
            folio_ui::BlockInsertEdge::Bottom,
        )),
        pointer_window_y: br0.y + br0.height,
    }));
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(BLOCK_INSERT_BOTTOM_BUTTON_ID)).is_ok(),
            "desktop hover + insert bar must reappear once Bubble C closes"
        );
    }
}

#[test]
fn regression_insert_picker_none_clipboard_read_preserves_in_app_copied_blocks() {
    let desktop = Size::new(1280.0, 800.0);
    let (_dir, mut app) = boot_app_with_markdown("# Notes\n\n> Quoted one\n\nSecond paragraph.\n\nThird paragraph.");
    let pane = app.inspect_ui_state().focused_pane;
    let _ = app.update(Message::WindowResized(desktop));
    let _ = app.pump_focused_pane_frame(desktop.width, desktop.height);

    // 1. Copy 2 blocks (Quote + Second paragraph) via desktop multi-block BlockMenu.
    drag_select_full_blocks(&mut app, desktop, 1, 2);
    open_block_menu(&mut app, 1);
    click_id_at_size(&mut app, desktop, BLOCK_MENU_COPY_ID);
    assert_eq!(app.clipboard_kind(), ClipboardKind::Blocks { count: 2 });

    // 2. Open InsertPicker and receive `InsertPickerClipboardLoaded(None)` (Wayland transient
    //    read failure / no-seat headless session) -> must preserve in-app Blocks { count: 2 }!
    let _ = app.update(Message::OpenInsertPicker(pane, 3, 240.0, 260.0));
    let _ = app.update(Message::InsertPickerClipboardLoaded(None));
    assert_eq!(
        app.clipboard_kind(),
        ClipboardKind::Blocks { count: 2 },
        "None clipboard read must not wipe Folio's own in-app copied blocks"
    );
    {
        let mut sim = Simulator::with_size(iced::Settings::default(), desktop, app.view());
        assert!(
            sim.find(selector::id(INSERT_PICKER_PASTE_BUTTON_ID)).is_ok(),
            "InsertPicker must still offer Paste 2 blocks when OS read returns None"
        );
        assert!(sim.find("Paste 2 blocks").is_ok());
    }
    click_id_at_size(&mut app, desktop, INSERT_PICKER_PASTE_BUTTON_ID);
    assert_eq!(
        app.inspect_ui_state().active_doc_blocks,
        vec![
            (BlockType::Heading1, "Notes".to_owned()),
            (BlockType::Quote, "Quoted one".to_owned()),
            (BlockType::Text, "Second paragraph.".to_owned()),
            (BlockType::Quote, "Quoted one".to_owned()),
            (BlockType::Text, "Second paragraph.".to_owned()),
            (BlockType::Text, "Third paragraph.".to_owned()),
        ]
    );

    // 3. When OS clipboard definitively reports DIFFERENT text, InsertPicker switches to external text
    //    and a subsequent None probe on that external text clears back to Empty.
    let _ = app.update(Message::OpenInsertPicker(pane, 6, 240.0, 260.0));
    let _ = app.update(Message::InsertPickerClipboardLoaded(Some(
        "External paragraph".into(),
    )));
    assert_eq!(app.clipboard_kind(), ClipboardKind::Text);
    let _ = app.update(Message::InsertPickerClipboardLoaded(None));
    assert_eq!(
        app.clipboard_kind(),
        ClipboardKind::Empty,
        "None clipboard read must still clear external clipboard state when last_written_text is None"
    );
}
