//! Unified mutually exclusive overlay and drag state machines for `FolioApp`.
//!
//! Storing all 12 dismissable overlays/modals/popups in one `ActiveOverlay` enum and both
//! active pointer drags in one `ActiveDrag` enum makes simultaneous overlays and simultaneous
//! drags unrepresentable by construction.

use super::{
    AutocompleteState, BlockDragState, BlockMenuState, CitationEditorState, ContextMenuState,
    ConvertToMetadataConfirmState, DraggedTab, EditEntityModalState, FileMenuSubmenu, FolioApp,
    InsertPickerState, KillRingPickerState, Message, UnsavedChangesDialogState, block_export,
    integrations_ops, margin_comments, palette_view,
};
use iced::Task;

/// Single mutually exclusive dismissable overlay, modal, menu, or inline popup.
#[derive(Default)]
pub(crate) enum ActiveOverlay {
    #[default]
    None,
    /// Settings modal (active tab persists on `ChromeState::settings_tab`).
    Settings,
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
    UnsavedChangesConfirm(UnsavedChangesDialogState),
    SelectionLinkEditor {
        url: String,
    },
    Publish(Box<integrations_ops::PublishDialogState>),
    SubstackWizard(Box<super::substack_ops::SubstackWizardState>),
}

impl ActiveOverlay {
    pub(super) fn is_open(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub(super) fn is_settings(&self) -> bool {
        matches!(self, Self::Settings)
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

    pub(super) fn is_citation_editor(&self) -> bool {
        matches!(self, Self::CitationEditor(_))
    }

    pub(super) fn is_edit_entity(&self) -> bool {
        matches!(self, Self::EditEntity(_))
    }

    pub(super) fn is_confirm_convert_to_metadata(&self) -> bool {
        matches!(self, Self::ConfirmConvertToMetadata(_))
    }

    pub(super) fn is_unsaved_changes_confirm(&self) -> bool {
        matches!(self, Self::UnsavedChangesConfirm(_))
    }

    pub(super) fn is_publish(&self) -> bool {
        matches!(self, Self::Publish(_))
    }

    pub(super) fn as_publish(&self) -> Option<&integrations_ops::PublishDialogState> {
        match self {
            Self::Publish(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_publish_mut(&mut self) -> Option<&mut integrations_ops::PublishDialogState> {
        match self {
            Self::Publish(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn close_publish(&mut self) {
        if self.is_publish() {
            *self = Self::None;
        }
    }

    pub(super) fn is_substack_wizard(&self) -> bool {
        matches!(self, Self::SubstackWizard(_))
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

    pub(super) fn take_substack_wizard(
        &mut self,
    ) -> Option<Box<super::substack_ops::SubstackWizardState>> {
        if self.is_substack_wizard() {
            match std::mem::take(self) {
                Self::SubstackWizard(s) => Some(s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn as_unsaved_changes_confirm(&self) -> Option<&UnsavedChangesDialogState> {
        match self {
            Self::UnsavedChangesConfirm(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_unsaved_changes_confirm_mut(
        &mut self,
    ) -> Option<&mut UnsavedChangesDialogState> {
        match self {
            Self::UnsavedChangesConfirm(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn take_unsaved_changes_confirm(&mut self) -> Option<UnsavedChangesDialogState> {
        if self.is_unsaved_changes_confirm() {
            match std::mem::take(self) {
                Self::UnsavedChangesConfirm(s) => Some(s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn is_session_timer_popover(&self) -> bool {
        matches!(self, Self::SessionTimerPopover)
    }

    pub(super) fn is_update_popover(&self) -> bool {
        matches!(self, Self::UpdatePopover)
    }

    pub(super) fn is_kill_ring_picker(&self) -> bool {
        matches!(self, Self::KillRingPicker(_))
    }

    pub(super) fn is_context_menu(&self) -> bool {
        matches!(self, Self::ContextMenu(_))
    }

    pub(super) fn is_block_menu(&self) -> bool {
        matches!(self, Self::BlockMenu(_))
    }

    pub(super) fn is_autocomplete(&self) -> bool {
        matches!(self, Self::Autocomplete(_))
    }

    pub(super) fn is_unicode_picker(&self) -> bool {
        matches!(self, Self::UnicodePicker(_))
    }

    pub(super) fn is_selection_link_editor(&self) -> bool {
        matches!(self, Self::SelectionLinkEditor { .. })
    }

    pub(super) fn selection_link_url(&self) -> Option<&str> {
        match self {
            Self::SelectionLinkEditor { url } => Some(url.as_str()),
            _ => None,
        }
    }

    pub(super) fn selection_link_url_mut(&mut self) -> Option<&mut String> {
        match self {
            Self::SelectionLinkEditor { url } => Some(url),
            _ => None,
        }
    }

    pub(super) fn is_pane_popup(&self) -> bool {
        matches!(
            self,
            Self::ContextMenu(_)
                | Self::InsertPicker(_)
                | Self::BlockMenu(_)
                | Self::BlockExportMenu(_)
                | Self::Autocomplete(_)
                | Self::UnicodePicker(_)
                | Self::CommentEditor(_)
                | Self::SelectionLinkEditor { .. }
        )
    }

    pub(super) fn is_window_modal(&self) -> bool {
        matches!(
            self,
            Self::Settings
                | Self::FileMenu(_)
                | Self::CommandPalette(_)
                | Self::CitationEditor(_)
                | Self::EditEntity(_)
                | Self::SessionTimerPopover
                | Self::KillRingPicker(_)
                | Self::ConfirmConvertToMetadata(_)
                | Self::UnsavedChangesConfirm(_)
                | Self::Publish(_)
                | Self::SubstackWizard(_)
        )
    }

    /// Returns `true` when `DocumentWidget` must not process direct keyboard input.
    /// Citation autocomplete stays interactive via `DocumentWidget` keystrokes.
    pub(super) fn blocks_editor_keyboard(&self) -> bool {
        !matches!(self, Self::None | Self::Autocomplete(_))
    }

    /// Returns `true` when hover-only chrome (`+` bar, replace media, citation/link previews)
    /// must stay hidden.
    pub(super) fn blocks_hover_chrome(&self) -> bool {
        self.is_open()
    }

    /// Returns `true` when the left block drag gripper and `HoverChanged` tracking must stay
    /// suppressed. `BlockMenu` keeps the gripper active for Shift-click multi-block selection.
    pub(super) fn blocks_drag_gripper(&self) -> bool {
        !matches!(self, Self::None | Self::BlockMenu(_) | Self::Autocomplete(_))
    }

    /// Returns `true` when the floating selection formatting toolbar must stay hidden.
    /// `SelectionLinkEditor` renders inline inside the selection toolbar itself.
    pub(super) fn blocks_selection_toolbar(&self) -> bool {
        !matches!(self, Self::None | Self::SelectionLinkEditor { .. })
    }

    /// Returns `true` when global arrow/Enter navigation should route to a fuzzy picker.
    pub(super) fn is_palette_like_open(&self) -> bool {
        matches!(
            self,
            Self::CommandPalette(_)
                | Self::InsertPicker(_)
                | Self::BlockMenu(_)
                | Self::UnicodePicker(_)
        )
    }

    /// Returns `true` when `BlockMenu` is open with an empty filter query (enabling Backspace/Delete).
    pub(super) fn is_empty_block_menu(&self) -> bool {
        matches!(self, Self::BlockMenu(m) if m.query.is_empty())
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

    pub(super) fn as_citation_editor(&self) -> Option<&CitationEditorState> {
        match self {
            Self::CitationEditor(s) => Some(s),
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

    pub(super) fn take_edit_entity(&mut self) -> Option<EditEntityModalState> {
        if self.is_edit_entity() {
            match std::mem::take(self) {
                Self::EditEntity(s) => Some(*s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn as_confirm_convert_to_metadata(&self) -> Option<&ConvertToMetadataConfirmState> {
        match self {
            Self::ConfirmConvertToMetadata(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_confirm_convert_to_metadata_mut(
        &mut self,
    ) -> Option<&mut ConvertToMetadataConfirmState> {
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

    pub(super) fn close_edit_entity(&mut self) {
        if self.is_edit_entity() {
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

    pub(super) fn take_citation_editor(&mut self) -> Option<CitationEditorState> {
        if self.is_citation_editor() {
            match std::mem::take(self) {
                Self::CitationEditor(s) => Some(*s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn as_kill_ring_picker(&self) -> Option<&KillRingPickerState> {
        match self {
            Self::KillRingPicker(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_kill_ring_picker_mut(&mut self) -> Option<&mut KillRingPickerState> {
        match self {
            Self::KillRingPicker(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn take_kill_ring_picker(&mut self) -> Option<KillRingPickerState> {
        if self.is_kill_ring_picker() {
            match std::mem::take(self) {
                Self::KillRingPicker(s) => Some(s),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn as_context_menu(&self) -> Option<&ContextMenuState> {
        match self {
            Self::ContextMenu(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_insert_picker(&self) -> Option<&InsertPickerState> {
        match self {
            Self::InsertPicker(s) => Some(s),
            _ => None,
        }
    }

    pub(super) fn as_insert_picker_mut(&mut self) -> Option<&mut InsertPickerState> {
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

    pub(super) fn as_block_export_menu(&self) -> Option<block_export::BlockExportMenuState> {
        match self {
            Self::BlockExportMenu(s) => Some(*s),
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

    pub(super) fn close_unicode_picker(&mut self) {
        if self.is_unicode_picker() {
            *self = Self::None;
        }
    }

    pub(super) fn take_autocomplete(&mut self) -> Option<AutocompleteState> {
        if self.is_autocomplete() {
            match std::mem::take(self) {
                Self::Autocomplete(s) => Some(*s),
                _ => None,
            }
        } else {
            None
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

    pub(super) fn take_selection_link_url(&mut self) -> Option<String> {
        if self.is_selection_link_editor() {
            match std::mem::take(self) {
                Self::SelectionLinkEditor { url } => Some(url),
                _ => None,
            }
        } else {
            None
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
        if matches!(self, Self::Settings | Self::FileMenu(_)) {
            *self = Self::None;
        }
    }

    pub(super) fn close_command_palette(&mut self) {
        if self.is_command_palette() {
            *self = Self::None;
        }
    }

    pub(super) fn close_citation_editor(&mut self) {
        if self.is_citation_editor() {
            *self = Self::None;
        }
    }

    pub(super) fn close_kill_ring_picker(&mut self) {
        if self.is_kill_ring_picker() {
            *self = Self::None;
        }
    }

    pub(super) fn close_context_menu(&mut self) {
        if self.is_context_menu() {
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

    pub(super) fn as_block_mut(&mut self) -> Option<&mut BlockDragState> {
        match self {
            Self::Block(drag) => Some(drag),
            _ => None,
        }
    }

    pub(super) fn take_tab(&mut self) -> Option<DraggedTab> {
        if self.is_tab() {
            match std::mem::take(self) {
                Self::Tab(drag) => Some(drag),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn take_block(&mut self) -> Option<BlockDragState> {
        if matches!(self, Self::Block(_)) {
            match std::mem::take(self) {
                Self::Block(drag) => Some(drag),
                _ => None,
            }
        } else {
            None
        }
    }

    pub(super) fn clear_tab(&mut self) {
        if self.is_tab() {
            *self = Self::None;
        }
    }

    pub(super) fn clear_block(&mut self) {
        if matches!(self, Self::Block(_)) {
            *self = Self::None;
        }
    }
}

impl FolioApp {
    /// Clears transient hover targets across app state and live tab models.
    pub(super) fn clear_hover_targets(&mut self) {
        self.hover.clear_transient();
        for tab in self.tab_models.values_mut() {
            tab.hovered_citation = None;
            tab.hovered_link = None;
        }
    }

    /// Installs `next` as the sole active overlay, replacing any prior overlay and clearing
    /// transient hover targets and in-flight drags.
    pub(super) fn open_overlay(&mut self, next: ActiveOverlay) {
        if self.overlay.is_substack_wizard() && !next.is_substack_wizard() {
            self.substack_ui.cancel_detect();
            self.substack_ui.reset_connect_inputs();
        }
        self.overlay = next;
        self.drag = ActiveDrag::None;
        self.hover.drop = None;
        self.clear_hover_targets();
    }

    /// Closes any pane-scoped popup, cancels any active block drag, and clears hover targets.
    pub(super) fn dismiss_pane_popups(&mut self) {
        if self.overlay.is_pane_popup() {
            self.overlay = ActiveOverlay::None;
        }
        self.drag.clear_block();
        self.clear_hover_targets();
    }

    /// Single-owner overlay transition enforcing modal mutual exclusion: closes any active
    /// window modal or pane popup, cancels any active block drag, and clears hover targets.
    pub(super) fn dismiss_all_modals_and_popups(&mut self) {
        if self.overlay.is_substack_wizard() {
            self.substack_ui.cancel_detect();
            self.substack_ui.reset_connect_inputs();
        }
        self.overlay = ActiveOverlay::None;
        self.drag.clear_block();
        self.clear_hover_targets();
    }

    /// Returns `true` when any overlay or popup dismissed by `dismiss_top_overlay` is open.
    pub(super) fn has_dismissable_overlay(&self) -> bool {
        self.overlay.is_open()
    }

    /// Dismisses the active overlay (Escape / backdrop click), preserving per-overlay cleanup.
    pub(super) fn dismiss_top_overlay(&mut self) -> Task<Message> {
        match std::mem::take(&mut self.overlay) {
            ActiveOverlay::None | ActiveOverlay::Autocomplete(_) => Task::none(),
            ActiveOverlay::BlockMenu(_) => {
                self.clear_active_block_selection();
                self.focus_editor()
            }
            ActiveOverlay::SubstackWizard(_) => {
                self.substack_ui.cancel_detect();
                self.substack_ui.reset_connect_inputs();
                self.focus_editor()
            }
            ActiveOverlay::Settings
            | ActiveOverlay::FileMenu(_)
            | ActiveOverlay::CommandPalette(_)
            | ActiveOverlay::CitationEditor(_)
            | ActiveOverlay::EditEntity(_)
            | ActiveOverlay::SessionTimerPopover
            | ActiveOverlay::UpdatePopover
            | ActiveOverlay::KillRingPicker(_)
            | ActiveOverlay::ContextMenu(_)
            | ActiveOverlay::InsertPicker(_)
            | ActiveOverlay::BlockExportMenu(_)
            | ActiveOverlay::UnicodePicker(_)
            | ActiveOverlay::CommentEditor(_)
            | ActiveOverlay::ConfirmConvertToMetadata(_)
            | ActiveOverlay::UnsavedChangesConfirm(_)
            | ActiveOverlay::Publish(_)
            | ActiveOverlay::SelectionLinkEditor { .. } => self.focus_editor(),
        }
    }
}
