//! Unified mutually exclusive overlay and drag state machines for `FolioApp`.
//!
//! Storing all dismissable overlays, modals, menus, and inline popups in one `ActiveOverlay` enum
//! and both active pointer drags in one `ActiveDrag` enum makes simultaneous overlays and
//! simultaneous drags unrepresentable by construction.

use super::close_confirm_ops::DeleteBlocksConfirmState;
use super::{
    AutocompleteState, BlockDragState, BlockMenuState, CitationEditorState, ContextMenuState,
    ConvertToMetadataConfirmState, DraggedTab, EditEntityModalState, FileMenuSubmenu, FolioApp,
    InsertPickerState, KillRingPickerState, Message, UnsavedChangesDialogState, block_export,
    margin_comments, palette_view, publish_ops,
};
use iced::Task;

/// Exhaustive lifecycle scope of an `ActiveOverlay` variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayScope {
    None,
    PanePopup,
    WindowModal,
}

/// Exhaustive editor input policy while an `ActiveOverlay` variant is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverlayEditorInput {
    /// No overlay open: editor receives keyboard, drag gripper, and selection toolbar.
    Full,
    /// Inline autocomplete: editor keeps keyboard and drag gripper; selection toolbar hidden.
    AutocompleteOnly,
    /// Block menu: editor keyboard blocked; drag gripper stays active for Shift-click selection.
    BlockMenuGripper,
    /// Selection link editor: rendered inside the floating selection toolbar; keyboard blocked.
    InlineSelectionToolbar,
    /// Modal or menu: blocks editor keyboard, drag gripper, and selection toolbar.
    Blocked,
}

/// Single authoritative policy descriptor for every `ActiveOverlay` variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OverlayDescriptor {
    pub scope: OverlayScope,
    pub editor_input: OverlayEditorInput,
    pub refocuses_editor_on_dismiss: bool,
}

/// Single mutually exclusive dismissable overlay, modal, menu, or inline popup.
#[derive(Default)]
pub(crate) enum ActiveOverlay {
    #[default]
    None,
    /// Settings modal (active tab persists on `ChromeState::settings_tab`).
    /// `compact_detail_open` lives inside this variant so closing Settings through any path
    /// makes stale compact detail state unrepresentable by construction.
    Settings {
        compact_detail_open: bool,
    },
    FileMenu(FileMenuSubmenu),
    CommandPalette(palette_view::CommandPaletteState),
    CitationEditor(Box<CitationEditorState>),
    EditEntity(Box<EditEntityModalState>),
    SessionTimerPopover,
    UpdatePopover,
    KillRingPicker(KillRingPickerState),
    ContextMenu(Box<ContextMenuState>),
    InsertPicker(InsertPickerState),
    BlockMenu(BlockMenuState),
    BlockExportMenu(block_export::BlockExportMenuState),
    Autocomplete(Box<AutocompleteState>),
    UnicodePicker(super::unicode_picker_ops::UnicodePickerState),
    CommentEditor(Box<margin_comments::CommentEditorState>),
    ConfirmConvertToMetadata(ConvertToMetadataConfirmState),
    ConfirmDeleteBlocks(DeleteBlocksConfirmState),
    UnsavedChangesConfirm(UnsavedChangesDialogState),
    SelectionLinkEditor {
        url: String,
    },
    Publish(Box<publish_ops::PublishDialogState>),
    SubstackWizard(Box<super::substack_ops::SubstackWizardState>),
}

impl ActiveOverlay {
    /// Exhaustive classification for every `ActiveOverlay` variant (no wildcard arms).
    pub(super) fn descriptor(&self) -> OverlayDescriptor {
        match self {
            Self::None => OverlayDescriptor {
                scope: OverlayScope::None,
                editor_input: OverlayEditorInput::Full,
                refocuses_editor_on_dismiss: false,
            },
            Self::Autocomplete(_) => OverlayDescriptor {
                scope: OverlayScope::PanePopup,
                editor_input: OverlayEditorInput::AutocompleteOnly,
                refocuses_editor_on_dismiss: false,
            },
            Self::BlockMenu(_) => OverlayDescriptor {
                scope: OverlayScope::PanePopup,
                editor_input: OverlayEditorInput::BlockMenuGripper,
                refocuses_editor_on_dismiss: true,
            },
            Self::SelectionLinkEditor { .. } => OverlayDescriptor {
                scope: OverlayScope::PanePopup,
                editor_input: OverlayEditorInput::InlineSelectionToolbar,
                refocuses_editor_on_dismiss: true,
            },
            Self::InsertPicker(_)
            | Self::UnicodePicker(_)
            | Self::ContextMenu(_)
            | Self::BlockExportMenu(_)
            | Self::CommentEditor(_) => OverlayDescriptor {
                scope: OverlayScope::PanePopup,
                editor_input: OverlayEditorInput::Blocked,
                refocuses_editor_on_dismiss: true,
            },
            Self::CommandPalette(_)
            | Self::Settings { .. }
            | Self::FileMenu(_)
            | Self::CitationEditor(_)
            | Self::EditEntity(_)
            | Self::SessionTimerPopover
            | Self::UpdatePopover
            | Self::KillRingPicker(_)
            | Self::ConfirmConvertToMetadata(_)
            | Self::ConfirmDeleteBlocks(_)
            | Self::UnsavedChangesConfirm(_)
            | Self::Publish(_)
            | Self::SubstackWizard(_) => OverlayDescriptor {
                scope: OverlayScope::WindowModal,
                editor_input: OverlayEditorInput::Blocked,
                refocuses_editor_on_dismiss: true,
            },
        }
    }

    /// Exhaustive `GlobalShortcutLayer` classification for every `ActiveOverlay` variant.
    pub(super) fn shortcut_state(&self) -> super::ShortcutOverlayState {
        match self {
            Self::None => super::ShortcutOverlayState::None,
            Self::CommandPalette(_) | Self::InsertPicker(_) | Self::UnicodePicker(_) => {
                super::ShortcutOverlayState::PaletteLike {
                    empty_block_menu: false,
                }
            }
            Self::BlockMenu(menu) => super::ShortcutOverlayState::PaletteLike {
                empty_block_menu: menu.query.is_empty(),
            },
            Self::Settings { .. } => super::ShortcutOverlayState::SettingsModal,
            Self::CitationEditor(_)
            | Self::EditEntity(_)
            | Self::KillRingPicker(_)
            | Self::ConfirmConvertToMetadata(_)
            | Self::ConfirmDeleteBlocks(_)
            | Self::UnsavedChangesConfirm(_)
            | Self::Publish(_)
            | Self::SubstackWizard(_) => super::ShortcutOverlayState::BlockingModal,
            Self::FileMenu(_)
            | Self::SessionTimerPopover
            | Self::UpdatePopover
            | Self::ContextMenu(_)
            | Self::BlockExportMenu(_)
            | Self::Autocomplete(_)
            | Self::CommentEditor(_)
            | Self::SelectionLinkEditor { .. } => super::ShortcutOverlayState::DismissablePopup,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        self.descriptor().scope != OverlayScope::None
    }

    pub(super) fn is_window_modal(&self) -> bool {
        self.descriptor().scope == OverlayScope::WindowModal
    }

    /// Returns `true` when `DocumentWidget` must not process direct keyboard input.
    /// Citation autocomplete stays interactive via `DocumentWidget` keystrokes.
    pub(super) fn blocks_editor_keyboard(&self) -> bool {
        !matches!(
            self.descriptor().editor_input,
            OverlayEditorInput::Full | OverlayEditorInput::AutocompleteOnly
        )
    }

    /// Returns `true` when hover-only chrome (`+` bar, replace media, citation/link previews)
    /// must stay hidden.
    pub(super) fn blocks_hover_chrome(&self) -> bool {
        self.is_open()
    }

    /// Returns `true` when the left block drag gripper and `HoverChanged` tracking must stay
    /// suppressed. `BlockMenu` keeps the gripper active for Shift-click multi-block selection.
    pub(super) fn blocks_drag_gripper(&self) -> bool {
        !matches!(
            self.descriptor().editor_input,
            OverlayEditorInput::Full
                | OverlayEditorInput::AutocompleteOnly
                | OverlayEditorInput::BlockMenuGripper
        )
    }

    /// Returns `true` when the floating selection formatting toolbar must stay hidden.
    /// `SelectionLinkEditor` renders inline inside the selection toolbar itself.
    pub(super) fn blocks_selection_toolbar(&self) -> bool {
        !matches!(
            self.descriptor().editor_input,
            OverlayEditorInput::Full | OverlayEditorInput::InlineSelectionToolbar
        )
    }

    pub(super) fn is_settings(&self) -> bool {
        matches!(self, Self::Settings { .. })
    }

    pub(super) fn is_settings_compact_detail_open(&self) -> bool {
        matches!(
            self,
            Self::Settings {
                compact_detail_open: true
            }
        )
    }

    pub(super) fn set_settings_compact_detail_open(&mut self, open: bool) {
        if let Self::Settings {
            compact_detail_open,
        } = self
        {
            *compact_detail_open = open;
        }
    }

    pub(super) fn is_file_menu(&self) -> bool {
        matches!(self, Self::FileMenu(_))
    }

    pub(super) fn file_menu_submenu(&self) -> FileMenuSubmenu {
        match self {
            Self::FileMenu(sub) => *sub,
            _ => FileMenuSubmenu::None,
        }
    }

    pub(super) fn is_command_palette(&self) -> bool {
        matches!(self, Self::CommandPalette(_))
    }

    pub(super) fn is_confirm_convert_to_metadata(&self) -> bool {
        matches!(self, Self::ConfirmConvertToMetadata(_))
    }

    pub(super) fn is_confirm_delete_blocks(&self) -> bool {
        matches!(self, Self::ConfirmDeleteBlocks(_))
    }

    pub(super) fn is_publish(&self) -> bool {
        matches!(self, Self::Publish(_))
    }

    pub(super) fn is_substack_wizard(&self) -> bool {
        matches!(self, Self::SubstackWizard(_))
    }

    pub(super) fn is_session_timer_popover(&self) -> bool {
        matches!(self, Self::SessionTimerPopover)
    }

    pub(super) fn is_update_popover(&self) -> bool {
        matches!(self, Self::UpdatePopover)
    }

    pub(super) fn is_block_menu(&self) -> bool {
        matches!(self, Self::BlockMenu(_))
    }

    pub(super) fn is_autocomplete(&self) -> bool {
        matches!(self, Self::Autocomplete(_))
    }

    pub(super) fn is_selection_link_editor(&self) -> bool {
        matches!(self, Self::SelectionLinkEditor { .. })
    }

    pub(super) fn as_publish(&self) -> Option<&publish_ops::PublishDialogState> {
        match self {
            Self::Publish(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_publish_mut(&mut self) -> Option<&mut publish_ops::PublishDialogState> {
        match self {
            Self::Publish(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_substack_wizard(&self) -> Option<&super::substack_ops::SubstackWizardState> {
        match self {
            Self::SubstackWizard(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_substack_wizard_mut(
        &mut self,
    ) -> Option<&mut super::substack_ops::SubstackWizardState> {
        match self {
            Self::SubstackWizard(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_unsaved_changes_confirm(&self) -> Option<&UnsavedChangesDialogState> {
        match self {
            Self::UnsavedChangesConfirm(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_command_palette(&self) -> Option<&palette_view::CommandPaletteState> {
        match self {
            Self::CommandPalette(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_command_palette_mut(
        &mut self,
    ) -> Option<&mut palette_view::CommandPaletteState> {
        match self {
            Self::CommandPalette(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_citation_editor_mut(&mut self) -> Option<&mut CitationEditorState> {
        match self {
            Self::CitationEditor(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_edit_entity(&self) -> Option<&EditEntityModalState> {
        match self {
            Self::EditEntity(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_edit_entity_mut(&mut self) -> Option<&mut EditEntityModalState> {
        match self {
            Self::EditEntity(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_confirm_convert_to_metadata(&self) -> Option<&ConvertToMetadataConfirmState> {
        match self {
            Self::ConfirmConvertToMetadata(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn take_confirm_convert_to_metadata(
        &mut self,
    ) -> Option<ConvertToMetadataConfirmState> {
        if self.is_confirm_convert_to_metadata() {
            match std::mem::take(self) {
                Self::ConfirmConvertToMetadata(s) => Some(s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn as_confirm_delete_blocks(&self) -> Option<&DeleteBlocksConfirmState> {
        match self {
            Self::ConfirmDeleteBlocks(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_confirm_delete_blocks_mut(&mut self) -> Option<&mut DeleteBlocksConfirmState> {
        match self {
            Self::ConfirmDeleteBlocks(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn take_confirm_delete_blocks(&mut self) -> Option<DeleteBlocksConfirmState> {
        if self.is_confirm_delete_blocks() {
            match std::mem::take(self) {
                Self::ConfirmDeleteBlocks(s) => Some(s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn as_insert_picker(&self) -> Option<&InsertPickerState> {
        match self {
            Self::InsertPicker(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_block_menu(&self) -> Option<&BlockMenuState> {
        match self {
            Self::BlockMenu(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_block_menu_mut(&mut self) -> Option<&mut BlockMenuState> {
        match self {
            Self::BlockMenu(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_autocomplete(&self) -> Option<&AutocompleteState> {
        match self {
            Self::Autocomplete(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_autocomplete_mut(&mut self) -> Option<&mut AutocompleteState> {
        match self {
            Self::Autocomplete(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_unicode_picker(
        &self,
    ) -> Option<&super::unicode_picker_ops::UnicodePickerState> {
        match self {
            Self::UnicodePicker(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_unicode_picker_mut(
        &mut self,
    ) -> Option<&mut super::unicode_picker_ops::UnicodePickerState> {
        match self {
            Self::UnicodePicker(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_comment_editor(&self) -> Option<&margin_comments::CommentEditorState> {
        match self {
            Self::CommentEditor(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_comment_editor_mut(
        &mut self,
    ) -> Option<&mut margin_comments::CommentEditorState> {
        match self {
            Self::CommentEditor(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn take_comment_editor(&mut self) -> Option<margin_comments::CommentEditorState> {
        if matches!(self, Self::CommentEditor(_)) {
            match std::mem::take(self) {
                Self::CommentEditor(s) => Some(*s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn close_publish(&mut self) {
        if self.is_publish() {
            *self = Self::None;
        }
    }

    pub(super) fn close_edit_entity(&mut self) {
        if matches!(self, Self::EditEntity(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_session_timer_popover(&mut self) {
        if self.is_session_timer_popover() {
            *self = Self::None;
        }
    }

    pub(super) fn close_update_popover(&mut self) {
        if self.is_update_popover() {
            *self = Self::None;
        }
    }

    pub(super) fn close_unicode_picker(&mut self) {
        if matches!(self, Self::UnicodePicker(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_file_menu(&mut self) {
        if self.is_file_menu() {
            *self = Self::None;
        }
    }

    pub(super) fn close_settings(&mut self) {
        if self.is_settings() {
            *self = Self::None;
        }
    }

    pub(super) fn close_chrome_overlay(&mut self) {
        if matches!(self, Self::Settings { .. } | Self::FileMenu(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_command_palette(&mut self) {
        if self.is_command_palette() {
            *self = Self::None;
        }
    }

    pub(super) fn close_context_menu(&mut self) {
        if matches!(self, Self::ContextMenu(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_insert_picker(&mut self) {
        if matches!(self, Self::InsertPicker(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_block_menu(&mut self) {
        if self.is_block_menu() {
            *self = Self::None;
        }
    }

    pub(super) fn close_block_export_menu(&mut self) {
        if matches!(self, Self::BlockExportMenu(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_autocomplete(&mut self) {
        if self.is_autocomplete() {
            *self = Self::None;
        }
    }

    pub(super) fn close_comment_editor(&mut self) {
        if matches!(self, Self::CommentEditor(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_selection_link_editor(&mut self) {
        if self.is_selection_link_editor() {
            *self = Self::None;
        }
    }
}

/// Single mutually exclusive active pointer drag (tab reordering/splitting or block reordering).
#[derive(Debug, Clone, Default)]
pub(crate) enum ActiveDrag {
    #[default]
    None,
    Tab(DraggedTab),
    Block(BlockDragState),
}

impl ActiveDrag {
    pub(super) fn is_active(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn is_tab(&self) -> bool {
        matches!(self, Self::Tab(_))
    }

    pub(super) fn is_block(&self) -> bool {
        matches!(self, Self::Block(_))
    }

    pub(super) fn as_tab(&self) -> Option<&DraggedTab> {
        match self {
            Self::Tab(drag) => Some(drag),
            _ => None,
        }
    }

    pub(super) fn as_block(&self) -> Option<&BlockDragState> {
        match self {
            Self::Block(drag) => Some(drag),
            _ => None,
        }
    }

    pub(super) fn clear_tab(&mut self) {
        if self.is_tab() {
            *self = Self::None;
        }
    }

    fn clear_block(&mut self) {
        if matches!(self, Self::Block(_)) {
            *self = Self::None;
        }
    }
}

impl FolioApp {
    /// Clears transient hover targets across app state and live tab models.
    fn clear_hover_targets(&mut self) {
        self.hover.clear_transient();
        for tab in self.tab_models.values_mut() {
            tab.hovered_citation = None;
            tab.hovered_link = None;
        }
    }

    /// Centralized per-overlay cleanup executed whenever an active overlay is replaced or closed.
    fn on_overlay_exited(&mut self, prev: ActiveOverlay) {
        match prev {
            ActiveOverlay::SubstackWizard(_) if !self.overlay.is_substack_wizard() => {
                self.substack_ui.cancel_detect();
                self.substack_ui.reset_connect_inputs();
            }
            ActiveOverlay::BlockMenu(menu)
                if !menu.origin.preserves_selection_on_dismiss()
                    && !matches!(
                        self.overlay,
                        ActiveOverlay::BlockMenu(_)
                            | ActiveOverlay::ConfirmConvertToMetadata(_)
                            | ActiveOverlay::ConfirmDeleteBlocks(_)
                    ) =>
            {
                self.clear_active_block_selection();
            }
            ActiveOverlay::ConfirmDeleteBlocks(state) if !state.preserve_selection_on_cancel => {
                self.clear_active_block_selection();
            }
            ActiveOverlay::ConfirmConvertToMetadata(_) => {
                self.clear_active_block_selection();
            }
            ActiveOverlay::Publish(_) if !self.overlay.is_publish() => {
                self.publish_runtime.cancel_active();
            }
            _ => {}
        }
    }

    /// Installs `next` as the sole active overlay, replacing any prior overlay, running exit
    /// cleanup, clearing editor focus when `next` blocks editor keyboard input, and clearing
    /// transient hover targets and in-flight drags.
    pub(super) fn open_overlay(&mut self, next: ActiveOverlay) {
        self.block_picker_ranked_cache.clear();
        let prev = std::mem::replace(&mut self.overlay, next);
        self.on_overlay_exited(prev);
        if self.overlay.blocks_editor_keyboard() {
            self.input
                .focused_editor_pane
                .store(0, std::sync::atomic::Ordering::Release);
        }
        self.input.wordstar_hud.dismiss();
        self.sync_wordstar_rail_motion();
        self.drag = ActiveDrag::None;
        self.motion.clear_block_drag_parting();
        self.hover.drop = None;
        self.clear_hover_targets();
    }

    /// Closes any pane-scoped popup, cancels any active block drag, and clears hover targets.
    pub(super) fn dismiss_pane_popups(&mut self) {
        if self.overlay.descriptor().scope == OverlayScope::PanePopup {
            let prev = std::mem::take(&mut self.overlay);
            self.on_overlay_exited(prev);
        }
        self.drag.clear_block();
        self.motion.clear_block_drag_parting();
        self.clear_hover_targets();
    }

    /// Single-owner overlay transition enforcing modal mutual exclusion: closes any active
    /// window modal or pane popup, cancels any active block drag, and clears hover targets.
    pub(super) fn dismiss_all_modals_and_popups(&mut self) {
        let prev = std::mem::take(&mut self.overlay);
        self.on_overlay_exited(prev);
        self.drag.clear_block();
        self.motion.clear_block_drag_parting();
        self.clear_hover_targets();
    }

    /// Dismisses the active overlay (Escape / backdrop click / hardware Back), preserving
    /// per-overlay cleanup. On compact viewports inside a Settings category detail screen, the
    /// first dismiss pops back to the Settings category list without closing Settings.
    pub(super) fn dismiss_top_overlay(&mut self) -> Task<Message> {
        if self.responsive_metrics().settings_compact_nav()
            && self.overlay.is_settings_compact_detail_open()
        {
            self.overlay.set_settings_compact_detail_open(false);
            return Task::none();
        }
        let refocus = self.overlay.descriptor().refocuses_editor_on_dismiss;
        let prev = std::mem::take(&mut self.overlay);
        self.on_overlay_exited(prev);
        self.sync_wordstar_rail_motion();
        if refocus {
            self.focus_editor()
        } else {
            Task::none()
        }
    }
}
